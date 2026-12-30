//! Persistente [`HostKeyStore`]-Implementierung (Spec 0005, Abschnitt 6).
//!
//! **Datenbank statt Datei (Issue #1719, Spec 0101, A12.1).** Die vertrauten
//! Schlüssel liegen in der verschlüsselten Datenbank (Tabelle
//! `known_host_keys`); `host_keys.json` wird nur noch einmalig beim Umzug
//! gelesen ([`migrate_legacy_host_keys`], ADR 0012 ist insoweit abgelöst).
//! Wer die Datei neben der Datenbank beschreiben, aber den Datenbankschlüssel
//! nicht hat, kann damit keinen Host mehr vorab vertrauen.
//!
//! Der Trait ist bewusst **synchron** (`fn check`/`fn trust`) — `check()` wird
//! aus `russh`s `check_server_key`-Callback heraus aufgerufen. Deshalb liegt
//! der Stand im Speicher (beim Start einmal aus der Datenbank geladen);
//! `trust` schreibt zuerst in die Datenbank (über die Brücke
//! [`persistence_sqlite::runtime_bridge`]) und ändert den Speicher erst nach
//! einem erfolgreichen Schreiben. Ein Lesefehler beim Laden ist ein Fehler,
//! nie „keine bekannten Hosts".
//!
//! Für Fingerprints wird echtes SHA-256 (statt eines rohen Hex-Dumps des
//! kompletten Public Keys) im OpenSSH-üblichen Format `SHA256:<base64>`
//! verwendet — das ist die Darstellung, die Nutzer typischerweise von
//! `ssh-keygen -lf`/dem OpenSSH-Client kennen und mit einer anderen Quelle
//! (z. B. dem Server-Betreiber) abgleichen können.

use ssh_manager_core::data_change::{DataChangeNotifier, DataKind};
use ssh_manager_core::sync::lock_tolerating_poison;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use persistence_sqlite::{HostKeyRecord, SecurityMigrationState, SqliteSecurityStore};
use ssh_manager_core::ssh::{HostKeyDecision, HostKeyStore, SshError, StoredHostKeyInfo};

/// Eine Zeile von `host_keys.json` — nur noch für den einmaligen Umzug.
#[derive(Debug, Clone, Deserialize)]
struct StoredEntry {
    host: String,
    port: u16,
    #[serde(with = "hex_bytes")]
    raw_key: Vec<u8>,
}

/// Minimalistische Hex-Deserialisierung für `raw_key` — JSON kennt keine
/// Byte-Strings, ein `Vec<u8>` würde sonst als JSON-Zahlenarray landen
/// (unnötig groß, unlesbar).
mod hex_bytes {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let hex = String::deserialize(d)?;
        decode_hex(&hex).map_err(serde::de::Error::custom)
    }

    /// Strict decoder: even length, ASCII hex digits only. Works on bytes, so
    /// multi-byte characters cannot hit a char-boundary panic.
    pub(super) fn decode_hex(hex: &str) -> Result<Vec<u8>, String> {
        let bytes = hex.as_bytes();
        if !bytes.len().is_multiple_of(2) {
            return Err("hex string has odd length".to_string());
        }
        let digit = |b: u8| {
            (b as char)
                .to_digit(16)
                .ok_or_else(|| "hex string contains a non-hex character".to_string())
        };
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| Ok((digit(pair[0])? << 4 | digit(pair[1])?) as u8))
            .collect()
    }
}

/// Indiziert nicht mehr nur nach `(host, port)` mit einer anhängenden Liste
/// (die alte Form), sondern zusätzlich nach SSH-Algorithmus
/// ([`key_algorithm`]) — ein Schlüssel pro Host **und** Algorithmus, analog
/// zu einer echten `known_hosts`-Datei. Das ist die Grundlage dafür, dass
/// [`DatabaseHostKeyStore::trust`] eine Rotation (neuer Key **desselben**
/// Algorithmus) korrekt ERSETZEN kann, statt den alten, ggf. kompromittierten
/// Key auf unbestimmte Zeit zusätzlich weiter zu vertrauen — mit einer
/// reinen `(host, port) -> Vec<Key>`-Liste (die vorherige Form) ließen sich
/// "neuer Key desselben Algorithmus" (Rotation, sollte ersetzen) und "Key
/// eines bislang unbekannten Algorithmus" (z. B. zusätzlich zu RSA nun auch
/// ED25519, sollte koexistieren) nicht unterscheiden (unabhängiger
/// Review-Pass, Spec 0005).
type HostPortAlgo = (String, u16, String);
type KnownHostKeys = HashMap<HostPortAlgo, Vec<u8>>;

/// Bewusst fester Sentinel statt eines vom Key-Inhalt abgeleiteten
/// Platzhalters: ein SSH-Public-Key-Blob beginnt laut RFC 4253 Abschnitt
/// 6.6 IMMER mit einem längenpräfigierten Algorithmus-Namen — dieser Zweig
/// greift daher in der Praxis nur bei einem defekten/manipulierten Blob,
/// nie bei einem echten, von `russh` gelieferten Host-Key. Ein fester statt
/// inhaltsabhängiger Sentinel erhält für genau diesen Pathologie-Fall
/// wenigstens das alte "ein Key ersetzt den anderen"-Verhalten, statt jeden
/// unparsbaren Key für immer als potenziell weiteren, nie ersetzbaren
/// Eintrag zu behandeln.
const UNPARSEABLE_ALGORITHM_SENTINEL: &str = "__unparseable__";

