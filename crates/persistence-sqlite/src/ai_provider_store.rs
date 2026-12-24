//! SQLite-gestützte Verwaltung von `ai_provider_configs` (Spec 0007,
//! Abschnitt 8).
//!
//! **Eigener Store statt Erweiterung von [`crate::SqliteProfileStore`]**:
//! `SqliteProfileStore` implementiert den `ProfileStore`-Trait aus
//! `core::profiles` (Spec 0003/0004) — dessen Interface ist durch die
//! Trait-Definition in `core` festgelegt und hat mit AI-Provider-
//! Konfigurationen nichts zu tun. Spec 0007 definiert für
//! `ai_provider_configs` **keinen** eigenen `core`-Trait (anders als bei
//! `ProfileStore`/`SshTransport`/`AiProvider`), sondern beschreibt nur
//! konkretes CRUD-Verhalten (Abschnitt 8.2) — es gibt also weder einen
//! Trait, den `SqliteProfileStore` zusätzlich implementieren müsste, noch
//! einen Grund, zwei fachlich unabhängige Verantwortlichkeiten
//! (Server/Gruppen-Profile vs. AI-Provider-Konfiguration) in einem Typ zu
//! bündeln. `SqliteAiProviderStore` ist deshalb ein eigener, kleiner Typ,
//! der sich lediglich denselben `SqlitePool` teilt (s.
//! `SqliteAiProviderStore::new` und `crate::store::SqliteProfileStore::pool`
//! weiter unten) statt eine zweite, unabhängige Verbindung/Migration
//! aufzumachen.

use chrono::{DateTime, Utc};
use secrecy::{ExposeSecret, SecretString};
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use ssh_manager_core::data_change::{DataChangeNotifier, DataKind};

use crate::backup_store::secret_owner;
use ssh_manager_core::ai::{ProviderId, ProviderType};
use ssh_manager_core::profiles::CredentialRef;

/// Vollständige gespeicherte Konfiguration inkl. `credential_ref` — die
/// reine Persistenzsicht. `crates/app-shell` bildet daraus die
/// nach-außen sichtbare `AiProviderConfigDto` (ohne `credential_ref`, s.
/// Spec 0007 Abschnitt 8.2: "bewusst KEIN api_key-Feld — der Key geht nie
/// zurück ans Frontend"; `credential_ref` selbst ist zwar kein Secret, aber
/// ebenfalls reines Backend-Implementierungsdetail).
#[derive(Debug, Clone, PartialEq)]
pub struct AiProviderConfig {
    pub id: ProviderId,
    pub provider_type: ProviderType,
    pub display_name: String,
    pub base_url: Option<String>,
    pub model: String,
    pub supports_native_tool_calling: bool,
    /// `None` only for an `extension` config whose kind needs no credential
    /// (issue #1637).
    pub credential_ref: Option<CredentialRef>,
    pub is_active: bool,
    /// Spec 0025, Abschnitt 3 — als JSON-Array in der `extra_headers`-Spalte
    /// gespeichert (s. Migration `0005_...sql`), hier bereits geparst.
    pub extra_headers: Vec<(String, String)>,
    /// Spec 0025, Abschnitt 4.
    pub attestation_url: Option<String>,
    /// Spec 0065, Teil 4: optionaler `max_tokens`-Override für den
    /// Haupt-Chat dieses Providers — `None` ("Automatisch") heißt: der
    /// modellabhängige Provider-Default aus Spec 0065 Teil 1 gilt
    /// unverändert (s. `SessionContext::max_tokens_hint`-Doc-Kommentar,
    /// core — dort greift dieser Override nur, wenn KEIN Nebenaufruf-Hint
    /// gesetzt ist, s. `ai_provider_factory::build_ai_provider`).
    pub max_tokens_override: Option<u32>,
    /// Issue #162: serverseitige Web-Recherche (Default an, s. Migration
    /// `0019_...sql`) — wirkt nur bei Providern mit serverseitigen
    /// Web-Werkzeugen.
    pub web_research_enabled: bool,
    /// Issue #1637: id of the embedding application's provider kind; set
    /// exactly when `provider_type` is `extension`.
    pub extension_kind: Option<String>,
    /// Issue #1637: the kind's validated settings (JSON). Not secret
    /// storage. Set exactly when `provider_type` is `extension`.
    pub extension_settings: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Felder, die `update_ai_provider` (Spec 0007 Abschnitt 8.2) ändern darf.
/// Bewusst **kein** `is_active`/`credential_ref`/`created_at` — `is_active`
/// wird ausschließlich über [`SqliteAiProviderStore::set_active`] geändert
/// (eigener Befehl `set_active_ai_provider`, s. Spec Abschnitt 4),
/// `credential_ref` ändert sich nie nach dem Anlegen (derselbe Verweis wird
/// nur im `CredentialStore` überschrieben, s. Spec Abschnitt 8.2 zum
/// leeren `api_key`-Feld). Ein eigener Typ statt der vollen
/// `AiProviderConfig` verhindert, dass ein Aufrufer versehentlich erwartet,
/// über dieses Update auch `is_active` setzen zu können.
#[derive(Debug, Clone, PartialEq)]
pub struct AiProviderConfigUpdate {
    pub id: ProviderId,
    pub provider_type: ProviderType,
    pub display_name: String,
    pub base_url: Option<String>,
    pub model: String,
    pub supports_native_tool_calling: bool,
    pub extra_headers: Vec<(String, String)>,
    pub attestation_url: Option<String>,
    /// Spec 0065, Teil 4 — s. `AiProviderConfig::max_tokens_override`-Doc-
    /// Kommentar.
    pub max_tokens_override: Option<u32>,
    /// Issue #162 — s. `AiProviderConfig::web_research_enabled`.
    pub web_research_enabled: bool,
    /// Issue #1637 — see `AiProviderConfig::extension_kind`.
    pub extension_kind: Option<String>,
    /// Issue #1637 — see `AiProviderConfig::extension_settings`.
    pub extension_settings: Option<serde_json::Value>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiProviderStoreError {
    NotFound(ProviderId),
    /// Spec 0007, Abschnitt 8.2: Löschen eines aktiven Providers ist
    /// verboten, nicht automatisch aufgelöst (verbindliche Entscheidung).
    ActiveProviderDeletionForbidden(ProviderId),
    Backend(String),
    /// SQLite failure with its kind (issue #885).
    Database(crate::error_kind::DbFailure),
}

impl std::fmt::Display for AiProviderStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AiProviderStoreError::Database(d) => write!(f, "Datenbankfehler: {}", d.message),
            AiProviderStoreError::NotFound(id) => {
                write!(f, "AI-Provider-Konfiguration '{}' nicht gefunden", id.0)
            }
            AiProviderStoreError::ActiveProviderDeletionForbidden(id) => write!(
                f,
                "AI-Provider-Konfiguration '{}' ist aktiv und kann nicht gelöscht werden — \
                 zuerst einen anderen Provider aktiv setzen",
                id.0
            ),
            AiProviderStoreError::Backend(msg) => write!(f, "Datenbankfehler: {msg}"),
        }
    }
}

