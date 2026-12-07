//! Persistente [`HostKeyStore`]-Implementierung (Spec 0005, Abschnitt 6).
//!
//! **Datei statt SQLite-Tabelle.** `HostKeyStore`s Trait-Dokumentation
//! nennt beide Optionen ausdrücklich als gleichwertig ("eigene Tabelle in
//! `persistence-sqlite` oder `known_hosts`-Datei"). Der Trait ist bewusst
//! **synchron** (`fn check`/`fn trust`, kein `async_trait`) — `check()`
//! wird aus `russh`s `check_server_key`-Callback heraus aufgerufen (s.
//! `ssh-transport::host_key::evaluate_host_key`), der selbst innerhalb
//! eines von `russh` gespawnten Tokio-Tasks läuft. Ein `sqlx`-Zugriff
//! (async-only) hätte dort entweder `tokio::task::block_in_place` +
//! `Handle::block_on` gebraucht — funktioniert nur auf einer
//! Multi-Thread-Runtime und bricht bei jeder künftigen Änderung der
//! Runtime-Konfiguration lautlos wieder ab — oder einen fire-and-forget
//! Hintergrund-Kanal für Schreibzugriffe. Eine einfache JSON-Datei mit
//! synchronem `std::fs`-I/O umgeht dieses Problem vollständig: kein
//! Async-Runtime-Zugriff nötig, keine Blocking-in-Runtime-Fallstricke,
//! bei der hier zu erwartenden Schreibfrequenz (ein `trust()`-Aufruf pro
//! neu gesehenem Host) auch performant genug.
//!
//! Für Fingerprints wird echtes SHA-256 (statt eines rohen Hex-Dumps des
//! kompletten Public Keys) im OpenSSH-üblichen Format `SHA256:<base64>`
//! verwendet — das ist die Darstellung, die Nutzer typischerweise von
//! `ssh-keygen -lf`/dem OpenSSH-Client kennen und mit einer anderen Quelle
//! (z. B. dem Server-Betreiber) abgleichen können.

use ssh_manager_core::data_change::{DataChangeNotifier, DataKind};
use ssh_manager_core::sync::lock_tolerating_poison;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use ssh_manager_core::ssh::{HostKeyDecision, HostKeyStore, SshError, StoredHostKeyInfo};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredEntry {
    host: String,
    port: u16,
    #[serde(with = "hex_bytes")]
    raw_key: Vec<u8>,
}

/// Minimalistische Hex-(De-)Serialisierung für `raw_key` — JSON kennt keine
/// Byte-Strings, ein `Vec<u8>` würde sonst als JSON-Zahlenarray landen
/// (unnötig groß, unlesbar).
mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        hex.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let hex = String::deserialize(d)?;
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(serde::de::Error::custom))
            .collect()
    }
}

/// Indiziert nicht mehr nur nach `(host, port)` mit einer anhängenden Liste
/// (die alte Form), sondern zusätzlich nach SSH-Algorithmus
/// ([`key_algorithm`]) — ein Schlüssel pro Host **und** Algorithmus, analog
/// zu einer echten `known_hosts`-Datei. Das ist die Grundlage dafür, dass
/// [`FileHostKeyStore::trust`] eine Rotation (neuer Key **desselben**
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

fn algorithm_key(raw_key: &[u8]) -> String {
    key_algorithm(raw_key).unwrap_or_else(|| UNPARSEABLE_ALGORITHM_SENTINEL.to_string())
}

pub struct FileHostKeyStore {
    path: PathBuf,
    known: Mutex<KnownHostKeys>,
    /// Issue #672: told after a trusted key was persisted.
    data_changes: Option<DataChangeNotifier>,
}

impl FileHostKeyStore {
    /// Lädt (falls vorhanden) `path` synchron beim Start — bewusst nicht
    /// lazy, damit ein defektes/nicht lesbares File sofort beim App-Start
    /// auffällt statt erst beim ersten `connect()`. Das Dateiformat selbst
    /// bleibt unverändert (weiterhin eine flache `Vec<StoredEntry>`, kein
    /// serialisiertes Algorithmus-Feld) — der Algorithmus wird beim Laden
    /// aus `raw_key` neu abgeleitet ([`algorithm_key`]), damit bestehende
    /// `host_keys.json`-Dateien ohne Migration weiter lesbar bleiben.
    /// Enthält eine Datei aus der Zeit vor diesem Fix für denselben
    /// (Host, Port, Algorithmus) mehrere Einträge (genau das war der Bug —
    /// ein "Trust anyway" auf einen `Mismatch` hängte den neuen Key nur an,
    /// statt den alten zu ersetzen), gewinnt beim Laden einer davon
    /// (Reihenfolge nicht garantiert) — ein Selbstheilungseffekt, strikt
    /// nicht schlechter als der vorherige Zustand, in dem alle dauerhaft
    /// vertraut blieben.
    pub fn load(path: PathBuf) -> Result<Self, String> {
        let known = if path.exists() {
            let raw = std::fs::read_to_string(&path)
                .map_err(|e| format!("Host-Key-Datei {path:?} konnte nicht gelesen werden: {e}"))?;
            let entries: Vec<StoredEntry> = serde_json::from_str(&raw)
                .map_err(|e| format!("Host-Key-Datei {path:?} ist kein gültiges JSON: {e}"))?;
            let mut map: KnownHostKeys = HashMap::new();
            for e in entries {
                let algo = algorithm_key(&e.raw_key);
                map.insert((e.host, e.port, algo), e.raw_key);
            }
            map
        } else {
            HashMap::new()
        };

        Ok(Self {
            path,
            known: Mutex::new(known),
            data_changes: None,
        })
    }