/// Extrahiert den SSH-Algorithmus-Bezeichner (z. B. `ssh-ed25519`,
/// `ssh-rsa`, `ecdsa-sha2-nistp256`) aus dem Anfang eines rohen
/// Public-Key-Blobs — das SSH-Drahtformat beginnt jeden Key mit genau
/// diesem längenpräfigierten String (RFC 4253, Abschnitt 6.6).
fn key_algorithm(raw_key: &[u8]) -> Option<String> {
    let len_bytes: [u8; 4] = raw_key.get(0..4)?.try_into().ok()?;
    let len = u32::from_be_bytes(len_bytes) as usize;
    let name_bytes = raw_key.get(4..4 + len)?;
    String::from_utf8(name_bytes.to_vec()).ok()
}

/// Display-only: algorithm name of an offered key for the host key prompt.
/// `None` when the blob does not start with a well-formed, printable
/// algorithm name. Never used for a trust decision.
pub fn offered_key_type(raw_key: &[u8]) -> Option<String> {
    key_algorithm(raw_key)
        .filter(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_graphic()))
}

/// Display-only: the keys stored for `(host, port)` when none of them has
/// the algorithm of `raw_key`, i.e. what a changed-key prompt for a key of
/// another algorithm compares against. Empty when a key of the same
/// algorithm is stored (the prompt shows that one), nothing is stored, or
/// the offered key has no readable algorithm name.
/// Never used for a trust decision.
pub fn trusted_keys_of_other_types(
    store: &dyn HostKeyStore,
    host: &str,
    port: u16,
    raw_key: &[u8],
) -> Vec<StoredHostKeyInfo> {
    let Some(offered) = offered_key_type(raw_key) else {
        return Vec::new();
    };
    let stored = store.stored_keys(host, port);
    if stored.iter().any(|k| k.algorithm == offered) {
        return Vec::new();
    }
    stored
}

/// Identity of a trusted key for "one key per host, port and algorithm": the
/// SSH algorithm name at the start of the key blob, or a fixed sentinel for a
/// blob that cannot be parsed. It is an identifier, never a display string
/// (use `offered_key_type` for that), and not a trust decision: whether a key
/// is trusted stays with the host key store.
pub fn algorithm_key(raw_key: &[u8]) -> String {
    key_algorithm(raw_key).unwrap_or_else(|| UNPARSEABLE_ALGORITHM_SENTINEL.to_string())
}

/// Database-backed [`HostKeyStore`]: trusted keys, one per host, port and
/// algorithm.
pub struct DatabaseHostKeyStore {
    db: SqliteSecurityStore,
    /// Lock poisoning is tolerated (`lock_tolerating_poison`): every writer
    /// changes the map in one step (a single insert, or a wholesale swap by
    /// `reload`: the freshly read map, or an empty one when the read failed),
    /// so a recovered map is never half-updated. `trust` writes the database
    /// first, so a failed write leaves the map unchanged.
    known: Mutex<KnownHostKeys>,
    /// Set when a [`reload`](Self::reload) could not read the database: the map
    /// is then empty although keys are stored. While set, `check` refuses every
    /// host (a stored host must not look like a first contact) and `trust`
    /// refuses to write (it would replace a stored key as if it were new). A
    /// successful reload or the next start clears it. Only written with `known`
    /// locked.
    reload_failed: AtomicBool,
    /// Issue #672: told after a trusted key was persisted.
    data_changes: Option<DataChangeNotifier>,
}

/// The map for the stored rows. The algorithm is derived from the raw key,
/// like everywhere else, so the two never drift apart.
fn known_of_records(records: Vec<HostKeyRecord>) -> KnownHostKeys {
    records
        .into_iter()
        .map(|(host, port, _algorithm, raw)| ((host, port, algorithm_key(&raw)), raw))
        .collect()
}

fn records_of(known: &KnownHostKeys) -> Vec<HostKeyRecord> {
    known
        .iter()
        .map(|((host, port, algo), raw)| (host.clone(), *port, algo.clone(), raw.clone()))
        .collect()
}

/// The map for `entries`: one key per host, port and algorithm (the later
/// entry wins).
fn known_of_entries(entries: Vec<(String, u16, Vec<u8>)>) -> KnownHostKeys {
    let mut map: KnownHostKeys = HashMap::new();
    for (host, port, raw) in entries {
        let algo = algorithm_key(&raw);
        map.insert((host, port, algo), raw);
    }
    map
}

/// The rows to store for `entries` (Spec 0109, I5), for a writer that puts
/// them into its own transaction: one per host, port and algorithm, sorted.
pub(crate) fn records_of_entries(entries: Vec<(String, u16, Vec<u8>)>) -> Vec<HostKeyRecord> {
    let mut records = records_of(&known_of_entries(entries));
    records.sort();
    records
}

impl DatabaseHostKeyStore {
    /// Lädt den Stand beim Start aus der Datenbank — bewusst nicht lazy, damit
    /// ein Lesefehler sofort auffällt statt erst beim ersten `connect()`.
    /// Der Algorithmus steht in der Tabelle, wird aber wie früher aus
    /// `raw_key` abgeleitet, damit beide nie auseinanderlaufen.
    pub async fn load(db: SqliteSecurityStore) -> Result<Self, String> {
        let records = db
            .host_keys()
            .await
            .map_err(|e| format!("Host-Key-Tabelle konnte nicht gelesen werden: {e}"))?;
        Ok(Self {
            db,
            known: Mutex::new(known_of_records(records)),
            reload_failed: AtomicBool::new(false),
            data_changes: None,
        })
    }

