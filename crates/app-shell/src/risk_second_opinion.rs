//! Die Sicherheitsschalter der Risiko-Einstufung: „Bei rotem Risiko immer
//! nachfragen“ (Spec 0092) und die Auflösung des konfigurierten
//! KI-Zweitmeinungs-Providers für die Daten-Risiko-Achse (Spec 0026,
//! Abschnitt 3) — bewusst nur diese eine Achse, s. Spec-Begründung ("semantisches Einordnen ... passt besser zu
//! einer KI-Einschätzung als Server-Schaden, der sich gut musterbasiert
//! erfassen lässt").
//!
//! Spec 0084, §4 (Schnitt): Der eigentliche Abruf (`fetch_second_opinion`/
//! `fetch_injection_check`, Prompts, Parser) liegt in `app_logic::second_opinion`
//! (Tauri-frei, zieht nach `app-logic`) — dieses Modul liest nur die
//! Einstellungen (verschlüsselte Datenbank, `crate::security_settings`) und
//! baut daraus den konfigurierten `AiProvider`, den `commands::connect` einmalig bei `connect()` auflöst
//! und als Wert im `Session` ablegt (s. `Session::risk_second_opinion_
//! provider`-Doc-Kommentar). `orchestration` (`action_exec`) bekommt diesen
//! Provider als Parameter und ruft `second_opinion::fetch_*` selbst auf —
//! dieses Modul bleibt dafür unbekannt.

use std::sync::Arc;

use ai_providers::ProviderBudgetGuard;

use ssh_manager_core::ai::AiProvider;

use app_logic::ai_provider_factory::build_ai_provider_from_config_async;
use app_logic::state::AppState;

/// Issue #1719 (Spec 0101, A12.1): these switches live in the encrypted
/// database (`crate::security_settings`), not in `settings.json`.
const ENABLED_KEY: &str = "riskClassifierEnabled";
const PROVIDER_ID_KEY: &str = "riskClassifierProviderId";
/// Spec 0092, A1.1.
const RED_RISK_ALWAYS_CONFIRM_KEY: &str = "redRiskAlwaysConfirm";

/// Spec 0092, A1.2/A1.3: liest die app-weite Einstellung „Bei rotem Risiko
/// immer nachfragen", einmalig bei `connect()` (s.
/// `Session::red_risk_always_confirm`).
///
/// **Fail-safe in Richtung „an"**, anders als bei der Zweitmeinung direkt
/// darunter: Dort ist „im Zweifel aus" die sichere Richtung (keine
/// halbkonfigurierte KI-Anfrage), hier ist es „im Zweifel an" (im Zweifel
/// eine Rückfrage zu viel statt eines unbestätigten roten Kommandos). Eine
/// nicht lesbare Datenbank, ein fehlender Schlüssel und ein nicht-boolescher
/// Wert führen deshalb alle auf `true`.
pub(crate) fn red_risk_always_confirm<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    match crate::security_settings::get(app, RED_RISK_ALWAYS_CONFIRM_KEY) {
        Ok(value) => red_risk_always_confirm_from_stored(value),
        Err(err) => {
            tracing::warn!(error = %err.message, "red-risk confirmation setting unreadable; confirming");
            true
        }
    }
}

/// Die reine Auswertung hinter [`red_risk_always_confirm`] — getrennt, damit
/// Spec 0092, T16 (Schlüssel fehlt / `false` / `"false"` als String) sie
/// ohne `tauri`-Store direkt prüfen kann.
pub(crate) fn red_risk_always_confirm_from_stored(value: Option<serde_json::Value>) -> bool {
    value.is_none_or(|value| value.as_bool().unwrap_or(true))
}

/// Issue #856: the security switches are written only here, never by the
/// webview directly.
pub(crate) async fn write_red_risk_always_confirm<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    value: bool,
) -> app_logic::error::CommandResult<()> {
    crate::security_settings::set_all(
        app,
        &[(RED_RISK_ALWAYS_CONFIRM_KEY, serde_json::json!(value))],
    )
    .await
}

#[tauri::command]
pub async fn set_red_risk_always_confirm(
    app: tauri::AppHandle,
    value: bool,
) -> app_logic::error::CommandResult<()> {
    write_red_risk_always_confirm(&app, value).await
}