    /// Issue #672: report persisted trust changes to `notifier`.
    pub fn with_data_changes(mut self, notifier: DataChangeNotifier) -> Self {
        self.data_changes = Some(notifier);
        self
    }

    /// Issue #664: every trusted entry as `(host, port, raw key)`, sorted, for
    /// the backup snapshot (Spec 0109, C1).
    pub fn entries(&self) -> Result<Vec<(String, u16, Vec<u8>)>, SshError> {
        let known = self
            .known
            .lock()
            .map_err(|_| SshError::ChannelError("host-key store lock poisoned".into()))?;
        let mut out: Vec<(String, u16, Vec<u8>)> = known
            .iter()
            .map(|((host, port, _), raw)| (host.clone(), *port, raw.clone()))
            .collect();
        out.sort();
        Ok(out)
    }

    /// Issue #665: replaces every trusted entry with `entries` and writes the
    /// file atomically (Spec 0109, I5). Memory changes only once the file is
    /// written, so a failed write leaves the old keys in force.
    pub fn replace_all(&self, entries: Vec<(String, u16, Vec<u8>)>) -> Result<(), SshError> {
        let mut map: KnownHostKeys = HashMap::new();
        for (host, port, raw) in entries {
            let algo = algorithm_key(&raw);
            map.insert((host, port, algo), raw);
        }
        let mut known = self
            .known
            .lock()
            .map_err(|_| SshError::ChannelError("host-key store lock poisoned".into()))?;
        self.persist(&map)?;
        *known = map;
        Ok(())
    }

    fn persist(&self, known: &KnownHostKeys) -> Result<(), SshError> {
        let mut entries = Vec::new();
        for ((host, port, _algorithm), raw_key) in known {
            entries.push(StoredEntry {
                host: host.clone(),
                port: *port,
                raw_key: raw_key.clone(),
            });
        }
        let json = serde_json::to_string_pretty(&entries)
            .map_err(|e| SshError::ChannelError(format!("Host-Keys nicht serialisierbar: {e}")))?;
        write_atomically(&self.path, &json)
            .map_err(|e| SshError::ChannelError(format!("Host-Keys nicht speicherbar: {e}")))
    }
}

/// Schreibt über eine temporäre Datei + `rename` statt direkt — ein Absturz
/// mitten im Schreiben darf die bestehende, gültige Datei nicht durch eine
/// halb geschriebene ersetzen (Trust-on-First-Use-Daten sind sicherheits-
/// relevant, ein kaputtes File darf nicht stillschweigend als "kein
/// bekannter Host" interpretiert werden).
fn write_atomically(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                ssh_manager_core::fs_hardening::harden_permissions(parent, 0o700, "host_keys_dir");
            }
        }
    }
    let tmp_path = path.with_extension("json.tmp");
    std::fs::write(&tmp_path, contents)?;
    #[cfg(unix)]
    {
        ssh_manager_core::fs_hardening::harden_permissions(&tmp_path, 0o600, "host_keys");
    }
    std::fs::rename(&tmp_path, path)?;
    #[cfg(unix)]
    {
        ssh_manager_core::fs_hardening::harden_permissions(path, 0o600, "host_keys");
    }
    Ok(())
}

fn fingerprint(raw_key: &[u8]) -> String {
    let digest = Sha256::digest(raw_key);
    format!(
        "SHA256:{}",
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(digest)
    )
}

impl HostKeyStore for FileHostKeyStore {
    /// Schlägt gezielt für `(host, port, Algorithmus von `key`)` nach. Ist
    /// für diesen Algorithmus nichts gespeichert, wohl aber ein Key eines
    /// ANDEREN Algorithmus für denselben Host und Port, ist das kein
    /// `Unknown`, sondern ein `Mismatch` (Spec 0005, Abschnitt 6.1): der Host
    /// ist bekannt, der angebotene Key ist es nicht. `expected_fingerprint`
    /// nennt dann die gespeicherten Keys (nach Algorithmus sortiert). Nur
    /// ein Host ohne jeden gespeicherten Key ist `Unknown`.
    fn check(&self, host: &str, port: u16, key: &[u8]) -> HostKeyDecision {
        let known = lock_tolerating_poison(&self.known);
        let algo = algorithm_key(key);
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
        let algo = algorithm_key(key);
        known.insert((host.to_string(), port, algo), key.to_vec());
        self.persist(&known)?;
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

    #[test]
    fn test_offered_key_type_reports_algorithm_or_none() {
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

    #[test]
    fn test_unknown_host_yields_unknown_decision() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();

        let decision = store.check("example.invalid", 22, b"raw-key-bytes");

        assert!(matches!(decision, HostKeyDecision::Unknown { .. }));
    }

    #[test]
    fn test_trusted_host_yields_trusted_decision_for_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();

        store
            .trust("example.invalid", 22, b"raw-key-bytes")
            .unwrap();
        let decision = store.check("example.invalid", 22, b"raw-key-bytes");

        assert_eq!(decision, HostKeyDecision::Trusted);
    }