    /// Issue #2036: re-reads the trusted keys from the database after another
    /// writer replaced them (a backup import or change set, Spec 0109, I5).
    /// Fails closed: when the read fails, the map is emptied, so a key the
    /// writer removed is not trusted while the database no longer holds it, and
    /// `reload_failed` makes `check` refuse every host and `trust` fail until a
    /// reload succeeds or the app restarts (the database may hold keys the map
    /// cannot show, so no host may look unknown).
    pub async fn reload(&self) -> Result<(), SshError> {
        let read = self.db.host_keys().await;
        // Poison recovery: see the invariant on `known`.
        let mut known = lock_tolerating_poison(&self.known);
        match read {
            Ok(records) => {
                *known = known_of_records(records);
                self.reload_failed.store(false, Ordering::SeqCst);
                Ok(())
            }
            Err(e) => {
                known.clear();
                self.reload_failed.store(true, Ordering::SeqCst);
                Err(SshError::ChannelError(format!(
                    "Host-Keys nicht ladbar: {e}"
                )))
            }
        }
    }

    /// Issue #672: report persisted trust changes to `notifier`.
    pub fn with_data_changes(mut self, notifier: DataChangeNotifier) -> Self {
        self.data_changes = Some(notifier);
        self
    }

    /// Issue #664: every trusted entry as `(host, port, raw key)`, sorted, for
    /// the backup snapshot (Spec 0109, C1). `None` while a restart is required
    /// (after a failed `reload` the map is empty although the database holds
    /// keys). The flag and the map are read under the one lock `reload` writes
    /// both under, so a reload that fails in between cannot yield an empty
    /// list that looks complete.
    pub fn entries_unless_restart_required(&self) -> Option<Vec<(String, u16, Vec<u8>)>> {
        // Poison recovery: see the invariant on `known`.
        let known = lock_tolerating_poison(&self.known);
        if self.reload_failed.load(Ordering::SeqCst) {
            return None;
        }
        Some(sorted_entries(&known))
    }

    /// The map as it is, even after a failed reload (empty then); tests only.
    #[cfg(any(test, feature = "test-support"))]
    pub fn entries(&self) -> Vec<(String, u16, Vec<u8>)> {
        sorted_entries(&lock_tolerating_poison(&self.known))
    }
}

fn sorted_entries(known: &KnownHostKeys) -> Vec<(String, u16, Vec<u8>)> {
    let mut out: Vec<(String, u16, Vec<u8>)> = known
        .iter()
        .map(|((host, port, _), raw)| (host.clone(), *port, raw.clone()))
        .collect();
    out.sort();
    out
}

/// Why the move out of `host_keys.json` (or the load afterwards) failed. The
/// start-up dialog differs: an unreadable old file can be checked or deleted by
/// the user, a database failure cannot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyMoveError {
    /// The old `host_keys.json` exists but cannot be read or parsed, or whether it
    /// exists cannot be determined (an access error other than "not found").
    LegacyFile(String),
    /// The database could not be read or written.
    Database(String),
}

impl std::fmt::Display for HostKeyMoveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LegacyFile(m) | Self::Database(m) => f.write_str(m),
        }
    }
}

/// Der einmalige Umzug von `host_keys.json` in die Datenbank (Issue #1719,
/// Spec 0101, A12.1).
///
/// Reihenfolge wie beim MCP-Token (A12): schreiben, zurücklesen, vergleichen,
/// Marke „erledigt" setzen, erst dann die Datei entfernen. Scheitert etwas vor
/// der Marke, bleibt die Datei unverändert und der nächste Start versucht es
/// erneut. Ist die Marke gesetzt, wird die Datei **nie** gelesen; eine
/// vorhandene wird einmal mit `warn` gemeldet (ohne Inhalt) und entfernt; ist
/// sie unzugänglich, wird sie ignoriert. Ohne Marke zählt nur ein echtes „nicht
/// gefunden" als abwesend, jeder andere Zugriffsfehler ergibt `LegacyFile`.
///
/// Muss vor [`DatabaseHostKeyStore::load`] laufen.
pub async fn migrate_legacy_host_keys(
    db: &SqliteSecurityStore,
    legacy_path: &Path,
) -> Result<(), HostKeyMoveError> {
    let state: SecurityMigrationState = db.migration_state().await.map_err(|e| {
        HostKeyMoveError::Database(format!("Zustand des Host-Key-Umzugs nicht lesbar: {e}"))
    })?;
    // `Path::exists` maps every error to `false`; only a real "not found" may
    // count as absent. Any other error (permissions, a path component that is
    // not a directory) must not look like an empty trust store.
    let legacy_exists = std::fs::exists(legacy_path);
    if state.host_keys_done {
        // Marker set: the file is never read, so an inaccessible one is left
        // alone and is no error.
        if matches!(legacy_exists, Ok(true)) {
            tracing::warn!(
                "a host_keys.json file was found after the host keys moved into the database; it is ignored and removed (Spec 0101, A12.1)"
            );
            remove_legacy_file(legacy_path);
        }
        return Ok(());
    }
    let legacy_exists = legacy_exists.map_err(|e| {
        HostKeyMoveError::LegacyFile(format!(
            "Host-Key-Datei {legacy_path:?} ist nicht zugreifbar: {e}"
        ))
    })?;
    if !legacy_exists {
        return db.mark_host_keys_done().await.map_err(|e| {
            HostKeyMoveError::Database(format!("Host-Key-Umzug nicht markierbar: {e}"))
        });
    }

    let raw = std::fs::read_to_string(legacy_path).map_err(|e| {
        HostKeyMoveError::LegacyFile(format!(
            "Host-Key-Datei {legacy_path:?} konnte nicht gelesen werden: {e}"
        ))
    })?;
    let entries: Vec<StoredEntry> = serde_json::from_str(&raw).map_err(|e| {
        HostKeyMoveError::LegacyFile(format!(
            "Host-Key-Datei {legacy_path:?} ist kein gültiges JSON: {e}"
        ))
    })?;
    let mut map: KnownHostKeys = HashMap::new();
    for e in entries {
        map.insert((e.host, e.port, algorithm_key(&e.raw_key)), e.raw_key);
    }
    let mut expected = records_of(&map);
    expected.sort();

    db.replace_host_keys(&expected).await.map_err(|e| {
        HostKeyMoveError::Database(format!(
            "Host-Keys konnten nicht in die Datenbank geschrieben werden: {e}"
        ))
    })?;
    let mut read_back = db.host_keys().await.map_err(|e| {
        HostKeyMoveError::Database(format!("Host-Keys nach dem Schreiben nicht lesbar: {e}"))
    })?;
    read_back.sort();
    if read_back != expected {
        return Err(HostKeyMoveError::Database(
            "Die Host-Keys waren nach dem Schreiben in die Datenbank nicht unverändert lesbar"
                .to_string(),
        ));
    }
    db.mark_host_keys_done()
        .await
        .map_err(|e| HostKeyMoveError::Database(format!("Host-Key-Umzug nicht markierbar: {e}")))?;
    remove_legacy_file(legacy_path);
    tracing::info!(
        count = expected.len(),
        "host keys moved into the database (Spec 0101, A12.1)"
    );
    Ok(())
}