/// Issue #1719: the stored switch for the settings screen. Unlike the
/// session setting this reports a read failure instead of guessing.
#[tauri::command]
pub fn get_red_risk_always_confirm(app: tauri::AppHandle) -> app_logic::error::CommandResult<bool> {
    Ok(red_risk_always_confirm_from_stored(
        crate::security_settings::get(&app, RED_RISK_ALWAYS_CONFIRM_KEY)?,
    ))
}

/// The second-opinion switch as shown in the settings screen.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskSecondOpinionSettingsDto {
    pub enabled: bool,
    pub provider_id: Option<String>,
}

#[tauri::command]
pub fn get_risk_second_opinion_settings(
    app: tauri::AppHandle,
) -> app_logic::error::CommandResult<RiskSecondOpinionSettingsDto> {
    let enabled = crate::security_settings::get(&app, ENABLED_KEY)?;
    let provider_id = crate::security_settings::get(&app, PROVIDER_ID_KEY)?;
    Ok(RiskSecondOpinionSettingsDto {
        enabled: enabled.and_then(|v| v.as_bool()).unwrap_or(false),
        provider_id: provider_id.and_then(|v| v.as_str().map(str::to_string)),
    })
}

/// Validates the second-opinion settings before they are written: enabling
/// needs a provider id, and a given id must be a configured provider
/// (`known`). Returns the provider id string to store (`None` = null).
pub(crate) fn validate_second_opinion_settings(
    enabled: bool,
    provider_id: Option<&str>,
    known: impl FnOnce(&ssh_manager_core::ai::ProviderId) -> bool,
) -> app_logic::error::CommandResult<Option<String>> {
    use app_logic::error::{
        CommandError, RISK_SETTINGS_PROVIDER_REQUIRED, RISK_SETTINGS_PROVIDER_UNKNOWN,
    };
    let Some(raw) = provider_id else {
        if enabled {
            return Err(CommandError::with_code(
                "Enabling the risk second opinion requires an AI provider.",
                RISK_SETTINGS_PROVIDER_REQUIRED,
            ));
        }
        return Ok(None);
    };
    let unknown = || {
        CommandError::with_code(
            "The selected AI provider is not configured.",
            RISK_SETTINGS_PROVIDER_UNKNOWN,
        )
    };
    let id = uuid::Uuid::parse_str(raw)
        .map(ssh_manager_core::ai::ProviderId)
        .map_err(|_| unknown())?;
    if !known(&id) {
        return Err(unknown());
    }
    Ok(Some(id.0.to_string()))
}

/// Validates, then writes both keys in one atomic update. A rejected value
/// leaves the stored settings untouched.
pub(crate) async fn write_second_opinion_settings<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    enabled: bool,
    provider_id: Option<&str>,
    known: impl FnOnce(&ssh_manager_core::ai::ProviderId) -> bool,
) -> app_logic::error::CommandResult<()> {
    let stored = validate_second_opinion_settings(enabled, provider_id, known)?;
    crate::security_settings::set_all(
        app,
        &[
            (ENABLED_KEY, serde_json::json!(enabled)),
            (PROVIDER_ID_KEY, serde_json::json!(stored)),
        ],
    )
    .await
}

#[tauri::command]
pub async fn set_risk_second_opinion_settings(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    enabled: bool,
    provider_id: Option<String>,
) -> app_logic::error::CommandResult<()> {
    // Look the provider up first so the validation itself stays synchronous.
    let known = match provider_id
        .as_deref()
        .and_then(|raw| uuid::Uuid::parse_str(raw).ok())
        .map(ssh_manager_core::ai::ProviderId)
    {
        Some(id) => state.ai_provider_store.get(&id).await.is_ok(),
        None => false,
    };
    write_second_opinion_settings(&app, enabled, provider_id.as_deref(), |_| known).await
}

/// Ergebnis der Auflösung der Zweitmeinungs-Einstellungen (Issue #102):
/// "ausgeschaltet" und "eingeschaltet, aber nicht einrichtbar" sind getrennt,
/// damit Letzteres dem Nutzer gemeldet werden kann statt still zu enden.
pub enum SecondOpinionSetup {
    /// Zweitmeinung in den Einstellungen aus (oder nie gesetzt): bleibt still.
    Disabled,
    /// Eingeschaltet und aufgelöst.
    Ready(
        Box<dyn AiProvider>,
        Arc<ProviderBudgetGuard>,
        app_logic::ai_usage::AiUsageSource,
    ),
    /// Eingeschaltet, aber der Provider fehlt/ist gelöscht, seine ID ist
    /// ungültig, sein Credential ist nicht auflösbar oder die gespeicherten
    /// Einstellungen sind nicht lesbar.
    Unavailable,
}