impl std::error::Error for AiProviderStoreError {}

fn backend_err(e: sqlx::Error) -> AiProviderStoreError {
    AiProviderStoreError::Database(e.into())
}

fn parse_uuid(raw: &str) -> Result<uuid::Uuid, AiProviderStoreError> {
    uuid::Uuid::parse_str(raw)
        .map_err(|e| AiProviderStoreError::Backend(format!("ungültige UUID '{raw}': {e}")))
}

fn parse_timestamp(raw: &str) -> Result<DateTime<Utc>, AiProviderStoreError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| AiProviderStoreError::Backend(format!("ungültiger Zeitstempel '{raw}': {e}")))
}

/// (De-)Serialisierung von `extra_headers` als JSON-Array-Spalte — s.
/// Doc-Kommentar der Migration `0005_...sql` zur Begründung, warum kein
/// eigener Tabellen-Join.
fn encode_extra_headers(headers: &[(String, String)]) -> String {
    serde_json::to_string(headers).expect("Vec<(String, String)> ist immer serialisierbar")
}

fn parse_extra_headers(raw: &str) -> Result<Vec<(String, String)>, AiProviderStoreError> {
    serde_json::from_str(raw)
        .map_err(|e| AiProviderStoreError::Backend(format!("ungültige extra_headers '{raw}': {e}")))
}

fn parse_extension_settings(
    raw: Option<String>,
) -> Result<Option<serde_json::Value>, AiProviderStoreError> {
    raw.map(|raw| {
        serde_json::from_str(&raw).map_err(|e| {
            AiProviderStoreError::Backend(format!("ungültige extension_settings: {e}"))
        })
    })
    .transpose()
}

fn encode_extension_settings(settings: &Option<serde_json::Value>) -> Option<String> {
    settings.as_ref().map(|v| v.to_string())
}

fn row_to_config(row: &sqlx::sqlite::SqliteRow) -> Result<AiProviderConfig, AiProviderStoreError> {
    let id: String = row.get("id");
    let provider_type_raw: String = row.get("provider_type");
    let created_at: String = row.get("created_at");
    let updated_at: String = row.get("updated_at");

    let provider_type = ProviderType::from_db_str(&provider_type_raw).ok_or_else(|| {
        AiProviderStoreError::Backend(format!(
            "unbekannter provider_type '{provider_type_raw}' in der Datenbank"
        ))
    })?;

    let extra_headers_raw: String = row.get("extra_headers");
    // Spec 0065, Teil 4: SQLite liefert `NULL` als `None` bereits über
    // `Option<i64>` — kein manuelles Null-Handling nötig, anders als die
    // JSON-kodierten `extra_headers` oben.
    let max_tokens_override: Option<i64> = row.get("max_tokens_override");

    Ok(AiProviderConfig {
        id: ProviderId(parse_uuid(&id)?),
        provider_type,
        display_name: row.get("display_name"),
        base_url: row.get("base_url"),
        model: row.get("model"),
        supports_native_tool_calling: row.get("supports_native_tool_calling"),
        credential_ref: row
            .get::<Option<String>, _>("credential_ref")
            .map(CredentialRef::new),
        is_active: row.get("is_active"),
        extra_headers: parse_extra_headers(&extra_headers_raw)?,
        attestation_url: row.get("attestation_url"),
        // Clamp instead of `as u32`, which would silently wrap a negative or
        // oversized value (reachable only by editing the database by hand):
        // the validation lives in the command layer, not here.
        max_tokens_override: max_tokens_override.map(|v| v.clamp(0, i64::from(u32::MAX)) as u32),
        web_research_enabled: row.get("web_research_enabled"),
        extension_kind: row.get("extension_kind"),
        extension_settings: parse_extension_settings(row.get("extension_settings"))?,
        created_at: parse_timestamp(&created_at)?,
        updated_at: parse_timestamp(&updated_at)?,
    })
}

/// Siehe Modul-Kommentar; teilt sich den Pool mit [`crate::SqliteProfileStore`].
pub struct SqliteAiProviderStore {
    pool: SqlitePool,
    data_changes: DataChangeNotifier,
}

impl SqliteAiProviderStore {
    /// Teilt sich `pool` mit einem bereits verbundenen [`crate::SqliteProfileStore`]
    /// (dessen `connect_encrypted()` die Migrationen — inkl. `0002_ai_provider_configs.sql`
    /// — bereits ausgeführt hat). Führt selbst **keine** Migration/Verbindung
    /// auf, um nicht versehentlich eine zweite, gegen `:memory:` isolierte
    /// Datenbank aufzumachen (s. Doc-Kommentar von
    /// `crate::store::SqliteProfileStore::connect_with_probe`).
    pub fn new(pool: SqlitePool, data_changes: DataChangeNotifier) -> Self {
        Self { pool, data_changes }
    }