/// Best effort: the database is the source from now on, a leftover file is
/// only a stale copy and is retried (and warned about) at the next start.
fn remove_legacy_file(path: &Path) {
    if let Err(err) = std::fs::remove_file(path) {
        tracing::warn!(error = %err, "removing the stale host_keys.json failed; retried at the next start");
    }
}

fn fingerprint(raw_key: &[u8]) -> String {
    let digest = Sha256::digest(raw_key);
    format!(
        "SHA256:{}",
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(digest)
    )
}

impl HostKeyStore for DatabaseHostKeyStore {
    /// Schlägt gezielt für `(host, port, Algorithmus von `key`)` nach. Ist
    /// für diesen Algorithmus nichts gespeichert, wohl aber ein Key eines
    /// ANDEREN Algorithmus für denselben Host und Port, ist das kein
    /// `Unknown`, sondern ein `Mismatch` (Spec 0005, Abschnitt 6.1): der Host
    /// ist bekannt, der angebotene Key ist es nicht. `expected_fingerprint`
    /// nennt dann die gespeicherten Keys (nach Algorithmus sortiert). Nur
    /// ein Host ohne jeden gespeicherten Key ist `Unknown`.
    fn check(&self, host: &str, port: u16, key: &[u8]) -> HostKeyDecision {
        // Poison recovery: see the invariant on `known`.
        let known = lock_tolerating_poison(&self.known);
        let algo = algorithm_key(key);
        if self.reload_failed.load(Ordering::SeqCst) {
            // The stored keys are unknown to the map; never answer "unknown
            // host". A mismatch without an expected key is refused and cannot
            // be trusted, because `trust` fails too.
            return HostKeyDecision::Mismatch {
                expected_fingerprint: String::new(),
                actual_fingerprint: fingerprint(key),
            };
        }
        match known.get(&(host.to_string(), port, algo)) {
            None => {
                let mut others: Vec<(&String, &Vec<u8>)> = known
                    .iter()
                    .filter(|((h, p, _), _)| h == host && *p == port)
                    .map(|((_, _, a), raw)| (a, raw))
                    .collect();
                if others.is_empty() {
                    return HostKeyDecision::Unknown {
                        fingerprint: fingerprint(key),
                    };
                }
                others.sort();
                HostKeyDecision::Mismatch {
                    expected_fingerprint: others
                        .iter()
                        .map(|(_, raw)| fingerprint(raw))
                        .collect::<Vec<_>>()
                        .join(", "),
                    actual_fingerprint: fingerprint(key),
                }
            }
            Some(stored_key) if stored_key.as_slice() == key => HostKeyDecision::Trusted,
            Some(stored_key) => HostKeyDecision::Mismatch {
                expected_fingerprint: fingerprint(stored_key),
                actual_fingerprint: fingerprint(key),
            },
        }
    }

    /// `true` after a failed `reload`, see `reload_failed`.
    fn restart_required(&self) -> bool {
        self.reload_failed.load(Ordering::SeqCst)
    }

    /// ERSETZT (statt anzuhängen) den gespeicherten Key für `(host, port,
    /// Algorithmus von `key`)`. Das ist der eigentliche Fix des
    /// unabhängigen Review-Passes: bestätigt der Nutzer einen `Mismatch`
    /// ("trotzdem vertrauen"), muss der alte — ggf. kompromittierte oder
    /// schlicht rotierte — Key für genau diesen Algorithmus verschwinden,
    /// nicht als zusätzlicher, für immer weiter gültiger Eintrag neben dem
    /// neuen stehen bleiben (das machte einen legitim rotierten Key
    /// dauerhaft MITM-fähig, ohne dass je wieder ein Dialog erscheint). Ein
    /// Key eines ANDEREN Algorithmus (bestätigt im `Mismatch`-Dialog) wird
    /// zusätzlich gespeichert (Koexistenz mehrerer Algorithmen bleibt
    /// erhalten, s. `key_algorithm`-Doc-Kommentar).
    fn trust(&self, host: &str, port: u16, key: &[u8]) -> Result<(), SshError> {
        let mut known = lock_tolerating_poison(&self.known);
        if self.reload_failed.load(Ordering::SeqCst) {
            return Err(SshError::ChannelError(
                "Host-Keys nicht speicherbar: der gespeicherte Stand konnte nach einem Import nicht neu geladen werden; bitte Smart SSH neu starten".to_string(),
            ));
        }
        let algo = algorithm_key(key);
        // Database first: memory (what `check` reads) changes only after the
        // key is stored, so a failed write never leaves a key trusted that a
        // restart would forget.
        self.db
            .upsert_host_key_blocking(host, port, &algo, key)
            .map_err(|e| SshError::ChannelError(format!("Host-Keys nicht speicherbar: {e}")))?;
        known.insert((host.to_string(), port, algo), key.to_vec());
        if let Some(notifier) = &self.data_changes {
            notifier.notify(DataKind::HostKeys);
        }
        Ok(())
    }

