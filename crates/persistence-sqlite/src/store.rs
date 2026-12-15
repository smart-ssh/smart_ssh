use std::path::Path;

use async_trait::async_trait;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use sqlx::Row;

use uuid::Uuid;

use ssh_manager_core::data_change::{DataChangeNotifier, DataKind};
use ssh_manager_core::profiles::{
    Group, GroupId, NoteEditor, NoteRevision, NoteTarget, ProfileError, ProfileResult,
    ProfileStore, Server, ServerListing, UnusableReason, UnusableServer,
};
use ssh_manager_core::shared::ServerId;

use crate::backup_store::ServerRow;
use crate::error::{PersistenceError, PersistenceResult};
use crate::mapping::{
    auth_method_from_json, auth_method_to_json, parse_timestamp, parse_uuid,
    post_ingest_policy_from_text, post_ingest_policy_to_text,
};
use crate::server_columns::{
    bind_server_row, PROFILE_INSERT, PROFILE_INSERT_COLUMNS, PROFILE_UPDATE,
    PROFILE_UPDATE_COLUMNS, SELECT_LIST,
};

/// Spec 0059, Fall 4: prüft aktiv, ob `dir` beschreibbar ist, statt sich auf
/// einen mehrdeutigen `sqlx`-Fehlercode aus dem eigentlichen Connect-Versuch
/// zu verlassen (s. Aufrufer-Kommentar in [`SqliteProfileStore::connect_prepared`]).
/// Legt eine Testdatei mit zufälligem Namen an (Kollisionen mit einem
/// gleichzeitig laufenden zweiten Prozess sind unkritisch — beide Probes
/// würden unabhängig voneinander erfolgreich anlegen/löschen) und entfernt
/// sie sofort wieder; ändert also nichts an den tatsächlichen Nutzdaten in
/// `dir`.
fn probe_directory_writable(dir: &Path) -> std::io::Result<()> {
    let probe_path = dir.join(format!(
        ".smart-ssh-write-probe-{}-{}",
        std::process::id(),
        Uuid::new_v4()
    ));
    std::fs::write(&probe_path, b"")?;
    let _ = std::fs::remove_file(&probe_path);
    Ok(())
}

/// Issue #42: Ist `result` ein Fehler, wird `pool` geschlossen und auf das
/// Ende des Schließens **gewartet**, bevor der Fehler unverändert
/// zurückgeht. Für jeden Fehlerweg in
/// [`SqliteProfileStore::connect_with_probe`] nach dem Pool-Aufbau — ein
/// bloßer `Drop` schließt die Verbindung erst im Hintergrund.
async fn close_on_error<T, E>(pool: &SqlitePool, result: Result<T, E>) -> Result<T, E> {
    if result.is_err() {
        pool.close().await;
    }
    result
}

/// SQLite-gestützte Implementierung von [`ProfileStore`] (Spec 0004,
/// Abschnitt 5).
///
/// Nutzt durchgehend die Runtime-API von `sqlx` (`sqlx::query`/
/// `sqlx::query_scalar`, manuelles Zeilen-Mapping), nicht die
/// compile-time-geprüften `query!`/`query_as!`-Makros — Letztere würden
/// beim Bauen entweder eine laufende DB unter `DATABASE_URL` oder einen
/// eingecheckten Offline-Cache (`cargo sqlx prepare`) voraussetzen, was
/// hier bewusst vermieden wurde. Siehe
/// `docs/adr/0006-sqlx-runtime-checked-queries.md`.
pub struct SqliteProfileStore {
    // `pub(crate)` statt privat: die Testsuite (`crate::tests`, ein
    // Geschwister-, kein Kind-Modul von `store`) muss gelegentlich Zustand
    // direkt über den Pool verifizieren, den der `ProfileStore`-Trait nicht
    // exponiert (z. B. Zeilenzahl in `server_tags`/`note_revisions`) — kein
    // Teil der öffentlichen Crate-API.
    pub(crate) pool: SqlitePool,
    /// Issue #504: observer for removed chat sessions (shared with every
    /// chat store made from this store).
    pub(crate) chat_removal: crate::chat_session_store::RemovalHook,
    /// Issue #672: coalesced "data changed" notification, shared with the
    /// policy, AI-provider and credential stores made from this store.
    pub(crate) data_changes: DataChangeNotifier,
}

/// Issue #1145: in test builds a dropped store hands its pool to a guard that
/// closes it and waits, so the process never runs its exit handlers
/// (`sqlcipher_atexit`) while the worker thread is still closing the
/// connection. Production keeps the
/// pool until the end of the program and is unchanged.
#[cfg(any(test, feature = "test-support"))]
impl Drop for SqliteProfileStore {
    fn drop(&mut self) {
        crate::test_exit_guard::close_before_exit(&self.pool);
    }
}