    /// Alle Konfigurationen, ältestes `created_at` zuerst.
    pub async fn list(&self) -> Result<Vec<AiProviderConfig>, AiProviderStoreError> {
        let rows = sqlx::query(
            "SELECT id, provider_type, display_name, base_url, model, \
             supports_native_tool_calling, credential_ref, is_active, extra_headers, \
             attestation_url, max_tokens_override, web_research_enabled, extension_kind, \
             extension_settings, created_at, updated_at FROM ai_provider_configs ORDER BY created_at",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(backend_err)?;

        rows.iter().map(row_to_config).collect()
    }

    /// Einzelabfrage (`NotFound`, wenn `id` fehlt) — genutzt von
    /// `app_logic::ai_provider_management::update`, um die bestehende
    /// Konfiguration zu prüfen, ohne die komplette Liste zu laden. Das
    /// Aktiv-Löschverbot (Spec 0007 Abschnitt 8.2) prüft
    /// [`Self::delete`] selbst, atomar.
    pub async fn get(&self, id: &ProviderId) -> Result<AiProviderConfig, AiProviderStoreError> {
        let row = sqlx::query(
            "SELECT id, provider_type, display_name, base_url, model, \
             supports_native_tool_calling, credential_ref, is_active, extra_headers, \
             attestation_url, max_tokens_override, web_research_enabled, extension_kind, \
             extension_settings, created_at, updated_at FROM ai_provider_configs WHERE id = ?",
        )
        .bind(id.0.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(backend_err)?
        .ok_or(AiProviderStoreError::NotFound(*id))?;

        row_to_config(&row)
    }

    /// Legt `config` an. `is_active` wird bewusst **nicht** aus `config`
    /// übernommen, sondern hart auf `FALSE` gesetzt: `AiProviderConfigInput`
    /// (Spec 0007 Abschnitt 8.2) kennt gar kein `is_active`-Feld — ein neu
    /// angelegter Provider wird nie in derselben Operation aktiv geschaltet,
    /// das passiert ausschließlich über den separaten
    /// `set_active_ai_provider`-Befehl ([`Self::set_active`]). Damit kann
    /// `create` den Unique-Index (höchstens ein aktiver Provider) nie
    /// verletzen und braucht keine eigene Transaktion.
    pub async fn create(&self, config: &AiProviderConfig) -> Result<(), AiProviderStoreError> {
        sqlx::query(
            "INSERT INTO ai_provider_configs \
             (id, provider_type, display_name, base_url, model, supports_native_tool_calling, \
              credential_ref, is_active, extra_headers, attestation_url, max_tokens_override, \
              web_research_enabled, extension_kind, extension_settings, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, FALSE, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(config.id.0.to_string())
        .bind(config.provider_type.as_db_str())
        .bind(&config.display_name)
        .bind(&config.base_url)
        .bind(&config.model)
        .bind(config.supports_native_tool_calling)
        .bind(config.credential_ref.as_ref().map(|r| r.as_str()))
        .bind(encode_extra_headers(&config.extra_headers))
        .bind(&config.attestation_url)
        .bind(config.max_tokens_override.map(|v| v as i64))
        .bind(config.web_research_enabled)
        .bind(&config.extension_kind)
        .bind(encode_extension_settings(&config.extension_settings))
        .bind(config.created_at.to_rfc3339())
        .bind(config.updated_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(backend_err)?;
        self.data_changes.notify(DataKind::AiProviders);
        Ok(())
    }

    /// Aktualisiert die in [`AiProviderConfigUpdate`] genannten Felder.
    /// Rührt weder `credential_ref` noch `is_active` an (s. Doc-Kommentar
    /// dort). `NotFound`, wenn `update.id` fehlt.
    ///
    /// With `new_key` the key is written in the same transaction, only to the
    /// provider's own reference `ai-provider:<id>` and only when the updated
    /// row stores exactly that (issue #2264, ADR 0178): if either statement
    /// fails, or the row has no reference or a foreign one, neither is
    /// changed. Without it the stored key stays as it
    /// is. Observers are told after the commit only.
    pub async fn update_fields(
        &self,
        update: &AiProviderConfigUpdate,
        new_key: Option<&SecretString>,
    ) -> Result<(), AiProviderStoreError> {
        let mut tx = self.pool.begin().await.map_err(backend_err)?;
        // `RETURNING` hands out the reference as stored in this very row, which the key write checks.
        let row: Option<Option<String>> = sqlx::query_scalar(
            "UPDATE ai_provider_configs SET provider_type = ?, display_name = ?, base_url = ?, \
             model = ?, supports_native_tool_calling = ?, extra_headers = ?, \
             attestation_url = ?, max_tokens_override = ?, web_research_enabled = ?, \
             extension_kind = ?, extension_settings = ?, updated_at = ? WHERE id = ? RETURNING credential_ref",
        )
        .bind(update.provider_type.as_db_str())
        .bind(&update.display_name)
        .bind(&update.base_url)
        .bind(&update.model)
        .bind(update.supports_native_tool_calling)
        .bind(encode_extra_headers(&update.extra_headers))
        .bind(&update.attestation_url)
        .bind(update.max_tokens_override.map(|v| v as i64))
        .bind(update.web_research_enabled)
        .bind(&update.extension_kind)
        .bind(encode_extension_settings(&update.extension_settings))
        .bind(update.updated_at.to_rfc3339())
        .bind(update.id.0.to_string())
        .fetch_optional(&mut *tx)
        .await
        .map_err(backend_err)?;
        let Some(stored_ref) = row else {
            return Err(AiProviderStoreError::NotFound(update.id));
        };
        if let Some(value) = new_key {
            // A provider without a stored reference has nowhere to keep a
            // key; dropping the transaction rolls the field change back too.
            let Some(stored_ref) = stored_ref else {
                return Err(AiProviderStoreError::Backend(
                    "the provider has no credential reference".into(),
                ));
            };
            // The key may only go to the provider's own reference; a row
            // that points elsewhere must not overwrite another owner's
            // secret. Dropping the transaction rolls the field change back.
            if stored_ref != format!("ai-provider:{}", update.id.0) {
                return Err(AiProviderStoreError::Backend(
                    "the provider's credential reference is not its own".into(),
                ));
            }
            // `expose_secret` only here: the value goes straight into a bound
            // parameter, never into a message.
            sqlx::query(
                "INSERT INTO secrets (ref, value, updated_at) VALUES (?, ?, ?) \
                 ON CONFLICT(ref) DO UPDATE SET value = excluded.value, \
                 updated_at = excluded.updated_at",
            )
            .bind(stored_ref)
            .bind(value.expose_secret())
            .bind(update.updated_at.to_rfc3339())
            .execute(&mut *tx)
            .await
            .map_err(backend_err)?;
        }
        tx.commit().await.map_err(backend_err)?;
        self.data_changes.notify(DataKind::AiProviders);
        if new_key.is_some() {
            self.data_changes.notify(DataKind::Secrets);
        }
        Ok(())
    }

    /// Setzt `id` aktiv und alle anderen automatisch inaktiv — in einer
    /// Transaktion (kein manuelles Vorher-Deaktivieren durch den Aufrufer
    /// nötig). `NotFound`, wenn `id` fehlt; dann bleibt alles unverändert. Erfüllt damit den
    /// `idx_ai_provider_single_active`-Unique-Index, ohne dass ein
    /// Zwischenzustand mit zwei aktiven Providern sichtbar werden könnte.
    pub async fn set_active(
        &self,
        id: &ProviderId,
        updated_at: DateTime<Utc>,
    ) -> Result<(), AiProviderStoreError> {
        let mut tx = self.pool.begin().await.map_err(backend_err)?;
        let id_str = id.0.to_string();
        let updated_at_str = updated_at.to_rfc3339();

        sqlx::query(
            "UPDATE ai_provider_configs SET is_active = FALSE, updated_at = ? \
             WHERE id != ? AND is_active = TRUE",
        )
        .bind(&updated_at_str)
        .bind(&id_str)
        .execute(&mut *tx)
        .await
        .map_err(backend_err)?;

        let result = sqlx::query(
            "UPDATE ai_provider_configs SET is_active = TRUE, updated_at = ? WHERE id = ?",
        )
        .bind(&updated_at_str)
        .bind(&id_str)
        .execute(&mut *tx)
        .await
        .map_err(backend_err)?;

        if result.rows_affected() == 0 {
            // Rollback durch Drop von `tx` statt commit — kein anderer
            // Provider bleibt versehentlich deaktiviert, wenn `id` gar
            // nicht existiert.
            return Err(AiProviderStoreError::NotFound(*id));
        }

        tx.commit().await.map_err(backend_err)?;
        self.data_changes.notify(DataKind::AiProviders);
        Ok(())
    }

    /// Löscht `id` samt seinen API-Schlüsseln in **einer**
    /// Transaktion (ADR 0178) — schlägt mit
    /// [`AiProviderStoreError::ActiveProviderDeletionForbidden`] fehl, wenn
    /// der Provider gerade aktiv ist (Spec 0007, Abschnitt 8.2: als
    /// verbindliche Entscheidung "verbieten" statt automatisch
    /// aufzulösen), und mit [`AiProviderStoreError::NotFound`], wenn er nicht
    /// existiert. Die Entscheidung "inaktiv" und das Löschen der Zeile sind
    /// eine einzige Anweisung (`DELETE … WHERE is_active = FALSE`); ein
    /// gleichzeitiges [`Self::set_active`] kann sich also nicht dazwischen
    /// schieben. Nur wenn nichts gelöscht wurde, unterscheidet ein
    /// anschließendes `SELECT` zwischen unbekannt und aktiv.
    ///
    /// Die Secrets-Zeilen (`ai-provider:<uuid>` und `ai-provider:<uuid>:…`; die UUID wird
    /// geparst, jede akzeptierte Schreibweise zählt, s. `secret_owner`; das
    /// ist mindestens, was die Backup-Validierung dem Anbieter zuordnet) liegen in derselben Datenbank (s.
    /// `crate::credential_store`) und werden in derselben Transaktion
    /// entfernt: Schlägt eines von beidem fehl, bleibt beides stehen. Ein
    /// fehlender Schlüssel ist kein Fehler (idempotent wie
    /// `CredentialStore::delete`). Ein `CredentialStore` außerhalb der
    /// Datenbank erreicht dieser Aufruf nicht; Provider-Schlüssel liegen in
    /// der Datenbank (ADR 0178).
    pub async fn delete(&self, id: &ProviderId) -> Result<(), AiProviderStoreError> {
        let id_str = id.0.to_string();
        let mut tx = self.pool.begin().await.map_err(backend_err)?;
        // Existence is read inside the transaction (issue #2264), so the
        // answer below matches the delete.
        let stored_ref: Option<Option<String>> =
            sqlx::query_scalar("SELECT credential_ref FROM ai_provider_configs WHERE id = ?")
                .bind(&id_str)
                .fetch_optional(&mut *tx)
                .await
                .map_err(backend_err)?;
        let deleted =
            sqlx::query("DELETE FROM ai_provider_configs WHERE id = ? AND is_active = FALSE")
                .bind(&id_str)
                .execute(&mut *tx)
                .await
                .map_err(backend_err)?
                .rows_affected();
        if deleted > 0 {
            // `secret_owner`: a reference `ai-provider:<uuid>[:…]` belongs to
            // this provider whatever spelling of the UUID it uses. This is a
            // superset of what backup validation keeps (Spec 0109 C5, exactly
            // `ai-provider:<id>`), so nothing validation treats as owned stays. The references are read
            // and removed inside this transaction.
            let refs: Vec<String> =
                sqlx::query_scalar("SELECT ref FROM secrets WHERE ref LIKE 'ai-provider:%'")
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(backend_err)?;
            let mut secret_removed = false;
            for reference in refs {
                if secret_owner(&reference) == Some(("ai-provider", id.0)) {
                    sqlx::query("DELETE FROM secrets WHERE ref = ?")
                        .bind(&reference)
                        .execute(&mut *tx)
                        .await
                        .map_err(backend_err)?;
                    secret_removed = true;
                }
            }
            tx.commit().await.map_err(backend_err)?;
            self.data_changes.notify(DataKind::AiProviders);
            if secret_removed {
                self.data_changes.notify(DataKind::Secrets);
            }
            return Ok(());
        }
        match stored_ref {
            None => Err(AiProviderStoreError::NotFound(*id)),
            Some(_) => Err(AiProviderStoreError::ActiveProviderDeletionForbidden(*id)),
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlx::sqlite::SqliteConnectOptions;

    use super::*;
    use crate::SqliteProfileStore;

    async fn in_memory_ai_provider_store() -> SqliteAiProviderStore {
        let options = SqliteConnectOptions::new().filename(":memory:");
        SqliteProfileStore::connect_with(options)
            .await
            .expect("In-Memory-Store mit angewendeten Migrationen sollte immer aufbaubar sein")
            .ai_provider_store()
    }

    fn make_config(display_name: &str) -> AiProviderConfig {
        let now = Utc::now();
        AiProviderConfig {
            id: ProviderId::new(),
            provider_type: ProviderType::Anthropic,
            display_name: display_name.to_string(),
            base_url: None,
            model: "claude-sonnet-5".to_string(),
            supports_native_tool_calling: true,
            credential_ref: Some(CredentialRef::new(format!("ai-provider:{display_name}"))),
            is_active: false,
            extra_headers: Vec::new(),
            attestation_url: None,
            max_tokens_override: None,
            web_research_enabled: true,
            extension_kind: None,
            extension_settings: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn test_create_and_list_roundtrip_starts_inactive_regardless_of_input() {
        let store = in_memory_ai_provider_store().await;
        let mut config = make_config("Anthropic Prod");
        config.is_active = true; // wird von `create` ignoriert, s. Doc-Kommentar

        store.create(&config).await.unwrap();

        let listed = store.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, config.id);
        assert_eq!(listed[0].display_name, "Anthropic Prod");
        assert!(!listed[0].is_active);
    }

    #[tokio::test]
    async fn test_update_fields_changes_metadata_but_not_credential_ref() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Vorher");
        store.create(&config).await.unwrap();

        let update = AiProviderConfigUpdate {
            id: config.id,
            provider_type: ProviderType::OpenAi,
            display_name: "Nachher".to_string(),
            base_url: Some("https://api.openai.com/v1".to_string()),
            model: "gpt-test".to_string(),
            supports_native_tool_calling: false,
            extra_headers: vec![("X-Title".to_string(), "Smart SSH".to_string())],
            attestation_url: Some("https://attest.example/report".to_string()),
            max_tokens_override: Some(16_384),
            web_research_enabled: true,
            extension_kind: None,
            extension_settings: None,
            updated_at: Utc::now(),
        };
        store.update_fields(&update, None).await.unwrap();

        let listed = store.list().await.unwrap();
        assert_eq!(listed[0].display_name, "Nachher");
        assert_eq!(listed[0].provider_type, ProviderType::OpenAi);
        assert_eq!(
            listed[0].base_url.as_deref(),
            Some("https://api.openai.com/v1")
        );
        assert!(!listed[0].supports_native_tool_calling);
        assert_eq!(
            listed[0].extra_headers,
            vec![("X-Title".to_string(), "Smart SSH".to_string())]
        );
        assert_eq!(
            listed[0].attestation_url.as_deref(),
            Some("https://attest.example/report")
        );
        assert_eq!(
            listed[0].credential_ref, config.credential_ref,
            "update_fields darf credential_ref nicht ändern"
        );
        // Spec 0065, Teil 4: der Override-Wert selbst überlebt den
        // Roundtrip — NULL-fähige Spalte, kein manuelles (De-)Kodieren wie
        // bei `extra_headers`.
        assert_eq!(listed[0].max_tokens_override, Some(16_384));
    }

    /// Spec 0065, Teil 4, Gegenprobe: `None` ("Automatisch") bleibt `None`
    /// nach einem Roundtrip — NICHT `Some(0)` oder ein anderer Platzhalter,
    /// der versehentlich das echte Modell-Maximum überschreiben würde.
    #[tokio::test]
    async fn test_max_tokens_override_none_roundtrips_as_automatic() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Automatisch");
        assert_eq!(config.max_tokens_override, None);
        store.create(&config).await.unwrap();

        let listed = store.list().await.unwrap();
        assert_eq!(listed[0].max_tokens_override, None);

        let mut update = AiProviderConfigUpdate {
            id: config.id,
            provider_type: config.provider_type,
            display_name: config.display_name.clone(),
            base_url: config.base_url.clone(),
            model: config.model.clone(),
            supports_native_tool_calling: config.supports_native_tool_calling,
            extra_headers: config.extra_headers.clone(),
            attestation_url: config.attestation_url.clone(),
            max_tokens_override: Some(32_000),
            web_research_enabled: true,
            extension_kind: None,
            extension_settings: None,
            updated_at: Utc::now(),
        };
        store.update_fields(&update, None).await.unwrap();
        assert_eq!(
            store.get(&config.id).await.unwrap().max_tokens_override,
            Some(32_000)
        );

        // Zurück auf "Automatisch" setzen muss ebenfalls funktionieren
        // (nicht an `Some` "hängen bleiben").
        update.max_tokens_override = None;
        update.updated_at = Utc::now();
        store.update_fields(&update, None).await.unwrap();
        assert_eq!(
            store.get(&config.id).await.unwrap().max_tokens_override,
            None
        );
    }

    /// Issue #162: die Web-Recherche-Einstellung ist für eine neue
    /// Konfiguration an und überlebt Aus- und Wiedereinschalten.
    #[tokio::test]
    async fn test_web_research_enabled_roundtrips() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Web");
        store.create(&config).await.unwrap();
        assert!(store.get(&config.id).await.unwrap().web_research_enabled);

        let mut update = AiProviderConfigUpdate {
            id: config.id,
            provider_type: config.provider_type,
            display_name: config.display_name.clone(),
            base_url: config.base_url.clone(),
            model: config.model.clone(),
            supports_native_tool_calling: config.supports_native_tool_calling,
            extra_headers: config.extra_headers.clone(),
            attestation_url: config.attestation_url.clone(),
            max_tokens_override: None,
            web_research_enabled: false,
            extension_kind: None,
            extension_settings: None,
            updated_at: Utc::now(),
        };
        store.update_fields(&update, None).await.unwrap();
        assert!(!store.get(&config.id).await.unwrap().web_research_enabled);
        assert!(!store.list().await.unwrap()[0].web_research_enabled);

        update.web_research_enabled = true;
        store.update_fields(&update, None).await.unwrap();
        assert!(store.get(&config.id).await.unwrap().web_research_enabled);
    }

    /// Issue #162: eine Zeile, die vor Migration 0019 angelegt wurde (ohne
    /// die Spalte im `INSERT`), bekommt den Default „an".
    #[tokio::test]
    async fn test_web_research_defaults_to_enabled_for_rows_without_the_column() {
        let store = in_memory_ai_provider_store().await;
        let id = ProviderId::new();
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO ai_provider_configs \
             (id, provider_type, display_name, base_url, model, supports_native_tool_calling, \
              credential_ref, is_active, extra_headers, attestation_url, created_at, updated_at) \
             VALUES (?, 'anthropic', 'Alt', NULL, 'claude-sonnet-5', TRUE, 'ai-provider:alt', \
                     FALSE, '[]', NULL, ?, ?)",
        )
        .bind(id.0.to_string())
        .bind(&now)
        .bind(&now)
        .execute(&store.pool)
        .await
        .unwrap();
        assert!(store.get(&id).await.unwrap().web_research_enabled);
    }

    #[tokio::test]
    async fn test_update_fields_on_unknown_id_yields_not_found() {
        let store = in_memory_ai_provider_store().await;
        let update = AiProviderConfigUpdate {
            id: ProviderId::new(),
            provider_type: ProviderType::Ollama,
            display_name: "x".to_string(),
            base_url: None,
            model: "x".to_string(),
            supports_native_tool_calling: true,
            extra_headers: Vec::new(),
            attestation_url: None,
            max_tokens_override: None,
            web_research_enabled: true,
            extension_kind: None,
            extension_settings: None,
            updated_at: Utc::now(),
        };

        let result = store.update_fields(&update, None).await;

        assert!(matches!(result, Err(AiProviderStoreError::NotFound(_))));
    }

    #[tokio::test]
    async fn test_set_active_deactivates_previously_active_provider() {
        let store = in_memory_ai_provider_store().await;
        let first = make_config("Erster");
        let second = make_config("Zweiter");
        store.create(&first).await.unwrap();
        store.create(&second).await.unwrap();

        store.set_active(&first.id, Utc::now()).await.unwrap();
        store.set_active(&second.id, Utc::now()).await.unwrap();

        let listed = store.list().await.unwrap();
        let active: Vec<_> = listed.iter().filter(|c| c.is_active).collect();
        assert_eq!(
            active.len(),
            1,
            "der Unique-Index erlaubt ohnehin nur einen aktiven Provider"
        );
        assert_eq!(active[0].id, second.id);
    }

    #[tokio::test]
    async fn test_set_active_on_unknown_id_does_not_touch_existing_active_provider() {
        let store = in_memory_ai_provider_store().await;
        let active = make_config("Aktiv");
        store.create(&active).await.unwrap();
        store.set_active(&active.id, Utc::now()).await.unwrap();

        let result = store.set_active(&ProviderId::new(), Utc::now()).await;

        assert!(matches!(result, Err(AiProviderStoreError::NotFound(_))));
        let listed = store.list().await.unwrap();
        assert!(
            listed[0].is_active,
            "fehlgeschlagenes set_active muss den bisherigen aktiven Provider unangetastet lassen (Rollback)"
        );
    }

    #[tokio::test]
    async fn test_delete_inactive_provider_succeeds() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Löschbar");
        store.create(&config).await.unwrap();

        store.delete(&config.id).await.unwrap();

        assert!(store.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_delete_active_provider_is_forbidden() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Aktiv");
        store.create(&config).await.unwrap();
        store.set_active(&config.id, Utc::now()).await.unwrap();

        let result = store.delete(&config.id).await;

        assert_eq!(
            result,
            Err(AiProviderStoreError::ActiveProviderDeletionForbidden(
                config.id
            ))
        );
        assert_eq!(
            store.list().await.unwrap().len(),
            1,
            "der aktive Provider darf nicht gelöscht worden sein"
        );
    }

    #[tokio::test]
    async fn test_delete_of_provider_activated_after_listing_is_refused() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Gerade aktiviert");
        store.create(&config).await.unwrap();
        let listed = store.list().await.unwrap();
        assert!(!listed[0].is_active, "beim Auflisten noch inaktiv");
        // The activation lands after the caller's listing, before the delete.
        store.set_active(&config.id, Utc::now()).await.unwrap();

        let result = store.delete(&config.id).await;

        assert_eq!(
            result,
            Err(AiProviderStoreError::ActiveProviderDeletionForbidden(
                config.id
            ))
        );
        assert!(store.get(&config.id).await.unwrap().is_active);
    }

    // Race: a delete and an activation of the same provider run concurrently.
    // Exactly one wins; an activation that succeeded must never be followed by
    // the provider (or its key) disappearing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_concurrent_delete_and_activation_never_delete_an_active_provider() {
        let store = std::sync::Arc::new(in_memory_ai_provider_store().await);
        for i in 0..150 {
            let config = make_owned_config(&format!("Race {i}"));
            let r = config.credential_ref.clone().unwrap();
            store.create(&config).await.unwrap();
            insert_secret(&store, &r).await;
            let (s1, s2) = (store.clone(), store.clone());
            let id = config.id;
            let del = tokio::spawn(async move { s1.delete(&id).await });
            let act = tokio::spawn(async move { s2.set_active(&id, Utc::now()).await });
            let (del, act) = (del.await.unwrap(), act.await.unwrap());

            if act.is_ok() {
                assert!(del.is_err(), "iteration {i}: active provider was deleted");
                assert!(store.get(&config.id).await.unwrap().is_active);
                assert_eq!(secret_count(&store, &r).await, 1, "iteration {i}");
            } else {
                assert!(del.is_ok(), "iteration {i}");
                assert_eq!(secret_count(&store, &r).await, 0, "iteration {i}");
            }
        }
    }

    async fn insert_secret(store: &SqliteAiProviderStore, r: &CredentialRef) {
        sqlx::query("INSERT INTO secrets (ref, value, updated_at) VALUES (?, 'v', 'now')")
            .bind(r.as_str())
            .execute(&store.pool)
            .await
            .unwrap();
    }

    async fn secret_count(store: &SqliteAiProviderStore, r: &CredentialRef) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM secrets WHERE ref = ?")
            .bind(r.as_str())
            .fetch_one(&store.pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn test_delete_removes_the_secret_of_an_inactive_provider() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Mit Schluessel");
        store.create(&config).await.unwrap();
        let r = CredentialRef::new(format!("ai-provider:{}", config.id.0));
        insert_secret(&store, &r).await;

        store.delete(&config.id).await.unwrap();

        assert_eq!(secret_count(&store, &r).await, 0);
        assert!(store.get(&config.id).await.is_err());
    }

    #[tokio::test]
    async fn test_refused_delete_of_active_provider_keeps_its_secret() {
        let store = in_memory_ai_provider_store().await;
        let config = make_owned_config("Aktiv mit Schluessel");
        store.create(&config).await.unwrap();
        store.set_active(&config.id, Utc::now()).await.unwrap();
        let r = config.credential_ref.clone().unwrap();
        let sub = CredentialRef::new(format!("{}:extra", r.as_str()));
        insert_secret(&store, &r).await;
        insert_secret(&store, &sub).await;

        let result = store.delete(&config.id).await;

        assert_eq!(
            result,
            Err(AiProviderStoreError::ActiveProviderDeletionForbidden(
                config.id
            ))
        );
        assert_eq!(secret_count(&store, &r).await, 1);
        assert_eq!(secret_count(&store, &sub).await, 1);
        assert_eq!(secret_value(&store, &r).await.as_deref(), Some("v"));
    }

    /// A provider whose stored reference is the canonical `ai-provider:<id>`.
    fn make_owned_config(name: &str) -> AiProviderConfig {
        let mut config = make_config(name);
        config.credential_ref = Some(CredentialRef::new(format!("ai-provider:{}", config.id.0)));
        config
    }

    fn update_for(config: &AiProviderConfig, name: &str) -> AiProviderConfigUpdate {
        AiProviderConfigUpdate {
            id: config.id,
            provider_type: config.provider_type,
            display_name: name.to_string(),
            base_url: None,
            model: config.model.clone(),
            supports_native_tool_calling: true,
            extra_headers: Vec::new(),
            attestation_url: None,
            max_tokens_override: None,
            web_research_enabled: true,
            extension_kind: None,
            extension_settings: None,
            updated_at: Utc::now(),
        }
    }

    async fn secret_value(store: &SqliteAiProviderStore, r: &CredentialRef) -> Option<String> {
        sqlx::query_scalar("SELECT value FROM secrets WHERE ref = ?")
            .bind(r.as_str())
            .fetch_optional(&store.pool)
            .await
            .unwrap()
    }

    // Issue #2264: the key write fails, so the fields stay as they were.
    #[tokio::test]
    async fn test_update_with_failing_key_write_changes_nothing() {
        let store = in_memory_ai_provider_store().await;
        let config = make_owned_config("Before");
        store.create(&config).await.unwrap();
        let r = config.credential_ref.clone().unwrap();
        sqlx::query(
            "CREATE TRIGGER no_secret_writes BEFORE INSERT ON secrets \
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )
        .execute(&store.pool)
        .await
        .unwrap();

        let key = SecretString::from("new-key".to_string());
        let result = store
            .update_fields(&update_for(&config, "After"), Some(&key))
            .await;

        assert!(result.is_err());
        assert_eq!(store.get(&config.id).await.unwrap().display_name, "Before");
        assert_eq!(secret_value(&store, &r).await, None);
    }

    // Issue #2264: a row that stores a foreign reference never has another
    // owner's secret overwritten; the field change is rolled back too.
    #[tokio::test]
    async fn test_update_with_key_on_a_foreign_reference_changes_nothing() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Before");
        store.create(&config).await.unwrap();
        let foreign = config.credential_ref.clone().unwrap();
        insert_secret(&store, &foreign).await;

        let key = SecretString::from("k".to_string());
        let result = store
            .update_fields(&update_for(&config, "After"), Some(&key))
            .await;

        assert!(result.is_err());
        assert_eq!(store.get(&config.id).await.unwrap().display_name, "Before");
        assert_ne!(secret_value(&store, &foreign).await.as_deref(), Some("k"));
    }

    // Issue #2264: delete uses `secret_owner`, which is wider than backup
    // validation (Spec 0109 C5), so every spelling of the UUID it assigns to
    // the provider goes.
    #[tokio::test]
    async fn test_delete_removes_every_spelling_secret_owner_assigns_to_the_provider() {
        let store = in_memory_ai_provider_store().await;
        let config = make_owned_config("Mine");
        let other = make_owned_config("Other");
        store.create(&config).await.unwrap();
        store.create(&other).await.unwrap();
        let id = config.id.0;
        let spellings = [
            format!("ai-provider:{}", id.hyphenated().to_string().to_uppercase()),
            format!("ai-provider:{}", id.simple()),
            format!("ai-provider:{{{id}}}"),
            format!("ai-provider:{}:extra", id.simple()),
        ];
        for spelling in &spellings {
            assert_eq!(
                secret_owner(spelling),
                Some(("ai-provider", id)),
                "secret_owner assigns {spelling} to the provider"
            );
            insert_secret(&store, &CredentialRef::new(spelling.clone())).await;
        }
        let other_simple = CredentialRef::new(format!("ai-provider:{}", other.id.0.simple()));
        insert_secret(&store, &other_simple).await;

        store.delete(&config.id).await.unwrap();

        for spelling in &spellings {
            assert_eq!(
                secret_count(&store, &CredentialRef::new(spelling.clone())).await,
                0,
                "{spelling} is removed"
            );
        }
        assert_eq!(secret_count(&store, &other_simple).await, 1);
    }

    // Issue #2264: a provider without a stored reference cannot take a key,
    // and the field change is rolled back with it.
    #[tokio::test]
    async fn test_update_with_key_on_a_provider_without_reference_changes_nothing() {
        let store = in_memory_ai_provider_store().await;
        let mut config = make_config("Before");
        config.provider_type = ProviderType::Extension;
        config.credential_ref = None;
        config.extension_kind = Some("acme".into());
        config.extension_settings = Some(serde_json::json!({}));
        store.create(&config).await.unwrap();
        let mut update = update_for(&config, "After");
        update.extension_kind = config.extension_kind.clone();
        update.extension_settings = config.extension_settings.clone();

        let key = SecretString::from("new-key".to_string());
        let result = store.update_fields(&update, Some(&key)).await;

        assert!(result.is_err());
        assert_eq!(store.get(&config.id).await.unwrap().display_name, "Before");
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM secrets")
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }

    // Issue #2264: the row is gone before the update writes: not found, no key.
    // (Inside one write transaction no delete can slip between the two writes;
    // the failing-key test above is the one that proves their atomicity.)
    #[tokio::test]
    async fn test_update_of_a_deleted_provider_stores_no_key() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Gone");
        store.create(&config).await.unwrap();
        store.delete(&config.id).await.unwrap();
        let r = CredentialRef::new(format!("ai-provider:{}", config.id.0));

        let key = SecretString::from("late-key".to_string());
        let result = store
            .update_fields(&update_for(&config, "Late"), Some(&key))
            .await;

        assert_eq!(result, Err(AiProviderStoreError::NotFound(config.id)));
        assert_eq!(secret_value(&store, &r).await, None);
    }