    /// Read-only: lists `(algorithm, fingerprint)` for `(host, port)`,
    /// sorted by algorithm. Takes no write path and does not influence
    /// [`HostKeyStore::check`].
    fn stored_keys(&self, host: &str, port: u16) -> Vec<StoredHostKeyInfo> {
        let known = lock_tolerating_poison(&self.known);
        let mut out: Vec<StoredHostKeyInfo> = known
            .iter()
            .filter(|((h, p, _), _)| h == host && *p == port)
            .map(|((_, _, algo), raw_key)| StoredHostKeyInfo {
                algorithm: if algo == UNPARSEABLE_ALGORITHM_SENTINEL {
                    "unknown".to_string()
                } else {
                    algo.clone()
                },
                fingerprint: fingerprint(raw_key),
            })
            .collect();
        out.sort_by(|a, b| a.algorithm.cmp(&b.algorithm));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Baut einen SSH-Wire-Format-artigen Key (RFC 4253, Abschnitt 6.6:
    /// längenpräfigierter Algorithmus-Name, gefolgt vom Rest des Keys) —
    /// die vorherigen Tests nutzten frei erfundene Byte-Strings ohne dieses
    /// Präfix, was `key_algorithm` zuverlässig scheitern ließ und dadurch
    /// jeden Test-Key in denselben `UNPARSEABLE_ALGORITHM_SENTINEL`-Eimer
    /// fallen ließ — für Tests, die gezielt UNTERSCHIEDLICHE Algorithmen
    /// desselben Hosts prüfen wollen, reicht das nicht mehr.
    fn fake_key(algorithm: &str, distinguishing_suffix: &str) -> Vec<u8> {
        let algo_bytes = algorithm.as_bytes();
        let mut key = (algo_bytes.len() as u32).to_be_bytes().to_vec();
        key.extend_from_slice(algo_bytes);
        key.extend_from_slice(distinguishing_suffix.as_bytes());
        key
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_offered_key_type_reports_algorithm_or_none() {
        assert_eq!(
            offered_key_type(&fake_key("ssh-ed25519", "x")).as_deref(),
            Some("ssh-ed25519")
        );
        assert_eq!(
            offered_key_type(&fake_key("ecdsa-sha2-nistp256", "x")).as_deref(),
            Some("ecdsa-sha2-nistp256")
        );
        assert_eq!(offered_key_type(b"raw-key-bytes"), None);
        assert_eq!(offered_key_type(&[]), None);
        assert_eq!(offered_key_type(&fake_key("", "x")), None);
        assert_eq!(offered_key_type(&fake_key("bad\nname", "x")), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_unknown_host_yields_unknown_decision() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;

        let decision = store.check("example.invalid", 22, b"raw-key-bytes");

        assert!(matches!(decision, HostKeyDecision::Unknown { .. }));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_trusted_host_yields_trusted_decision_for_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;

        store
            .trust("example.invalid", 22, b"raw-key-bytes")
            .unwrap();
        let decision = store.check("example.invalid", 22, b"raw-key-bytes");

        assert_eq!(decision, HostKeyDecision::Trusted);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_multiple_algorithms_per_host_coexist() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;
        let ed25519_key = fake_key("ssh-ed25519", "aaa");
        let rsa_key = fake_key("ssh-rsa", "bbb");

        store.trust("example.invalid", 22, &ed25519_key).unwrap();
        store.trust("example.invalid", 22, &rsa_key).unwrap();

        assert_eq!(
            store.check("example.invalid", 22, &ed25519_key),
            HostKeyDecision::Trusted
        );
        assert_eq!(
            store.check("example.invalid", 22, &rsa_key),
            HostKeyDecision::Trusted
        );
    }

    /// A known host offering a key of an algorithm that is not stored for it
    /// is a changed key, not a first contact (Spec 0005, 6.1); the expected
    /// side names every stored key.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_new_algorithm_for_known_host_is_mismatch_not_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;
        let rsa_key = fake_key("ssh-rsa", "bbb");
        let ecdsa_key = fake_key("ecdsa-sha2-nistp256", "ccc");
        store.trust("example.invalid", 22, &rsa_key).unwrap();
        store.trust("example.invalid", 22, &ecdsa_key).unwrap();

        let ed25519_key = fake_key("ssh-ed25519", "aaa");
        let decision = store.check("example.invalid", 22, &ed25519_key);

        assert_eq!(
            decision,
            HostKeyDecision::Mismatch {
                expected_fingerprint: format!(
                    "{}, {}",
                    fingerprint(&ecdsa_key),
                    fingerprint(&rsa_key)
                ),
                actual_fingerprint: fingerprint(&ed25519_key),
            }
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_trusted_keys_of_other_types_only_when_no_key_of_the_offered_type() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;
        let rsa_key = fake_key("ssh-rsa", "bbb");
        store.trust("example.invalid", 22, &rsa_key).unwrap();

        let other = trusted_keys_of_other_types(
            &store,
            "example.invalid",
            22,
            &fake_key("ssh-ed25519", "aaa"),
        );
        assert_eq!(
            other,
            vec![StoredHostKeyInfo {
                algorithm: "ssh-rsa".to_string(),
                fingerprint: fingerprint(&rsa_key),
            }]
        );
        assert!(trusted_keys_of_other_types(
            &store,
            "example.invalid",
            22,
            &fake_key("ssh-rsa", "zzz")
        )
        .is_empty());
        assert!(trusted_keys_of_other_types(
            &store,
            "unseen.invalid",
            22,
            &fake_key("ssh-ed25519", "aaa")
        )
        .is_empty());
    }

    /// Keys of another host or another port do not make a host known.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_key_of_other_host_or_port_keeps_first_contact_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;
        store
            .trust("example.invalid", 22, &fake_key("ssh-rsa", "bbb"))
            .unwrap();
        let ed25519_key = fake_key("ssh-ed25519", "aaa");

        assert!(matches!(
            store.check("example.invalid", 2222, &ed25519_key),
            HostKeyDecision::Unknown { .. }
        ));
        assert!(matches!(
            store.check("other.invalid", 22, &ed25519_key),
            HostKeyDecision::Unknown { .. }
        ));
    }

    /// Trusting the key of the new algorithm (the explicit path from the
    /// changed-key prompt) adds it next to the existing one.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_trusting_key_of_new_algorithm_keeps_the_known_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;
        let rsa_key = fake_key("ssh-rsa", "bbb");
        let ed25519_key = fake_key("ssh-ed25519", "aaa");
        store.trust("example.invalid", 22, &rsa_key).unwrap();

        store.trust("example.invalid", 22, &ed25519_key).unwrap();

        assert_eq!(
            store.check("example.invalid", 22, &ed25519_key),
            HostKeyDecision::Trusted
        );
        assert_eq!(
            store.check("example.invalid", 22, &rsa_key),
            HostKeyDecision::Trusted
        );
    }

    /// **Der eigentliche Fix des unabhängigen Review-Passes** (Spec 0005):
    /// bestätigt der Nutzer einen `Mismatch` ("trotzdem vertrauen"), muss
    /// der ALTE Key danach nicht mehr vertraut sein. Vorher blieb er als
    /// zusätzlicher Eintrag neben dem neuen bestehen — ein Angreifer mit
    /// dem alten (z. B. geleakten, gerade deshalb rotierten) Key konnte
    /// dadurch nach der Rotation weiterhin unbemerkt MITMen, ganz ohne
    /// erneuten Dialog.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_trusting_a_mismatched_key_replaces_the_old_one_not_appends() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;
        let old_key = fake_key("ssh-ed25519", "old");
        let new_key = fake_key("ssh-ed25519", "new");

        store.trust("example.invalid", 22, &old_key).unwrap();
        assert!(matches!(
            store.check("example.invalid", 22, &new_key),
            HostKeyDecision::Mismatch { .. }
        ));

        // Nutzer bestätigt trotz Mismatch-Warnung ("Trust anyway").
        store.trust("example.invalid", 22, &new_key).unwrap();

        assert_eq!(
            store.check("example.invalid", 22, &new_key),
            HostKeyDecision::Trusted
        );
        // Der ALTE Key darf danach nicht mehr vertraut sein.
        assert!(
            matches!(
                store.check("example.invalid", 22, &old_key),
                HostKeyDecision::Mismatch { .. }
            ),
            "der alte Key darf nach dem Vertrauen des neuen nicht mehr als Trusted gelten"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_changed_key_yields_mismatch_decision() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;

        store.trust("example.invalid", 22, b"old-key").unwrap();
        let decision = store.check("example.invalid", 22, b"new-key");

        assert!(matches!(decision, HostKeyDecision::Mismatch { .. }));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_stored_keys_lists_one_entry_per_algorithm_matching_check_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;
        let ed = fake_key("ssh-ed25519", "aaa");
        let rsa = fake_key("ssh-rsa", "bbb");
        store.trust("example.invalid", 22, &ed).unwrap();
        store.trust("example.invalid", 22, &rsa).unwrap();
        store
            .trust("other.invalid", 22, &fake_key("ssh-rsa", "ccc"))
            .unwrap();

        let listed = store.stored_keys("example.invalid", 22);

        assert_eq!(listed.len(), 2);
        for (algo, key) in [("ssh-ed25519", &ed), ("ssh-rsa", &rsa)] {
            let entry = listed.iter().find(|e| e.algorithm == algo).unwrap();
            // `check` of a differing key of the same algorithm reports the
            // stored key's fingerprint as expected.
            let other = fake_key(algo, "zzz");
            match store.check("example.invalid", 22, &other) {
                HostKeyDecision::Mismatch {
                    expected_fingerprint,
                    ..
                } => assert_eq!(entry.fingerprint, expected_fingerprint),
                d => panic!("unexpected {d:?}"),
            }
            assert_eq!(entry.fingerprint, fingerprint(key));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_stored_keys_unknown_host_or_port_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;
        store
            .trust("example.invalid", 22, &fake_key("ssh-ed25519", "a"))
            .unwrap();

        assert!(store.stored_keys("nope.invalid", 22).is_empty());
        assert!(store.stored_keys("example.invalid", 2222).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_stored_keys_unparseable_algorithm_gets_neutral_label() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;
        store
            .trust("example.invalid", 22, b"raw-key-bytes")
            .unwrap();

        let listed = store.stored_keys("example.invalid", 22);

        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].algorithm, "unknown");
        assert!(!listed[0].algorithm.contains("__"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_stored_keys_does_not_change_trust_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::test_support::database_host_keys(dir.path()).await;
        let key = fake_key("ssh-ed25519", "a");
        store.trust("example.invalid", 22, &key).unwrap();
        let before = store.entries();

        let _ = store.stored_keys("example.invalid", 22);
        let _ = store.stored_keys("unseen.invalid", 22);

        assert_eq!(store.entries(), before);
        assert_eq!(
            store.check("example.invalid", 22, &key),
            HostKeyDecision::Trusted
        );
        assert!(matches!(
            store.check("unseen.invalid", 22, &key),
            HostKeyDecision::Unknown { .. }
        ));
    }
}

#[cfg(test)]
mod data_change_tests {
    use super::*;
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    /// Issue #672: trusting a key notifies `HostKeys`; a plain check does not.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_trust_notifies_host_keys_and_check_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let notifier = DataChangeNotifier::with_window(Duration::from_millis(30));
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        notifier.subscribe(Arc::new(move |k| {
            tx.lock().unwrap().send(k.clone()).unwrap()
        }));
        let store = crate::test_support::database_host_keys(dir.path())
            .await
            .with_data_changes(notifier);

        store.check("example.invalid", 22, b"k");
        assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
        store.trust("example.invalid", 22, b"k").unwrap();
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got, std::collections::BTreeSet::from([DataKind::HostKeys]));
    }

    /// A failed write of the trusted key sends no notification.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_failed_trust_does_not_notify() {
        let dir = tempfile::tempdir().unwrap();
        let notifier = DataChangeNotifier::with_window(Duration::from_millis(30));
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        notifier.subscribe(Arc::new(move |k| {
            tx.lock().unwrap().send(k.clone()).unwrap()
        }));
        let db = crate::test_support::security_store(dir.path()).await;
        let store = DatabaseHostKeyStore::load(db.clone())
            .await
            .unwrap()
            .with_data_changes(notifier);
        db.close().await;

        assert!(store.trust("example.invalid", 22, b"k").is_err());
        assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
    }
}

/// Issue #1719 (Spec 0101, A12.1): the database-backed store and the one-time
/// move out of `host_keys.json`.
#[cfg(test)]
mod database_tests {
    use super::*;
    use persistence_sqlite::SqliteProfileStore;

