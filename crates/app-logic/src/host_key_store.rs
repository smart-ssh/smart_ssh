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
use ssh_manager_core::ssh::{
    HostKeyDecision, HostKeyStore, SshError, StoredHostKeyInfo, TrustOutcome,
};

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

/// The finding for `key` offered by `(host, port)` against the stored keys:
/// the rule behind [`HostKeyStore::check`].
fn decide(known: &KnownHostKeys, host: &str, port: u16, key: &[u8]) -> HostKeyDecision {
    match known.get(&(host.to_string(), port, algorithm_key(key))) {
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

/// The finding a host key dialog showed, rebuilt from what it displayed: the
/// offered key and, for a changed key only, the expected fingerprint.
pub fn shown_decision(raw_key: &[u8], expected_fingerprint: Option<String>) -> HostKeyDecision {
    match expected_fingerprint {
        None => HostKeyDecision::Unknown {
            fingerprint: fingerprint(raw_key),
        },
        Some(expected_fingerprint) => HostKeyDecision::Mismatch {
            expected_fingerprint,
            actual_fingerprint: fingerprint(raw_key),
        },
    }
}

/// The error of a write while the stored keys could not be reloaded.
fn not_reloaded_error() -> SshError {
    SshError::ChannelError(
        "Host-Keys nicht speicherbar: der gespeicherte Stand konnte nach einem Import nicht neu geladen werden; bitte Smart SSH neu starten".to_string(),
    )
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
    /// Lock poisoning is tolerated (`lock_tolerating_poison`): the writers are
    /// `trust` (a single insert), `trust_if_unchanged` (replaces the entries
    /// of one host and port with the ones it read from the database; a panic
    /// in between only leaves that host looking unknown, and storing still
    /// compares with the database) and `reload` (a wholesale swap: the freshly
    /// read map, or an empty one when the read failed). Both trust paths write
    /// the database first, so a failed write leaves the map unchanged.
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
        if self.reload_failed.load(Ordering::SeqCst) {
            // The stored keys are unknown to the map; never answer "unknown
            // host". A mismatch without an expected key is refused and cannot
            // be trusted, because `trust` fails too.
            return HostKeyDecision::Mismatch {
                expected_fingerprint: String::new(),
                actual_fingerprint: fingerprint(key),
            };
        }
        decide(&known, host, port, key)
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
            return Err(not_reloaded_error());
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

    /// Compares and stores in one database transaction, and against the keys
    /// in the database, not the map: a backup import commits before the map
    /// is reloaded. The map takes over what was read for `(host, port)`.
    fn trust_if_unchanged(
        &self,
        host: &str,
        port: u16,
        key: &[u8],
        shown: &HostKeyDecision,
    ) -> Result<TrustOutcome, SshError> {
        let mut known = lock_tolerating_poison(&self.known);
        if self.reload_failed.load(Ordering::SeqCst) {
            return Err(not_reloaded_error());
        }
        let algo = algorithm_key(key);
        let (written, stored) = self
            .db
            .upsert_host_key_if_blocking(host, port, &algo, key, |rows| {
                let current = decide(&known_of_records(rows.to_vec()), host, port, key);
                current == HostKeyDecision::Trusted || current == *shown
            })
            .map_err(|e| SshError::ChannelError(format!("Host-Keys nicht speicherbar: {e}")))?;
        let mut of_host = known_of_records(stored);
        let current = decide(&of_host, host, port, key);
        if written {
            of_host.insert((host.to_string(), port, algo), key.to_vec());
        }
        known.retain(|(h, p, _), _| h != host || *p != port);
        known.extend(of_host);
        if !written {
            return Ok(TrustOutcome::Changed(current));
        }
        if let Some(notifier) = &self.data_changes {
            notifier.notify(DataKind::HostKeys);
        }
        Ok(TrustOutcome::Stored)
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
mod tests;
#[cfg(test)]
mod tests_data_change;
/// Issue #1719 (Spec 0101, A12.1): the database-backed store and the one-time
/// move out of `host_keys.json`.
#[cfg(test)]
mod tests_database;