    #[tokio::test]
    async fn test_update_with_key_changes_both_and_without_key_keeps_it() {
        let store = in_memory_ai_provider_store().await;
        let config = make_owned_config("One");
        store.create(&config).await.unwrap();
        let r = config.credential_ref.clone().unwrap();
        insert_secret(&store, &r).await;

        let key = SecretString::from("rotated".to_string());
        store
            .update_fields(&update_for(&config, "Two"), Some(&key))
            .await
            .unwrap();
        assert_eq!(store.get(&config.id).await.unwrap().display_name, "Two");
        assert_eq!(secret_value(&store, &r).await.as_deref(), Some("rotated"));

        store
            .update_fields(&update_for(&config, "Three"), None)
            .await
            .unwrap();
        assert_eq!(store.get(&config.id).await.unwrap().display_name, "Three");
        assert_eq!(secret_value(&store, &r).await.as_deref(), Some("rotated"));
    }

    // Issue #2264: every secret of this provider goes, nothing of others.
    #[tokio::test]
    async fn test_delete_removes_all_secrets_of_the_provider_and_no_others() {
        let store = in_memory_ai_provider_store().await;
        let config = make_owned_config("Mine");
        let other = make_owned_config("Other");
        store.create(&config).await.unwrap();
        store.create(&other).await.unwrap();
        let canonical = config.credential_ref.clone().unwrap();
        let stored = CredentialRef::new(format!("ai-provider:{}:extra", config.id.0));
        let other_canonical = CredentialRef::new(format!("ai-provider:{}", other.id.0));
        let near = CredentialRef::new(format!("ai-provider:{}x", config.id.0));
        let wild = CredentialRef::new(format!("ai-provider:{}_", config.id.0));
        let server = CredentialRef::new("server:1");
        for r in [&canonical, &stored, &other_canonical, &near, &wild, &server] {
            insert_secret(&store, r).await;
        }

        store.delete(&config.id).await.unwrap();

        assert_eq!(secret_count(&store, &canonical).await, 0);
        assert_eq!(secret_count(&store, &stored).await, 0);
        for r in [&other_canonical, &near, &wild, &server] {
            assert_eq!(secret_count(&store, r).await, 1);
        }
    }