    fn fake_key(algorithm: &str, suffix: &str) -> Vec<u8> {
        let mut key = (algorithm.len() as u32).to_be_bytes().to_vec();
        key.extend_from_slice(algorithm.as_bytes());
        key.extend_from_slice(suffix.as_bytes());
        key
    }

    async fn security_store(dir: &Path) -> SqliteSecurityStore {
        SqliteProfileStore::connect_plaintext(&dir.join("db.sqlite"))
            .await
            .unwrap()
            .security_store(tokio::runtime::Handle::current())
    }

    fn write_legacy(path: &Path, entries: &[(&str, u16, &[u8])]) {
        let json: Vec<serde_json::Value> = entries
            .iter()
            .map(|(h, p, k)| {
                let hex: String = k.iter().map(|b| format!("{b:02x}")).collect();
                serde_json::json!({"host": h, "port": p, "raw_key": hex})
            })
            .collect();
        std::fs::write(path, serde_json::to_string(&json).unwrap()).unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_trust_persists_across_store_reload() {
        let dir = tempfile::tempdir().unwrap();
        let db = security_store(dir.path()).await;
        let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
        store
            .trust("example.invalid", 22, b"raw-key-bytes")
            .unwrap();
        drop(store);

        let reloaded = DatabaseHostKeyStore::load(db).await.unwrap();

        assert_eq!(
            reloaded.check("example.invalid", 22, b"raw-key-bytes"),
            HostKeyDecision::Trusted
        );
    }

    /// A12.1: the file is moved into the database, same fingerprints, the file
    /// is gone and the marker is set; a later file does not make a host trusted.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_host_keys_file_moves_into_database_and_later_file_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host_keys.json");
        let ed = fake_key("ssh-ed25519", "aaa");
        let rsa = fake_key("ssh-rsa", "bbb");
        write_legacy(&path, &[("a.invalid", 22, &ed), ("b.invalid", 2222, &rsa)]);
        let db = security_store(dir.path()).await;

        migrate_legacy_host_keys(&db, &path).await.unwrap();

        assert!(!path.exists());
        assert!(db.migration_state().await.unwrap().host_keys_done);
        let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
        assert_eq!(store.check("a.invalid", 22, &ed), HostKeyDecision::Trusted);
        assert_eq!(
            store.stored_keys("b.invalid", 2222)[0].fingerprint,
            fingerprint(&rsa)
        );

        // A file written afterwards (e.g. by someone without the database key).
        let extra = fake_key("ssh-ed25519", "evil");
        write_legacy(&path, &[("evil.invalid", 22, &extra)]);
        migrate_legacy_host_keys(&db, &path).await.unwrap();
        assert!(!path.exists(), "the stale file is removed");
        let store = DatabaseHostKeyStore::load(db).await.unwrap();
        assert!(matches!(
            store.check("evil.invalid", 22, &extra),
            HostKeyDecision::Unknown { .. }
        ));
    }