impl SqliteProfileStore {
    /// Baut den Connection-Pool zu `db_path` auf, führt die eingebetteten
    /// Migrationen aus (`sqlx::migrate!()` — zur Compile-Zeit eingebettet,
    /// nicht zur Laufzeit von Disk gelesen) und aktiviert
    /// `PRAGMA foreign_keys`. Legt fehlende Elternverzeichnisse von
    /// `db_path` an, damit ein frischer App-Datenordner (erster Start) nicht
    /// manuell vorbereitet werden muss.
    ///
    /// **Unverschlüsselt** — nicht der Weg, den die App beim Start nimmt;
    /// der ist [`Self::connect_encrypted`] (Spec 0101, A1/A2). Diese Fassung
    /// besteht für Tests, für das Beispiel `add_test_server` und als
    /// Baustein der Umwandlung (A6).
    ///
    /// **Der Name sagt es absichtlich:** Ein Aufruf dieser Funktion im
    /// Startpfad wäre „Weiterlauf im Klartext" und damit genau das, was §6
    /// („Keine stillen Rückfälle") verbietet.
    ///
    /// **Hinter `test-support`:** `cargo build --workspace` (ohne das
    /// Feature, s. `AGENTS.md`) fängt so einen Aufruf aus Produktivcode ab,
    /// wie bei `connect_with`. `cargo test` und `cargo clippy --all-targets`
    /// haben das Feature dagegen **an** — der Schutz hängt am letzten
    /// Schritt des Gates.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn connect_plaintext(db_path: &Path) -> PersistenceResult<Self> {
        let options = SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true);
        Self::connect_prepared(db_path, options, false).await
    }

    /// Spec 0101, A2/A4/A8: öffnet die Datei mit dem aus dem Wurzelschlüssel
    /// abgeleiteten Datenbankschlüssel.
    ///
    /// **A4 — die Lesbarkeit wird vor `migrate!` geprüft.** Ohne diese
    /// Prüfung käme für einen Schlüssel-Fall der Fehler aus dem
    /// Migrationslauf zurück: gemessen `code 7 „out of memory"` (s. Spec
    /// 0101 §1). Das ist für einen Nutzer eine Falschauskunft und für den
    /// Startdialog nicht von „Datenbank beschädigt" zu unterscheiden.
    /// Deshalb zuerst eine billige Leseabfrage, deren Fehlschlag als
    /// [`PersistenceError::NotReadableWithKey`] zurückkommt — die Grundlage
    /// für Dialog D2.
    ///
    /// Legt eine fehlende Datei an; eine Datenbank ohne Migrationsverlauf
    /// beginnt mit allen Umzugs-Vermerken auf „erledigt" (Spec 0101, A12.1).
    ///
    /// Der Aufrufer hat zu diesem Zeitpunkt bereits entschieden, dass die
    /// Datei entweder fehlt oder verschlüsselt ist (Tabelle A3); eine
    /// Klartext-Datei muss **vor** diesem Aufruf umgewandelt sein
    /// ([`crate::convert_plaintext_database`]), sonst ist sie hier
    /// schlicht nicht lesbar.
    pub async fn connect_encrypted(
        db_path: &Path,
        key: &ssh_manager_core::crypto::DatabaseKey,
    ) -> PersistenceResult<Self> {
        let options = crate::encryption::encrypted_connect_options(db_path, key);
        // A2: Ein Fehler aus diesem Aufruf kann die Anweisung zitieren, die
        // ihn ausgelöst hat — und das ist auf diesem Weg die Anweisung mit
        // dem Schlüssel (gemessen, s. `encryption::contains_key_material`).
        // Deshalb läuft **jeder** Fehler dieses Wegs durch die Prüfung, nicht
        // nur die, bei denen es naheliegt.
        Self::connect_prepared(db_path, options, true)
            .await
            .map_err(|err| crate::encryption::redact_if_key_bearing(err, key))
    }

    /// Der gemeinsame Rumpf von [`Self::connect_plaintext`] und
    /// [`Self::connect_encrypted`]: Verzeichnis- und Datei-Proben (Spec
    /// 0059, Fall 4), Pool aufbauen, bei `probe_readable` die Lesbarkeit
    /// prüfen (A4), migrieren, Rechte setzen. Nur bei `probe_readable` (dem
    /// verschlüsselten Startweg) bekommt eine Datenbank ohne Migrationsverlauf
    /// vorher alle Umzugs-Vermerke auf „erledigt" (Spec 0101, A12.1).
    async fn connect_prepared(
        db_path: &Path,
        options: SqliteConnectOptions,
        probe_readable: bool,
    ) -> PersistenceResult<Self> {
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(sqlx::Error::Io)?;
                #[cfg(unix)]
                {
                    ssh_manager_core::fs_hardening::harden_permissions(
                        parent,
                        0o700,
                        "database_dir",
                    );
                }
                // Spec 0059, Fall 4: `create_dir_all` gibt `Ok` zurück, wenn
                // `parent` bereits existiert — auch wenn es nicht beschreibbar
                // ist. Ohne diese aktive Probe würde SQLite den Fehler erst
                // beim Öffnen mit einem mehrdeutigen, je nach Plattform
                // unterschiedlichen Fehlercode zurückgeben, den
                // `PersistenceError::classify` nicht sicher von "DB
                // beschädigt" unterscheiden könnte (s. `ConnectFailureKind`-
                // Doc-Kommentar) — mit der Folge, dass der Startfehler-Dialog
                // fälschlich zu einer Backup-Wiederherstellung rät, obwohl
                // die Datenbank intakt ist. Deshalb eine deterministische
                // Schreibprobe; ein `PermissionDenied` daraus landet über den
                // `sqlx::Error::Io`-Pfad in `ConnectFailureKind::PermissionDenied`.
                probe_directory_writable(parent).map_err(sqlx::Error::Io)?;
            }
        }
        // Existiert die DB-Datei bereits, aber nur SIE (nicht das
        // Verzeichnis) ist nicht mehr beschreibbar, deckt der Verzeichnis-
        // Probe oben das nicht ab — separater Probe direkt auf der Datei,
        // ohne ihren Inhalt zu verändern (kein `truncate`).
        if db_path.exists() {
            std::fs::OpenOptions::new()
                .write(true)
                .open(db_path)
                .map_err(sqlx::Error::Io)?;
        }

        let store = Self::connect_with_probe(options, probe_readable).await?;
        #[cfg(unix)]
        {
            if db_path.exists() {
                ssh_manager_core::fs_hardening::harden_permissions(db_path, 0o600, "database");
            }
        }
        Ok(store)
    }

    /// Interner Einstiegspunkt für Tests: baut einen Store direkt aus
    /// [`SqliteConnectOptions`] auf, z. B. gegen eine In-Memory-DB
    /// (`SqliteConnectOptions::new().filename(":memory:")`), ohne den Umweg
    /// über einen echten Dateipfad zu gehen. Bewusst `pub(crate)`, nicht
    /// Teil der öffentlichen API.
    ///
    /// Nur `#[cfg(test)]`: Der Produktivpfad geht über
    /// [`Self::connect_encrypted`], und `connect_with` lässt den Schlüssel
    /// frei — ein Aufruf aus Produktivcode wäre genau der „Weiterlauf im
    /// Klartext", den §6 verbietet. `cargo build --workspace` (ohne
    /// `test-support`) fängt ihn jetzt ab.
    #[cfg(test)]
    pub(crate) async fn connect_with(options: SqliteConnectOptions) -> PersistenceResult<Self> {
        Self::connect_with_probe(options, false).await
    }

    /// Wie [`Self::connect_with`], zusätzlich mit der Lesbarkeitsprüfung aus
    /// A4 (s. [`Self::connect_encrypted`]), wenn `probe_readable` gesetzt ist.
    ///
    /// Der Pool hat genau **eine** Verbindung: SQLite profitiert bei einem
    /// einzelnen lokalen Nutzer/Prozess kaum von mehreren (sein
    /// Locking-Modell serialisiert Schreibzugriffe ohnehin), und für
    /// `:memory:`-Datenbanken ist sie **notwendig** — jede Verbindung dorthin
    /// bekäme sonst ihre eigene, isolierte Datenbank.
    pub(crate) async fn connect_with_probe(
        options: SqliteConnectOptions,
        probe_readable: bool,
    ) -> PersistenceResult<Self> {
        // `foreign_keys` ist eine PRO-VERBINDUNG-Pragma, kein Pool-weiter
        // Zustand. `.foreign_keys(true)` auf den `SqliteConnectOptions`
        // verankert sie beim Verbindungsaufbau, unabhängig von der
        // Pool-Größe oder einem künftigen sqlx-Default-Wechsel — sonst
        // würden alle `ON DELETE CASCADE`/`SET NULL`-Regeln aus dem Schema
        // still wirkungslos (Spec 0004).
        let options = options.foreign_keys(true);
        #[cfg(any(test, feature = "test-support"))]
        crate::test_exit_guard::init_openssl_without_atexit();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            // Spec 0101, A2: **kein** Neuaufbau der
            // Verbindung zur Laufzeit. `sqlx` ersetzt eine Verbindung sonst
            // nach `idle_timeout`/`max_lifetime`, und dabei laeuft der
            // `PRAGMA key`-Block erneut -- aber nicht mehr innerhalb von
            // `connect_encrypted`, sondern mitten in einer beliebigen
            // Abfrage. Ein Fehler daraus kaeme als
            // `ProfileError::Backend(err.to_string())` ins Frontend und ins
            // Log, ohne die Redaktion aus `redact_if_key_bearing` zu
            // durchlaufen. Mit einer einzigen, dauerhaft gehaltenen
            // Verbindung auf eine lokale Datei gibt es diesen Weg nicht --
            // und zu gewinnen war dabei ohnehin nichts: Es gibt nur einen
            // Nutzer, einen Prozess und eine Verbindung.
            .idle_timeout(None)
            .max_lifetime(None)
            // Und kein Austausch wegen eines fehlgeschlagenen `ping`:
            // `test_before_acquire` ist bei `sqlx`
            // voreingestellt, und scheitert der Ping, wird die Verbindung
            // hart geschlossen und beim nächsten `acquire` **neu**
            // aufgebaut — wieder mit dem `PRAGMA key`-Block, aber nicht mehr
            // innerhalb von `connect_encrypted` und damit außerhalb der
            // Redaktion. Unbedenklich abzuschalten: eine lokale Datei, ein
            // Prozess, `min_connections` steht auf 0.
            .test_before_acquire(false)
            .connect_with(options)
            .await?;

        // Spec 0101, A4: die Lesbarkeit **vor** der Migration prüfen. Eine
        // Abfrage auf `sqlite_master` ist der billigste Zugriff, der den
        // Dateikopf tatsächlich entschlüsseln muss — `connect_with` selbst
        // öffnet die Datei nur und liest ihren Inhalt noch nicht (derselbe
        // gemessene Mechanismus wie in `error.rs`, s. dortiger Kommentar zu
        // `code 26`).
        //
        // Der Fehler wird **nicht** weitergegeben: Sein Text käme aus
        // SQLite („file is not a database") und wäre im Startdialog nicht
        // von einer beschädigten Datei zu unterscheiden. Stattdessen ein
        // eigener Fehler ohne Nutzlast — kein Schlüsselmaterial, kein
        // Bibliothekstext (A2).
        if probe_readable {
            if let Err(err) = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sqlite_master")
                .fetch_one(&pool)
                .await
            {
                tracing::warn!(
                    // `err` ist der Fehler der Leseabfrage, nicht des
                    // Verbindungsaufbaus — er kann den `PRAGMA key`-Wert
                    // nicht zitieren (die Abfrage enthält ihn nicht).
                    error = %err,
                    "database is not readable with the derived key"
                );
                pool.close().await;
                return Err(PersistenceError::NotReadableWithKey);
            }
        }

        // A database that is empty at this point (no migration ever ran) has
        // never had a `settings.json` or `host_keys.json` that belongs to it:
        // whatever such a file holds was written without this database's key
        // (Spec 0101, A12.1). All move markers are therefore created as
        // "done" in one transaction before the first migration, so no crash
        // window leaves a new database that would adopt those files. Only the
        // encrypted start-up path does this (`probe_readable`).
        close_on_error(
            &pool,
            Self::mark_new_database_moved(&pool, probe_readable).await,
        )
        .await?;
        // Spec 0047: eigene Log-Zeilen für Start/Ende der Migration — sonst
        // ist aus dem Log nicht zu unterscheiden, ob die Migration hängt
        // oder die Verbindung nie aufgebaut wurde.
        tracing::info!("running database migrations");
        // Ab hier existiert der Pool (Issue #42). Jeder Fehlerweg schließt
        // ihn und **wartet** darauf (`close_on_error`), statt ihn nur zu
        // droppen — sonst schließt `sqlx` die Verbindung erst irgendwann
        // im Hintergrund, `-wal`/`-shm` überleben den gescheiterten Start,
        // und unter Windows lässt sich die Datei noch nicht umbenennen
        // (s. [`Self::close`]). Der Fehler selbst bleibt unverändert, damit
        // `classify` (z. B. `SchemaTooNew`) dasselbe Ergebnis liefert.
        // Ein künftiger Fehlerweg nach dem Pool-Aufbau folgt derselben Regel.
        close_on_error(&pool, sqlx::migrate!().run(&pool).await).await?;
        tracing::info!("database migrations complete");

        Ok(Self {
            pool,
            chat_removal: Default::default(),
            data_changes: Default::default(),
        })
    }

    /// Creates `security_data_migration` with all flags set when the database
    /// has no migration history yet (see the call site). Migration 0034
    /// leaves an existing table and row alone. The table definition is the
    /// same as in migration 0034
    /// (`tests_encryption::test_1719_the_marker_table_of_a_new_database_matches_migration_0034`
    /// compares the two). The marker is checkpointed into the main file, so
    /// removing a leftover `-wal` does not bring the move back.
    pub(crate) async fn mark_new_database_moved(
        pool: &SqlitePool,
        encrypted_startup: bool,
    ) -> PersistenceResult<()> {
        if !encrypted_startup {
            return Ok(());
        }
        let mut tx = pool.begin().await?;
        let has_history: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations'",
        )
        .fetch_one(&mut *tx)
        .await?;
        if has_history == 0 {
            sqlx::query(
                "CREATE TABLE IF NOT EXISTS security_data_migration (
                    id              INTEGER PRIMARY KEY CHECK (id = 1),
                    settings_done   INTEGER NOT NULL DEFAULT 0 CHECK (settings_done IN (0, 1)),
                    host_keys_done  INTEGER NOT NULL DEFAULT 0 CHECK (host_keys_done IN (0, 1)),
                    mcp_token_done  INTEGER NOT NULL DEFAULT 0 CHECK (mcp_token_done IN (0, 1))
                )",
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT OR IGNORE INTO security_data_migration (id, settings_done, host_keys_done, mcp_token_done) VALUES (1, 1, 1, 1)",
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        if has_history == 0 {
            crate::security_store::checkpoint_truncate(pool).await?;
        }
        Ok(())
    }

    /// Spec 0059 (fataler Startfehler-Dialog), Fall 1: die höchste
    /// Migrations-Versionsnummer, die dieses Binary kennt ("Y" in "Die DB
    /// wurde mit Version X angelegt, dieses Programm kennt bis Y") —
    /// dieselben, zur Kompilierzeit eingebetteten Migrationen wie
    /// `sqlx::migrate!().run(&pool)` in `connect_with_probe` (derselbe
    /// Makroaufruf, `sqlx` liest dafür nie zur Laufzeit von der Platte), hier nur zusätzlich abgefragt statt ausgeführt —
    /// kein zweiter I/O-Zugriff.
    pub(crate) fn max_known_migration_version() -> i64 {
        sqlx::migrate!()
            .iter()
            .map(|m| m.version)
            .max()
            .unwrap_or(0)
    }

    /// Issue #672: the notifier that fires after committed changes to the
    /// user data set. Subscribe here to react to them.
    pub fn data_changes(&self) -> DataChangeNotifier {
        self.data_changes.clone()
    }

    /// Schließt den Pool und wartet, bis alle Verbindungen zu sind.
    ///
    /// Spec 0101: Nötig, sobald eine Datei nach dem Öffnen noch umbenannt
    /// oder roh gelesen wird — unter Windows lässt sich eine offene Datei
    /// nicht umbenennen, und ein noch nicht geschlossenes WAL macht einen
    /// Rohdatei-Vergleich wertlos. Vorher kamen nur die Tests dieser Crate
    /// über `self.pool` daran.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Baut einen [`crate::SqliteAiProviderStore`], der sich denselben
    /// Connection-Pool (und damit dieselbe bereits migrierte Datenbank)
    /// teilt, statt eine zweite, unabhängige Verbindung zu öffnen — s.
    /// Modul-Kommentar von `crate::ai_provider_store` zur Begründung, warum
    /// das ein eigener Store statt einer Erweiterung von
    /// `SqliteProfileStore` ist.
    pub fn ai_provider_store(&self) -> crate::SqliteAiProviderStore {
        crate::SqliteAiProviderStore::new(self.pool.clone(), self.data_changes.clone())
    }

    /// Spec 0101, A9: der produktive [`CredentialStore`] auf **demselben**
    /// Pool — kein zweiter Pool und keine zweite Verbindung auf dieselbe
    /// SQLCipher-Datei (die hieße ein zweiter `PRAGMA key`-Block außerhalb
    /// von [`Self::connect_encrypted`] und damit außerhalb der Redaktion,
    /// A2).
    ///
    /// `handle`: Der Trait ist synchron, `sqlx` ist es nicht — s.
    /// Modul-Kommentar von `crate::credential_store` zur gemessenen
    /// Brücke und warum der Griff hereingereicht statt hier geholt wird.
    ///
    /// [`CredentialStore`]: ssh_manager_core::profiles::CredentialStore
    pub fn credential_store(&self, handle: tokio::runtime::Handle) -> crate::SqliteCredentialStore {
        crate::SqliteCredentialStore::new(self.pool.clone(), handle, self.data_changes.clone())
    }

    /// Spec 0101, A10: der festgehaltene Zustand des Secret-Umzugs —
    /// `(state, pending_refs)` aus `secret_migration_state`.
    ///
    /// Die Entscheidungen darüber liegen in `app_logic::secret_migration`;
    /// diese Crate liest und schreibt nur.
    pub async fn secret_migration_state(&self) -> PersistenceResult<(String, Vec<String>)> {
        let row =
            sqlx::query("SELECT state, pending_refs FROM secret_migration_state WHERE id = 1")
                .fetch_one(&self.pool)
                .await?;
        let state: String = row.get("state");
        let pending: String = row.get("pending_refs");
        // Eine unlesbare Liste wird **nicht** als „leer" behandelt: leer
        // heißt „nichts mehr zu löschen", und das wäre genau die falsche
        // Auskunft. Stattdessen ein Fehler, den der Aufrufer sieht.
        let pending: Vec<String> = serde_json::from_str(&pending)
            .map_err(|err| PersistenceError::Connect(sqlx::Error::Decode(Box::new(err))))?;
        Ok((state, pending))
    }

    /// Spec 0101, A10: setzt Zustand und Löschliste in einem Schritt — die
    /// beiden gehören zusammen (ein Zustand `moved` ohne seine Liste wäre
    /// ein Zustand, aus dem niemand mehr weiß, was zu löschen ist).
    pub async fn set_secret_migration_state(
        &self,
        state: &str,
        pending_refs: &[String],
    ) -> PersistenceResult<()> {
        // **Kein `unwrap_or_else(|| "[]")`**: Die
        // Leseseite oben behandelt eine unlesbare Liste ausdrücklich nicht
        // als „leer", weil leer „nichts mehr zu löschen" heißt. Auf der
        // Schreibseite stillschweigend `[]` einzusetzen wäre genau diese
        // falsche Auskunft, nur eine Schicht früher. Praktisch
        // unerreichbar (eine `Vec<String>` serialisiert immer), aber die
        // Begründung muss auf beiden Seiten dieselbe sein.
        let pending = serde_json::to_string(pending_refs)
            .map_err(|err| PersistenceError::Connect(sqlx::Error::Encode(Box::new(err))))?;
        sqlx::query("UPDATE secret_migration_state SET state = ?, pending_refs = ? WHERE id = 1")
            .bind(state)
            .bind(pending)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Security settings and trusted host keys on the same pool (issue #1719).
    /// `handle` is the runtime the synchronous `HostKeyStore` calls block on
    /// (see [`crate::runtime_bridge`]).
    pub fn security_store(&self, handle: tokio::runtime::Handle) -> crate::SqliteSecurityStore {
        crate::SqliteSecurityStore::new(self.pool.clone(), handle)
    }

    /// Issue #664: snapshot and backup key access on the same pool.
    pub fn backup_store(&self) -> crate::SqliteBackupStore {
        crate::SqliteBackupStore::new(self.pool.clone(), self.data_changes.clone())
    }

    /// Wie [`Self::ai_provider_store`], für Filter-Regeln (Spec 0009).
    pub fn policy_store(&self) -> crate::SqlitePolicyStore {
        crate::SqlitePolicyStore::new(self.pool.clone(), self.data_changes.clone())
    }

    /// Wie [`Self::ai_provider_store`], für die Chat-Prompt-Historie (Spec
    /// 0015).
    pub fn prompt_history_store(&self) -> crate::SqlitePromptHistoryStore {
        crate::SqlitePromptHistoryStore::new(self.pool.clone())
    }

    /// Wie [`Self::ai_provider_store`], für persistente Chat-Sitzungen
    /// (Spec 0034).
    pub fn chat_session_store(&self) -> crate::SqliteChatSessionStore {
        crate::SqliteChatSessionStore::with_removal_hook(
            self.pool.clone(),
            self.chat_removal.clone(),
        )
    }

    /// Issue #504 (ADR 0141): registers the observer told about every removed
    /// chat session (single delete, retention, server delete). Set once; a
    /// second call is ignored.
    pub fn set_chat_removal_observer(
        &self,
        observer: std::sync::Arc<dyn crate::ChatSessionRemovalObserver>,
    ) {
        let _ = self.chat_removal.set(observer);
    }

    /// Ids of the chat sessions that exist now (Issue #504, `reconcile`).
    pub async fn chat_session_ids(&self) -> Result<Vec<uuid::Uuid>, String> {
        let rows: Vec<String> = sqlx::query_scalar("SELECT id FROM chat_sessions")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(rows
            .iter()
            .filter_map(|raw| uuid::Uuid::parse_str(raw).ok())
            .collect())
    }

    async fn fetch_tags(&self, server_id: &str) -> ProfileResult<Vec<String>> {
        let mut conn = self.pool.acquire().await.map_err(backend_err)?;
        fetch_tags_in(&mut conn, server_id).await
    }
}

/// The one tag query: sorted tags of a server on the given connection, so a
/// caller inside a transaction reads them in the same snapshot.
async fn fetch_tags_in(
    conn: &mut sqlx::SqliteConnection,
    server_id: &str,
) -> ProfileResult<Vec<String>> {
    let rows = sqlx::query("SELECT tag FROM server_tags WHERE server_id = ? ORDER BY tag")
        .bind(server_id)
        .fetch_all(conn)
        .await
        .map_err(backend_err)?;
    Ok(rows
        .into_iter()
        .map(|row| row.get::<String, _>("tag"))
        .collect())
}

fn row_to_group(row: &sqlx::sqlite::SqliteRow) -> ProfileResult<Group> {
    let id: String = row.get("id");
    let parent_id: Option<String> = row.get("parent_id");
    let created_at: String = row.get("created_at");
    let updated_at: String = row.get("updated_at");

    Ok(Group {
        id: GroupId(parse_uuid(&id, "groups.id")?),
        name: row.get("name"),
        parent_id: parent_id
            .map(|raw| parse_uuid(&raw, "groups.parent_id"))
            .transpose()?
            .map(GroupId),
        notes: row.get("notes"),
        created_at: parse_timestamp(&created_at, "groups.created_at")?,
        updated_at: parse_timestamp(&updated_at, "groups.updated_at")?,
    })
}

/// Issue #100: eine `servers`-Zeile, deren Anmeldeart unlesbar ist, als
/// nicht nutzbarer Eintrag. Nur die Anmeldeart darf unlesbar sein, ohne
/// dass die Abfrage scheitert — andere unlesbare Spalten (ID, Gruppe,
/// Zeitstempel, Port) bleiben ein harter Fehler wie bisher, denn sie
/// entstehen nicht durch einen Versionswechsel. Die Zeile selbst wird nie
/// verändert: Mit der neueren Version ist sie unverändert lesbar.
fn row_to_unusable_server(
    row: &sqlx::sqlite::SqliteRow,
    reason: UnusableReason,
) -> ProfileResult<UnusableServer> {
    let id: String = row.get("id");
    let group_id: Option<String> = row.get("group_id");
    let port_raw: i64 = row.get("port");
    Ok(UnusableServer {
        id: ServerId(parse_uuid(&id, "servers.id")?),
        name: row.get("name"),
        host: row.get("host"),
        port: u16::try_from(port_raw)
            .map_err(|_| ProfileError::Backend(format!("port {port_raw} passt nicht in u16")))?,
        username: row.get("username"),
        group_id: group_id
            .map(|raw| parse_uuid(&raw, "servers.group_id"))
            .transpose()?
            .map(GroupId),
        reason,
    })
}

/// Fehler für [`ProfileStore::get_server`] auf einen nicht nutzbaren
/// Server: sichtbar scheitern, nie ein Ersatzwert.
fn unusable_server_error(server: &UnusableServer) -> ProfileError {
    let why = match server.reason {
        UnusableReason::UnknownAuthMethod => "unbekannte Anmeldeart (neuere Version?)",
        UnusableReason::UnreadableAuthMethod => "Anmeldeart nicht lesbar",
    };
    ProfileError::Backend(format!("Server {} ist nicht nutzbar: {why}", server.id.0))
}

fn row_to_server(row: &sqlx::sqlite::SqliteRow, tags: Vec<String>) -> ProfileResult<Server> {
    let id: String = row.get("id");
    let group_id: Option<String> = row.get("group_id");
    let jump_host_id: Option<String> = row.get("jump_host_id");
    let auth_json: String = row.get("auth_method");
    let port_raw: i64 = row.get("port");
    let post_ingest_policy_raw: String = row.get("post_ingest_policy");
    let sftp_server_path: Option<String> = row.get("sftp_server_path");
    let start_directory: Option<String> = row.get("start_directory");
    let created_at: String = row.get("created_at");
    let updated_at: String = row.get("updated_at");

    Ok(Server {
        id: ServerId(parse_uuid(&id, "servers.id")?),
        name: row.get("name"),
        host: row.get("host"),
        port: u16::try_from(port_raw)
            .map_err(|_| ProfileError::Backend(format!("port {port_raw} passt nicht in u16")))?,
        username: row.get("username"),
        group_id: group_id
            .map(|raw| parse_uuid(&raw, "servers.group_id"))
            .transpose()?
            .map(GroupId),
        tags,
        // Wer hier ankommt, hat die Anmeldeart in `get_server`/
        // `list_server_entries` bereits als lesbar geprüft; der Fehlerzweig bleibt trotzdem ein
        // sichtbarer Fehler statt eines Ersatzwerts.
        auth: auth_method_from_json(&auth_json).map_err(|reason| {
            ProfileError::Backend(format!("AuthMethod nicht lesbar: {reason:?}"))
        })?,
        notes: row.get("notes"),
        jump_host: jump_host_id
            .map(|raw| parse_uuid(&raw, "servers.jump_host_id"))
            .transpose()?
            .map(ServerId),
        post_ingest_policy: post_ingest_policy_from_text(&post_ingest_policy_raw),
        ai_injection_check_enabled: row.get("ai_injection_check_enabled"),
        sftp_server_path,
        start_directory,
        elevation_allowed: row.get("elevation_allowed"),
        file_transfer_only: row.get("file_transfer_only"),
        created_at: parse_timestamp(&created_at, "servers.created_at")?,
        updated_at: parse_timestamp(&updated_at, "servers.updated_at")?,
    })
}

/// Domain `Server` → the shared persisted row. `is_copy` is not part of the
/// domain type; the profile store never writes it (see `server_columns`).
fn server_to_row(server: &Server) -> ProfileResult<ServerRow> {
    Ok(ServerRow {
        id: server.id.0,
        name: server.name.clone(),
        host: server.host.clone(),
        port: server.port,
        username: server.username.clone(),
        group_id: server.group_id.map(|g| g.0),
        auth_method: auth_method_to_json(&server.auth)?,
        notes: server.notes.clone(),
        jump_host_id: server.jump_host.map(|s| s.0),
        created_at: server.created_at.to_rfc3339(),
        updated_at: server.updated_at.to_rfc3339(),
        post_ingest_policy: post_ingest_policy_to_text(server.post_ingest_policy).to_string(),
        ai_injection_check_enabled: server.ai_injection_check_enabled,
        sftp_server_path: server.sftp_server_path.clone(),
        start_directory: server.start_directory.clone(),
        is_copy: false,
        elevation_allowed: server.elevation_allowed,
        file_transfer_only: server.file_transfer_only,
    })
}

fn backend_err(e: sqlx::Error) -> ProfileError {
    ProfileError::Store {
        kind: crate::error_kind::classify(&e),
        message: e.to_string(),
    }
}

#[async_trait]
impl ProfileStore for SqliteProfileStore {
    async fn get_group(&self, id: &GroupId) -> ProfileResult<Group> {
        let row = sqlx::query(
            "SELECT id, name, parent_id, notes, created_at, updated_at FROM groups WHERE id = ?",
        )
        .bind(id.0.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(backend_err)?
        .ok_or(ProfileError::GroupNotFound(*id))?;

        row_to_group(&row)
    }

    async fn get_server(&self, id: &ServerId) -> ProfileResult<Server> {
        let id_str = id.0.to_string();
        // One read transaction for the row and its tags (issue #2104): a
        // concurrent delete or tag edit cannot land between the two
        // statements, so the caller never sees a row with the tags of another
        // state (an empty list after a delete would drop tag-scoped rules).
        let mut tx = self.pool.begin().await.map_err(backend_err)?;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {} FROM servers WHERE id = ?",
            *SELECT_LIST
        )))
        .bind(&id_str)
        .fetch_optional(&mut *tx)
        .await
        .map_err(backend_err)?
        .ok_or(ProfileError::ServerNotFound(*id))?;

        // Issue #100: ein nicht nutzbarer Server scheitert sichtbar — kein
        // Ersatzwert, der Verbinden/Bearbeiten/MCP eine Anmeldeart vorgäbe.
        let auth_json: String = row.get("auth_method");
        if let Err(reason) = auth_method_from_json(&auth_json) {
            return Err(unusable_server_error(&row_to_unusable_server(
                &row, reason,
            )?));
        }

        #[cfg(test)]
        crate::tests_get_server_snapshot::after_row_read(id).await;

        let tags = fetch_tags_in(&mut tx, &id_str).await?;
        tx.commit().await.map_err(backend_err)?;
        row_to_server(&row, tags)
    }

    async fn list_server_entries(&self) -> ProfileResult<ServerListing> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {} FROM servers ORDER BY name",
            *SELECT_LIST
        )))
        .fetch_all(&self.pool)
        .await
        .map_err(backend_err)?;

        let mut listing = ServerListing::default();
        for row in &rows {
            let auth_json: String = row.get("auth_method");
            if let Err(reason) = auth_method_from_json(&auth_json) {
                listing.unusable.push(row_to_unusable_server(row, reason)?);
                continue;
            }
            let id: String = row.get("id");
            let tags = self.fetch_tags(&id).await?;
            listing.servers.push(row_to_server(row, tags)?);
        }
        Ok(listing)
    }

    /// Issue #100: nur die nutzbaren Server — ein nicht nutzbarer lässt die
    /// Liste nicht mehr scheitern, er fehlt darin. Wer ihn sehen muss
    /// (Serverbaum, Löschen, Secret-Umzug), fragt `list_server_entries`.
    async fn list_servers(&self) -> ProfileResult<Vec<Server>> {
        Ok(self.list_server_entries().await?.servers)
    }

    async fn list_groups(&self) -> ProfileResult<Vec<Group>> {
        let rows = sqlx::query(
            "SELECT id, name, parent_id, notes, created_at, updated_at FROM groups ORDER BY name",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(backend_err)?;

        rows.iter().map(row_to_group).collect()
    }

    // `group_chain` bewusst **nicht** überschrieben: die Default-
    // Implementierung des Traits (wiederholte `get_group`-Aufrufe +
    // Zyklenerkennung) ist für die in einer lokalen Desktop-App realistische
    // Gruppentiefe (wenige Ebenen) völlig ausreichend performant. Eine
    // rekursive SQL-CTE wäre eine verfrühte Optimierung ohne aktuellen
    // Bedarf und würde die Zyklenerkennungs-Logik duplizieren, statt sie
    // wiederzuverwenden.

    async fn create_group(&self, group: &Group) -> ProfileResult<()> {
        sqlx::query(
            "INSERT INTO groups (id, name, parent_id, notes, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(group.id.0.to_string())
        .bind(&group.name)
        .bind(group.parent_id.map(|g| g.0.to_string()))
        .bind(&group.notes)
        .bind(group.created_at.to_rfc3339())
        .bind(group.updated_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(backend_err)?;
        self.data_changes.notify(DataKind::Groups);
        Ok(())
    }

    async fn update_group(&self, group: &Group) -> ProfileResult<()> {
        let result = sqlx::query(
            "UPDATE groups SET name = ?, parent_id = ?, notes = ?, updated_at = ? WHERE id = ?",
        )
        .bind(&group.name)
        .bind(group.parent_id.map(|g| g.0.to_string()))
        .bind(&group.notes)
        .bind(group.updated_at.to_rfc3339())
        .bind(group.id.0.to_string())
        .execute(&self.pool)
        .await
        .map_err(backend_err)?;

        if result.rows_affected() == 0 {
            return Err(ProfileError::GroupNotFound(group.id));
        }
        self.data_changes.notify(DataKind::Groups);
        Ok(())
    }

    async fn delete_group(&self, id: &GroupId) -> ProfileResult<()> {
        // `ON DELETE CASCADE` (child groups) and `ON DELETE SET NULL`
        // (`servers.group_id`) are done by SQLite. Note revisions refer to a
        // group by text (`target_id` also holds server ids) and cannot
        // cascade, so they go in the same transaction (issue #2080). The ids
        // of the group and all its descendants are collected before the delete.
        let mut tx = self.pool.begin().await.map_err(backend_err)?;
        let doomed: Vec<uuid::Uuid> = sqlx::query_scalar::<_, String>(
            "WITH RECURSIVE sub(id) AS ( \
                 SELECT id FROM groups WHERE id = ? \
                 UNION SELECT g.id FROM groups g JOIN sub ON g.parent_id = sub.id) \
             SELECT id FROM sub",
        )
        .bind(id.0.to_string())
        .fetch_all(&mut *tx)
        .await
        .map_err(backend_err)?
        .iter()
        .filter_map(|raw| uuid::Uuid::parse_str(raw).ok())
        .collect();
        let result = sqlx::query("DELETE FROM groups WHERE id = ?")
            .bind(id.0.to_string())
            .execute(&mut *tx)
            .await
            .map_err(backend_err)?;

        if result.rows_affected() == 0 {
            return Err(ProfileError::GroupNotFound(*id));
        }
        delete_group_note_revisions(&mut tx, &doomed).await?;
        tx.commit().await.map_err(backend_err)?;
        // Child groups cascade; servers of the group move to the root.
        self.data_changes
            .notify_many(&[DataKind::Groups, DataKind::Servers, DataKind::Notes]);
        Ok(())
    }

    async fn create_server(&self, server: &Server) -> ProfileResult<()> {
        let mut tx = self.pool.begin().await.map_err(backend_err)?;

        let row = server_to_row(server)?;
        bind_server_row(
            sqlx::query(sqlx::AssertSqlSafe(PROFILE_INSERT.as_str())),
            &PROFILE_INSERT_COLUMNS,
            &row,
        )
        .execute(&mut *tx)
        .await
        .map_err(backend_err)?;

        for tag in &server.tags {
            sqlx::query("INSERT INTO server_tags (server_id, tag) VALUES (?, ?)")
                .bind(server.id.0.to_string())
                .bind(tag)
                .execute(&mut *tx)
                .await
                .map_err(backend_err)?;
        }

        tx.commit().await.map_err(backend_err)?;
        self.data_changes
            .notify_many(&[DataKind::Servers, DataKind::Tags]);
        Ok(())
    }

    async fn update_server(&self, server: &Server) -> ProfileResult<()> {
        let mut tx = self.pool.begin().await.map_err(backend_err)?;

        let row = server_to_row(server)?;
        let result = bind_server_row(
            sqlx::query(sqlx::AssertSqlSafe(PROFILE_UPDATE.as_str())),
            &PROFILE_UPDATE_COLUMNS,
            &row,
        )
        .bind(server.id.0.to_string())
        .execute(&mut *tx)
        .await
        .map_err(backend_err)?;

        if result.rows_affected() == 0 {
            // `tx` wird beim Verlassen des Scopes gedroppt statt committet
            // -> automatischer Rollback, keine halbfertige Änderung sichtbar.
            return Err(ProfileError::ServerNotFound(server.id));
        }

        sqlx::query("DELETE FROM server_tags WHERE server_id = ?")
            .bind(server.id.0.to_string())
            .execute(&mut *tx)
            .await
            .map_err(backend_err)?;

        for tag in &server.tags {
            sqlx::query("INSERT INTO server_tags (server_id, tag) VALUES (?, ?)")
                .bind(server.id.0.to_string())
                .bind(tag)
                .execute(&mut *tx)
                .await
                .map_err(backend_err)?;
        }

        tx.commit().await.map_err(backend_err)?;
        self.data_changes
            .notify_many(&[DataKind::Servers, DataKind::Tags]);
        Ok(())
    }

    async fn delete_server(&self, id: &ServerId) -> ProfileResult<()> {
        // Issue #504: the chat sessions of this server go with it (`ON DELETE
        // CASCADE`); collect their ids first, tell the observer afterwards.
        let session_ids: Vec<uuid::Uuid> =
            sqlx::query_scalar::<_, String>("SELECT id FROM chat_sessions WHERE server_id = ?")
                .bind(id.0.to_string())
                .fetch_all(&self.pool)
                .await
                .map_err(backend_err)?
                .iter()
                .filter_map(|raw| uuid::Uuid::parse_str(raw).ok())
                .collect();
        // One transaction: the server row, and the rows that refer to it by
        // text and so cannot cascade (issue #1952). `server_tags` and the chat
        // sessions go via `ON DELETE CASCADE`. Checked tables that refer to a
        // server id: `server_tags`, `prompt_history`, `chat_sessions` (all
        // cascade), `filter_rules` and `note_revisions` (deleted here);
        // `secrets` is cleared by `app_logic::servers::delete_server` before.
        let server_id = id.0.to_string();
        let mut tx = self.pool.begin().await.map_err(backend_err)?;
        let result = sqlx::query("DELETE FROM servers WHERE id = ?")
            .bind(&server_id)
            .execute(&mut *tx)
            .await
            .map_err(backend_err)?;
        if result.rows_affected() == 0 {
            return Err(ProfileError::ServerNotFound(*id));
        }
        // Exactly this server's scope: global and tag rules never match. The
        // match is on the parsed id, as in the filter engine and backup
        // validation, so a row that spells the id differently goes too.
        delete_rows_of_server(&mut tx, "filter_rules", "scope_value", "scope_type", id).await?;
        delete_rows_of_server(&mut tx, "note_revisions", "target_id", "target_type", id).await?;
        tx.commit().await.map_err(backend_err)?;

        self.data_changes.notify_many(&[
            DataKind::Servers,
            DataKind::Tags,
            DataKind::Rules,
            DataKind::Notes,
        ]);
        crate::chat_session_store::notify_removed(&self.chat_removal, &session_ids).await;
        Ok(())
    }

    async fn record_note_revision(&self, revision: &NoteRevision) -> ProfileResult<()> {
        let mut tx = self.pool.begin().await.map_err(backend_err)?;

        let (target_type, target_id): (&str, String) = match revision.target {
            NoteTarget::Server(id) => ("server", id.0.to_string()),
            NoteTarget::Group(id) => ("group", id.0.to_string()),
        };
        let (editor_type, ai_provider, ai_model): (&str, Option<&str>, Option<&str>) =
            match &revision.edited_by {
                NoteEditor::User => ("user", None, None),
                NoteEditor::Ai { provider, model } => {
                    ("ai", Some(provider.as_str()), Some(model.as_str()))
                }
            };

        sqlx::query(
            "INSERT INTO note_revisions \
             (id, target_type, target_id, content, editor_type, ai_provider, ai_model, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(revision.id.to_string())
        .bind(target_type)
        .bind(&target_id)
        .bind(&revision.content)
        .bind(editor_type)
        .bind(ai_provider)
        .bind(ai_model)
        .bind(revision.created_at.to_rfc3339())
        .execute(&mut *tx)
        .await
        .map_err(backend_err)?;

        // Dieselbe Transaktion aktualisiert das `notes`-Feld des Ziels —
        // Insert in `note_revisions` und Update auf `servers`/`groups`
        // gelingen oder scheitern gemeinsam (Spec 0004, Abschnitt 6:
        // "note_revisions werden ... zusätzlich zum aktuellen notes-Feld
        // persistiert, nicht ersetzt").
        let update_result = match revision.target {
            NoteTarget::Server(_) => {
                sqlx::query("UPDATE servers SET notes = ?, updated_at = ? WHERE id = ?")
                    .bind(&revision.content)
                    .bind(revision.created_at.to_rfc3339())
                    .bind(&target_id)
                    .execute(&mut *tx)
                    .await
            }
            NoteTarget::Group(_) => {
                sqlx::query("UPDATE groups SET notes = ?, updated_at = ? WHERE id = ?")
                    .bind(&revision.content)
                    .bind(revision.created_at.to_rfc3339())
                    .bind(&target_id)
                    .execute(&mut *tx)
                    .await
            }
        }
        .map_err(backend_err)?;

        if update_result.rows_affected() == 0 {
            return Err(match revision.target {
                NoteTarget::Server(id) => ProfileError::ServerNotFound(id),
                NoteTarget::Group(id) => ProfileError::GroupNotFound(id),
            });
        }

        tx.commit().await.map_err(backend_err)?;
        let target_kind = match revision.target {
            NoteTarget::Server(_) => DataKind::Servers,
            NoteTarget::Group(_) => DataKind::Groups,
        };
        self.data_changes
            .notify_many(&[DataKind::Notes, target_kind]);
        Ok(())
    }

    async fn list_note_revisions(&self, target: NoteTarget) -> ProfileResult<Vec<NoteRevision>> {
        let (target_type, target_id): (&str, String) = match target {
            NoteTarget::Server(id) => ("server", id.0.to_string()),
            NoteTarget::Group(id) => ("group", id.0.to_string()),
        };

        let rows = sqlx::query(
            "SELECT id, content, editor_type, ai_provider, ai_model, created_at \
             FROM note_revisions WHERE target_type = ? AND target_id = ? ORDER BY created_at",
        )
        .bind(target_type)
        .bind(&target_id)
        .fetch_all(&self.pool)
        .await
        .map_err(backend_err)?;

        rows.iter()
            .map(|row| row_to_note_revision(row, target))
            .collect()
    }
}

fn row_to_note_revision(
    row: &sqlx::sqlite::SqliteRow,
    target: NoteTarget,
) -> ProfileResult<NoteRevision> {
    let id: String = row.get("id");
    let editor_type: String = row.get("editor_type");
    let ai_provider: Option<String> = row.get("ai_provider");
    let ai_model: Option<String> = row.get("ai_model");
    let created_at: String = row.get("created_at");

    let edited_by = match editor_type.as_str() {
        "user" => NoteEditor::User,
        "ai" => NoteEditor::Ai {
            provider: ai_provider.ok_or_else(|| {
                ProfileError::Backend(
                    "note_revisions.ai_provider fehlt bei editor_type = 'ai'".to_string(),
                )
            })?,
            model: ai_model.ok_or_else(|| {
                ProfileError::Backend(
                    "note_revisions.ai_model fehlt bei editor_type = 'ai'".to_string(),
                )
            })?,
        },
        other => {
            return Err(ProfileError::Backend(format!(
                "unbekannter editor_type '{other}' in note_revisions"
            )))
        }
    };

    Ok(NoteRevision {
        id: Uuid::parse_str(&id).map_err(|e| {
            ProfileError::Backend(format!("ungültige UUID in note_revisions.id: {e}"))
        })?,
        target,
        content: row.get("content"),
        edited_by,
        created_at: parse_timestamp(&created_at, "note_revisions.created_at")?,
    })
}

/// A server scope is stored in the canonical hyphenated lowercase form (one
/// spelling for all rules; deleting a server matches on the parsed id instead,
/// `delete_rows_of_server`). Anything else is kept as given.
pub(crate) fn canonical_scope_value(scope_type: &str, scope_value: Option<&str>) -> Option<String> {
    if scope_type == "server" {
        if let Some(id) = scope_value.and_then(|v| uuid::Uuid::parse_str(v).ok()) {
            return Some(id.to_string());
        }
    }
    scope_value.map(str::to_string)
}

/// Deletes the rows of `table` whose `kind_col` is `'server'` and whose
/// `id_col` parses to `server`'s id (any spelling `Uuid::parse_str` accepts).
/// Table and column names are constants of this file, never input.
async fn delete_rows_of_server(
    tx: &mut sqlx::SqliteConnection,
    table: &'static str,
    id_col: &'static str,
    kind_col: &'static str,
    server: &ServerId,
) -> ProfileResult<()> {
    let spellings: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT {id_col} FROM {table} WHERE {kind_col} = 'server' AND {id_col} IS NOT NULL"
    )))
    .fetch_all(&mut *tx)
    .await
    .map_err(backend_err)?;
    for spelling in spellings
        .into_iter()
        .filter(|raw| uuid::Uuid::parse_str(raw).ok() == Some(server.0))
    {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE {kind_col} = 'server' AND {id_col} = ?"
        )))
        .bind(spelling)
        .execute(&mut *tx)
        .await
        .map_err(backend_err)?;
    }
    Ok(())
}