    #[tokio::test]
    async fn test_delete_unknown_id_yields_not_found() {
        let store = in_memory_ai_provider_store().await;

        let result = store.delete(&ProviderId::new()).await;

        assert!(matches!(result, Err(AiProviderStoreError::NotFound(_))));
    }

    #[tokio::test]
    async fn test_get_returns_single_config_by_id() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Einzelabfrage");
        store.create(&config).await.unwrap();

        let fetched = store.get(&config.id).await.unwrap();

        assert_eq!(fetched.display_name, "Einzelabfrage");
        assert_eq!(fetched.credential_ref, config.credential_ref);
    }

    #[tokio::test]
    async fn test_get_unknown_id_yields_not_found() {
        let store = in_memory_ai_provider_store().await;

        let result = store.get(&ProviderId::new()).await;

        assert!(matches!(result, Err(AiProviderStoreError::NotFound(_))));
    }

    /// Issue #885: a duplicate primary key keeps its kind.
    #[tokio::test]
    async fn test_constraint_failure_keeps_its_kind() {
        let store = in_memory_ai_provider_store().await;
        let config = make_config("Dup");
        store.create(&config).await.unwrap();
        let err = store.create(&config).await.unwrap_err();
        assert_eq!(
            err.kind(),
            Some(crate::error_kind::StoreErrorKind::Constraint)
        );
    }
}