    /// A12.1: a failing database write leaves the file unchanged and sets no marker.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_failed_host_key_migration_leaves_file_and_marker_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host_keys.json");
        write_legacy(&path, &[("a.invalid", 22, &fake_key("ssh-ed25519", "a"))]);
        let before = std::fs::read(&path).unwrap();
        let db = security_store(dir.path()).await;
        // Fails at the write, after the state read succeeded.
        db.fail_inserts_into("known_host_keys").await.unwrap();

        assert!(migrate_legacy_host_keys(&db, &path).await.is_err());

        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!db.migration_state().await.unwrap().host_keys_done);
        assert!(db.host_keys().await.unwrap().is_empty());
    }

    #[test]
    fn test_2035_hex_decoder_rejects_malformed_input_without_panicking() {
        assert_eq!(hex_bytes::decode_hex("00ff1A").unwrap(), vec![0, 255, 26]);
        assert!(hex_bytes::decode_hex("abc").is_err());
        assert!(hex_bytes::decode_hex("zz").is_err());
        assert!(hex_bytes::decode_hex("é").is_err());
        assert!(hex_bytes::decode_hex("aé").is_err());
        assert!(hex_bytes::decode_hex("+1").is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_2035_bad_raw_key_leaves_move_pending() {
        for bad in ["abc", "aé", "zz"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("host_keys.json");
            let json = serde_json::json!([{"host": "a.invalid", "port": 22, "raw_key": bad}]);
            std::fs::write(&path, json.to_string()).unwrap();
            let db = security_store(dir.path()).await;

            assert!(migrate_legacy_host_keys(&db, &path).await.is_err());

            assert!(path.exists());
            assert!(!db.migration_state().await.unwrap().host_keys_done);
        }
    }

    /// Issue #2157: a legacy path whose existence cannot be determined is not
    /// "absent": the move stays pending and the next run imports normally.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn test_2157_inaccessible_legacy_file_leaves_move_pending() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("legacy");
        std::fs::create_dir(&sub).unwrap();
        let path = sub.join("host_keys.json");
        let key = fake_key("ssh-ed25519", "a");
        write_legacy(&path, &[("a.invalid", 22, &key)]);
        let db = security_store(dir.path()).await;
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::exists(&path).is_ok() {
            // Running as root: the permission bits do not apply.
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }

        let result = migrate_legacy_host_keys(&db, &path).await;

        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(result, Err(HostKeyMoveError::LegacyFile(_))));
        assert!(!db.migration_state().await.unwrap().host_keys_done);
        assert!(db.host_keys().await.unwrap().is_empty());

        migrate_legacy_host_keys(&db, &path).await.unwrap();
        assert!(db.migration_state().await.unwrap().host_keys_done);
        let store = DatabaseHostKeyStore::load(db).await.unwrap();
        assert_eq!(store.check("a.invalid", 22, &key), HostKeyDecision::Trusted);
    }

    /// Issue #2157, also as root: a parent that is a file makes the metadata
    /// lookup fail with a non-"not found" error. Unix only: Windows may report
    /// "path not found" there.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn test_2157_unresolvable_legacy_path_leaves_move_pending() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let path = blocker.join("host_keys.json");
        let db = security_store(dir.path()).await;

        let result = migrate_legacy_host_keys(&db, &path).await;

        assert!(matches!(result, Err(HostKeyMoveError::LegacyFile(_))));
        assert!(!db.migration_state().await.unwrap().host_keys_done);

        // Marker set: an inaccessible path is neither read nor an error.
        db.mark_host_keys_done().await.unwrap();
        migrate_legacy_host_keys(&db, &path).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_missing_file_just_sets_the_marker() {
        let dir = tempfile::tempdir().unwrap();
        let db = security_store(dir.path()).await;

        migrate_legacy_host_keys(&db, &dir.path().join("host_keys.json"))
            .await
            .unwrap();

        assert!(db.migration_state().await.unwrap().host_keys_done);
    }

    /// Spec 0088 A5: a poisoned lock is recovered, not a panic.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_poisoned_lock_is_recovered_by_entries_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let db = security_store(dir.path()).await;
        let store = std::sync::Arc::new(DatabaseHostKeyStore::load(db.clone()).await.unwrap());
        store.trust("a.invalid", 22, b"key-a").unwrap();
        let s = store.clone();
        let joined = std::thread::spawn(move || {
            let _guard = s.known.lock().unwrap();
            panic!("poison the host-key lock");
        })
        .join();
        assert!(joined.is_err());
        assert!(store.known.is_poisoned());

        assert_eq!(
            store.entries(),
            vec![("a.invalid".to_string(), 22, b"key-a".to_vec())]
        );
        db.replace_host_keys(&[(
            "b.invalid".to_string(),
            2222,
            "x".to_string(),
            b"key-b".to_vec(),
        )])
        .await
        .unwrap();
        store.reload().await.unwrap();
        assert_eq!(
            store.entries(),
            vec![("b.invalid".to_string(), 2222, b"key-b".to_vec())]
        );
    }

    /// Issue #2036: a failed reload trusts nothing (fail closed), also after
    /// poison recovery; a key the database no longer holds is not trusted.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_failed_reload_after_poison_recovery_trusts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let db = security_store(dir.path()).await;
        let store = std::sync::Arc::new(DatabaseHostKeyStore::load(db.clone()).await.unwrap());
        store.trust("a.invalid", 22, b"key-a").unwrap();
        let s = store.clone();
        let _ = std::thread::spawn(move || {
            let _guard = s.known.lock().unwrap();
            panic!("poison the host-key lock");
        })
        .join();
        assert!(store.known.is_poisoned());
        db.close().await;

        assert!(store.reload().await.is_err());

        assert!(store.entries().is_empty());
        assert!(matches!(
            store.check("a.invalid", 22, b"key-a"),
            HostKeyDecision::Mismatch { .. }
        ));
        // Not "unknown": a trust decision would replace the stored key.
        assert!(store.trust("a.invalid", 22, b"key-x").is_err());
    }

    /// A failed write must not leave the key trusted in memory.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_1719_failed_trust_write_is_an_error_and_trusts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let db = security_store(dir.path()).await;
        let store = DatabaseHostKeyStore::load(db.clone()).await.unwrap();
        db.close().await;

        assert!(store.trust("example.invalid", 22, b"k").is_err());

        assert!(matches!(
            store.check("example.invalid", 22, b"k"),
            HostKeyDecision::Unknown { .. }
        ));
    }
}