/// Deletes the note revisions of the given groups. The match is on the parsed
/// id (as in backup validation), so a row that spells the id differently goes
/// too.
async fn delete_group_note_revisions(
    tx: &mut sqlx::SqliteConnection,
    groups: &[uuid::Uuid],
) -> ProfileResult<()> {
    let spellings: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT target_id FROM note_revisions WHERE target_type = 'group'",
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(backend_err)?;
    for spelling in spellings.into_iter().filter(|raw| {
        uuid::Uuid::parse_str(raw)
            .ok()
            .is_some_and(|u| groups.contains(&u))
    }) {
        sqlx::query("DELETE FROM note_revisions WHERE target_type = 'group' AND target_id = ?")
            .bind(spelling)
            .execute(&mut *tx)
            .await
            .map_err(backend_err)?;
    }
    Ok(())
}

#[cfg(test)]
mod write_probe_tests {
    use super::probe_directory_writable;

    /// Deckt den in Spec 0059 Fall 4 benannten Fall ab (Datenverzeichnis
    /// existiert bereits, ist aber nicht mehr beschreibbar). Ohne die aktive
    /// Probe würde dieser Fall nicht erkannt
    /// (`create_dir_all` gibt für ein bereits existierendes Verzeichnis
    /// `Ok` zurück, unabhängig von dessen Schreibrechten), s. Kommentar am
    /// Probe-Aufruf in `connect_prepared`.
    ///
    /// **Bekannte Einschränkung dieser Testumgebung**: ein echter
    /// `chmod`-basierter End-zu-Ende-Test (Verzeichnis schreibgeschützt
    /// machen, `SqliteProfileStore::connect_encrypted` aufrufen,
    /// `ConnectFailureKind::PermissionDenied`
    /// erwarten) ließ sich in der Sandbox dieser Entwicklungsumgebung NICHT
    /// zuverlässig reproduzieren (macOS-`/var/folders`-Temp-Verzeichnisse
    /// tragen hier ACL-Einträge, die striktere POSIX-Modus-Bits für den
    /// Eigentümer überschreiben — ein `chmod 500` auf ein selbst besessenes
    /// Testverzeichnis blieb wirkungslos, mit oder ohne Sandbox). Dieser
    /// Test prüft deshalb ersatzweise den zweiten, zuverlässig
    /// reproduzierbaren Fehlerfall (nicht existierendes Verzeichnis) — das
    /// beweist, dass der Probe-Mechanismus selbst echte E/A-Fehler
    /// tatsächlich durchreicht (kein No-op), nicht spezifisch den
    /// `PermissionDenied`-Fall. **Der `PermissionDenied`-Fall selbst muss
    /// manuell auf einem echten Gerät verifiziert werden** (Teil
    /// des ohnehin geforderten manuellen Testablaufs für Fall 4).
    #[test]
    fn test_probe_fails_with_a_real_io_error_for_a_nonexistent_directory() {
        let result = probe_directory_writable(std::path::Path::new(
            "/this/path/does/not/exist/on/any/machine",
        ));
        assert!(result.is_err());
    }

    #[test]
    fn test_probe_succeeds_for_a_writable_directory_and_leaves_no_file_behind() {
        let dir = tempfile::tempdir().unwrap();
        probe_directory_writable(dir.path()).unwrap();
        let leftover: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert!(
            leftover.is_empty(),
            "probe must not leave its temp file behind: {leftover:?}"
        );
    }
}