type ResolvedProvider = Option<(
    Box<dyn AiProvider>,
    Arc<ProviderBudgetGuard>,
    app_logic::ai_usage::AiUsageSource,
)>;

impl SecondOpinionSetup {
    /// Zerlegt in den aufgelösten Provider (mit Budget und Nutzungsquelle) und das Flag
    /// "eingeschaltet, aber nicht einrichtbar".
    pub fn into_parts(self) -> (ResolvedProvider, bool) {
        match self {
            SecondOpinionSetup::Disabled => (None, false),
            SecondOpinionSetup::Ready(provider, budget, source) => {
                (Some((provider, budget, source)), false)
            }
            SecondOpinionSetup::Unavailable => (None, true),
        }
    }
}

/// Erster Schritt der Auflösung, rein auf den gespeicherten Werten (testbar
/// ohne Datenbank): ist die Zweitmeinung an, und welche Provider-ID ist gewählt?
/// `Err(..)` ist bereits das Endergebnis.
pub(crate) fn parse_second_opinion_settings(
    enabled: Option<serde_json::Value>,
    provider_id: Option<serde_json::Value>,
) -> Result<ssh_manager_core::ai::ProviderId, SecondOpinionSetup> {
    let enabled = enabled.and_then(|v| v.as_bool()).unwrap_or(false);
    if !enabled {
        return Err(SecondOpinionSetup::Disabled);
    }
    provider_id
        .as_ref()
        .and_then(|v| v.as_str())
        .and_then(|raw| uuid::Uuid::parse_str(raw).ok())
        .map(ssh_manager_core::ai::ProviderId)
        .ok_or(SecondOpinionSetup::Unavailable)
}

/// Liest die Zweitmeinungs-Einstellungen und baut bei Bedarf den
/// konfigurierten `AiProvider` — einmalig bei `connect()` aufgerufen (s.
/// `Session::risk_second_opinion_provider`-Doc-Kommentar zur Begründung,
/// warum nicht live pro Aktionsvorschlag neu gelesen). Ohne Provider bleibt
/// Spec 0026 Abschnitt 3 Punkt 1 erfüllt ("Standardmäßig deaktiviert"):
/// lieber gar keine Zweitmeinung als eine mit falscher/fehlender
/// Konfiguration. Issue #102: war sie eingeschaltet, aber der gewählte
/// Provider ist gelöscht, die ID ungültig oder das Credential nicht
/// auflösbar, ist das [`SecondOpinionSetup::Unavailable`] — der Aufrufer
/// meldet es der Sitzung.
pub async fn resolve_second_opinion_provider<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &AppState,
) -> SecondOpinionSetup {
    // A database that cannot be read is not "off": the user is told that the
    // second opinion could not be set up (issue #1719).
    let (Ok(enabled), Ok(provider_id)) = (
        crate::security_settings::get(app, ENABLED_KEY),
        crate::security_settings::get(app, PROVIDER_ID_KEY),
    ) else {
        return SecondOpinionSetup::Unavailable;
    };
    let provider_id = match parse_second_opinion_settings(enabled, provider_id) {
        Ok(id) => id,
        Err(setup) => return setup,
    };

    let Ok(config) = state.ai_provider_store.get(&provider_id).await else {
        return SecondOpinionSetup::Unavailable;
    };
    // Side call (second opinion / injection check): never web tools (#162).
    let Ok((provider, budget)) = build_ai_provider_from_config_async(
        &state.rate_limit_registry,
        &state.ai_provider_kinds,
        state.credential_store.clone(),
        &config,
        false,
        app_logic::ai_provider_kind::AiProviderBuildPurpose::SecondOpinion,
        &state.ai_provider_decorators,
    )
    .await
    else {
        return SecondOpinionSetup::Unavailable;
    };
    let source = app_logic::ai_usage::AiUsageSource {
        provider_config_id: config.id.0.to_string(),
        provider_type: config.provider_type,
        configured_model: config.model.clone(),
    };
    SecondOpinionSetup::Ready(provider, budget, source)
}