    #[test]
    fn test_multiple_algorithms_per_host_coexist() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();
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
    #[test]
    fn test_new_algorithm_for_known_host_is_mismatch_not_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();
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

    /// Keys of another host or another port do not make a host known.
    #[test]
    fn test_key_of_other_host_or_port_keeps_first_contact_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();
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
    #[test]
    fn test_trusting_key_of_new_algorithm_keeps_the_known_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();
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

    #[test]
    fn test_trusted_keys_of_other_types_only_when_no_key_of_the_offered_type() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();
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

    /// **Der eigentliche Fix des unabhängigen Review-Passes** (Spec 0005):
    /// bestätigt der Nutzer einen `Mismatch` ("trotzdem vertrauen"), muss
    /// der ALTE Key danach nicht mehr vertraut sein. Vorher blieb er als
    /// zusätzlicher Eintrag neben dem neuen bestehen — ein Angreifer mit
    /// dem alten (z. B. geleakten, gerade deshalb rotierten) Key konnte
    /// dadurch nach der Rotation weiterhin unbemerkt MITMen, ganz ohne
    /// erneuten Dialog.
    #[test]
    fn test_trusting_a_mismatched_key_replaces_the_old_one_not_appends() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();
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

    #[test]
    fn test_changed_key_yields_mismatch_decision() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();

        store.trust("example.invalid", 22, b"old-key").unwrap();
        let decision = store.check("example.invalid", 22, b"new-key");

        assert!(matches!(decision, HostKeyDecision::Mismatch { .. }));
    }

    #[test]
    fn test_trust_persists_across_store_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host_keys.json");

        let store = FileHostKeyStore::load(path.clone()).unwrap();
        store
            .trust("example.invalid", 22, b"raw-key-bytes")
            .unwrap();
        drop(store);

        let reloaded = FileHostKeyStore::load(path).unwrap();
        let decision = reloaded.check("example.invalid", 22, b"raw-key-bytes");

        assert_eq!(decision, HostKeyDecision::Trusted);
    }

    #[cfg(unix)]
    #[test]
    fn test_t10_posix_permissions_enforced() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("host_keys.json");
        let store = FileHostKeyStore::load(path.clone()).unwrap();
        store.trust("example.invalid", 22, b"key1").unwrap();

        let file_meta = std::fs::metadata(&path).unwrap();
        assert_eq!(file_meta.permissions().mode() & 0o777, 0o600);

        let parent_meta = std::fs::metadata(path.parent().unwrap()).unwrap();
        assert_eq!(parent_meta.permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn test_stored_keys_lists_one_entry_per_algorithm_matching_check_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();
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

    #[test]
    fn test_stored_keys_unknown_host_or_port_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();
        store
            .trust("example.invalid", 22, &fake_key("ssh-ed25519", "a"))
            .unwrap();

        assert!(store.stored_keys("nope.invalid", 22).is_empty());
        assert!(store.stored_keys("example.invalid", 2222).is_empty());
    }

    #[test]
    fn test_stored_keys_unparseable_algorithm_gets_neutral_label() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json")).unwrap();
        store
            .trust("example.invalid", 22, b"raw-key-bytes")
            .unwrap();

        let listed = store.stored_keys("example.invalid", 22);

        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].algorithm, "unknown");
        assert!(!listed[0].algorithm.contains("__"));
    }

    #[test]
    fn test_stored_keys_does_not_change_trust_state_or_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("host_keys.json");
        let store = FileHostKeyStore::load(path.clone()).unwrap();
        let key = fake_key("ssh-ed25519", "a");
        store.trust("example.invalid", 22, &key).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();

        let _ = store.stored_keys("example.invalid", 22);
        let _ = store.stored_keys("unseen.invalid", 22);

        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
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
    #[test]
    fn test_trust_notifies_host_keys_and_check_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let notifier = DataChangeNotifier::with_window(Duration::from_millis(30));
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        notifier.subscribe(Arc::new(move |k| {
            tx.lock().unwrap().send(k.clone()).unwrap()
        }));
        let store = FileHostKeyStore::load(dir.path().join("host_keys.json"))
            .unwrap()
            .with_data_changes(notifier);

        store.check("example.invalid", 22, b"k");
        assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
        store.trust("example.invalid", 22, b"k").unwrap();
        let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(got, std::collections::BTreeSet::from([DataKind::HostKeys]));
    }
}