/// Spec 0092, T16: die Einstellung darf sich durch einen fehlerhaften
/// gespeicherten Wert nie still auf „aus" bringen lassen (Angriffsrichtung
/// „Einstellung" im Umsetzungsauftrag).
// Testcode-Ausnahme zum `deny` — s. `lib.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::first_run_notice::test_support::{lock, test_app};
    use tauri_plugin_store::StoreExt;

    // Issue #102: eingeschaltet-aber-nicht-einrichtbar ist von
    // ausgeschaltet unterscheidbar.
    #[test]
    fn test_disabled_settings_stay_silent() {
        for enabled in [
            None,
            Some(serde_json::json!(false)),
            Some(serde_json::json!("true")),
        ] {
            let result =
                parse_second_opinion_settings(enabled, Some(serde_json::json!("not-a-uuid")));
            assert!(matches!(result, Err(SecondOpinionSetup::Disabled)));
        }
    }

    #[test]
    fn test_enabled_without_usable_provider_id_is_unavailable() {
        for id in [
            None,
            Some(serde_json::json!(null)),
            Some(serde_json::json!("not-a-uuid")),
            Some(serde_json::json!(42)),
        ] {
            let result = parse_second_opinion_settings(Some(serde_json::json!(true)), id);
            assert!(matches!(result, Err(SecondOpinionSetup::Unavailable)));
        }
    }

    #[test]
    fn test_enabled_with_valid_provider_id_proceeds_to_lookup() {
        let id = uuid::Uuid::new_v4();
        let result = parse_second_opinion_settings(
            Some(serde_json::json!(true)),
            Some(serde_json::json!(id.to_string())),
        );
        assert!(matches!(result, Ok(ssh_manager_core::ai::ProviderId(got)) if got == id));
    }

    #[test]
    fn test_setup_into_parts_flags_only_unavailable() {
        assert!(!SecondOpinionSetup::Disabled.into_parts().1);
        let (provider, flagged) = SecondOpinionSetup::Unavailable.into_parts();
        assert!(provider.is_none() && flagged);
    }

    #[test]
    fn test_validate_second_opinion_settings() {
        let id = uuid::Uuid::new_v4().to_string();
        let code = |r: app_logic::error::CommandResult<Option<String>>| r.unwrap_err().code;
        assert_eq!(
            validate_second_opinion_settings(true, Some(&id), |_| true).unwrap(),
            Some(id.clone())
        );
        assert_eq!(
            validate_second_opinion_settings(false, None, |_| false).unwrap(),
            None
        );
        assert_eq!(
            code(validate_second_opinion_settings(true, None, |_| true)),
            Some("RISK_SETTINGS_PROVIDER_REQUIRED")
        );
        assert_eq!(
            code(validate_second_opinion_settings(true, Some(&id), |_| false)),
            Some("RISK_SETTINGS_PROVIDER_UNKNOWN")
        );
        assert_eq!(
            code(validate_second_opinion_settings(
                false,
                Some("junk"),
                |_| true
            )),
            Some("RISK_SETTINGS_PROVIDER_UNKNOWN")
        );
    }

    #[test]
    fn test_write_second_opinion_settings_writes_keys() {
        let app = test_app();
        let handle = app.handle();
        let id = uuid::Uuid::new_v4().to_string();
        let read = |key: &str| crate::security_settings::get(handle, key).unwrap();
        tauri::async_runtime::block_on(async {
            write_second_opinion_settings(handle, true, Some(&id), |_| true)
                .await
                .unwrap();
            assert_eq!(read(ENABLED_KEY), Some(serde_json::json!(true)));
            assert_eq!(read(PROVIDER_ID_KEY), Some(serde_json::json!(id)));
            write_second_opinion_settings(handle, false, None, |_| false)
                .await
                .unwrap();
            assert_eq!(read(ENABLED_KEY), Some(serde_json::json!(false)));
            assert_eq!(read(PROVIDER_ID_KEY), Some(serde_json::json!(null)));

            // Rejected values leave the stored values unchanged.
            let before = (read(ENABLED_KEY), read(PROVIDER_ID_KEY));
            assert!(
                write_second_opinion_settings(handle, true, Some(&id), |_| false)
                    .await
                    .is_err()
            );
            assert!(write_second_opinion_settings(handle, true, None, |_| true)
                .await
                .is_err());
            assert_eq!(before, (read(ENABLED_KEY), read(PROVIDER_ID_KEY)));
        });
    }

    #[test]
    fn test_write_red_risk_always_confirm_round_trips_through_reader() {
        let app = test_app();
        let handle = app.handle();
        tauri::async_runtime::block_on(write_red_risk_always_confirm(handle, false)).unwrap();
        assert!(!red_risk_always_confirm(handle));
        tauri::async_runtime::block_on(write_red_risk_always_confirm(handle, true)).unwrap();
        assert!(red_risk_always_confirm(handle));
        assert_eq!(
            crate::security_settings::get(handle, RED_RISK_ALWAYS_CONFIRM_KEY).unwrap(),
            Some(serde_json::json!(true))
        );
    }

    #[test]
    fn test_missing_key_means_on() {
        assert!(red_risk_always_confirm_from_stored(None));
    }

    #[test]
    fn test_explicit_false_means_off() {
        assert!(!red_risk_always_confirm_from_stored(Some(
            serde_json::json!(false)
        )));
    }

    #[test]
    fn test_explicit_true_means_on() {
        assert!(red_risk_always_confirm_from_stored(Some(
            serde_json::json!(true)
        )));
    }

    /// Der entscheidende Fall: ein *String* `"false"` (oder eine `0`) ist
    /// kein boolescher Wert. `as_bool()` liefert dafür `None` — würde das auf
    /// `false` abgebildet, könnte ein einziger falsch getippter gespeicherter
    /// Wert die Eskalation still abschalten.
    #[test]
    fn test_non_boolean_values_mean_on() {
        for value in [
            serde_json::json!("false"),
            serde_json::json!("true"),
            serde_json::json!(0),
            serde_json::json!(1),
            serde_json::json!(null),
            serde_json::json!([]),
            serde_json::json!({}),
        ] {
            assert!(
                red_risk_always_confirm_from_stored(Some(value.clone())),
                "nicht-boolescher Wert {value} muss fail-safe als „an\" gelten"
            );
        }
    }

    /// Derselbe Durchlauf über die echte Datenbank — beweist, dass die reine
    /// Auswertung oben tatsächlich am Produktivweg hängt und ein Wert in
    /// `settings.json` keine Quelle mehr ist (`lock()`/Aufräumen: s.
    /// `first_run_notice::test_support`-Moduldoc, der Store ist prozessweit
    /// geteilt).
    #[test]
    fn test_reads_through_the_database_and_ignores_settings_json() {
        let _guard = lock();
        let app = test_app();
        let handle = app.handle().clone();
        let db = crate::security_settings::store(&handle).unwrap();

        assert!(
            red_risk_always_confirm(&handle),
            "fehlender Schlüssel muss „an\" bedeuten"
        );

        // Issue #1719: a value in `settings.json` is no source any more.
        let file = handle
            .store(crate::settings_store::settings_store_file())
            .expect("Store sollte sich öffnen lassen");
        file.set(RED_RISK_ALWAYS_CONFIRM_KEY, serde_json::json!(false));
        assert!(red_risk_always_confirm(&handle));
        file.delete(RED_RISK_ALWAYS_CONFIRM_KEY);
        let _ = file.save();

        db.set_settings_blocking(&[(RED_RISK_ALWAYS_CONFIRM_KEY, serde_json::json!(false))])
            .unwrap();
        assert!(!red_risk_always_confirm(&handle));

        db.set_settings_blocking(&[(RED_RISK_ALWAYS_CONFIRM_KEY, serde_json::json!("false"))])
            .unwrap();
        assert!(
            red_risk_always_confirm(&handle),
            "String \"false\" ist kein boolescher Wert und muss „an\" bedeuten"
        );
    }

    /// An unreadable database is not "no setting": the confirmation stays on.
    #[test]
    fn test_unreadable_database_means_on() {
        let app = test_app();
        let handle = app.handle().clone();
        let db = crate::security_settings::store(&handle).unwrap();
        db.set_settings_blocking(&[(RED_RISK_ALWAYS_CONFIRM_KEY, serde_json::json!(false))])
            .unwrap();
        assert!(!red_risk_always_confirm(&handle));
        tauri::async_runtime::block_on(db.close());
        assert!(red_risk_always_confirm(&handle));
    }
}
