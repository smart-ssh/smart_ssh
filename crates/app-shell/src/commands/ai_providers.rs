//! Spec 0007/0025/0050/0072: KI-Provider-Verwaltung (CRUD, Modell-Discovery,
//! Zugangsdaten-Test, Attestierung) — Teil der Spec-0083-Aufteilung von
//! `commands.rs`.

use app_logic::error::ResultCodeExt;
use futures::StreamExt;
use secrecy::{ExposeSecret, SecretString};
use tauri::State;

use persistence_sqlite::AiProviderConfig;
use ssh_manager_core::ai::{
    AiError, AiEvent, AiProvider, ChatMessage, MessageContent, ProviderId, Role, SessionContext,
};

use app_logic::ai_provider_factory::{build_ai_provider, decorate_provider};
use app_logic::ai_provider_management;
use app_logic::dto::{AiProviderConfigDto, AiProviderConfigInput};
use app_logic::error::{secret_store_error, CommandError, CommandResult, StoreResultExt};
use app_logic::state::AppState;

#[tauri::command]
pub async fn list_ai_providers(
    state: State<'_, AppState>,
) -> CommandResult<Vec<AiProviderConfigDto>> {
    ai_provider_management::list(&state.ai_provider_store, &state.ai_provider_kinds).await
}

/// Spec 0007, Abschnitt 8.2: Backend generiert eine neue `ProviderId`,
/// speichert `api_key` zuerst über den `CredentialStore`, danach erst die
/// restlichen Felder in `ai_provider_configs`. The logic (trimming, the
/// `max_tokens` validation, the extension kind checks of issue #1637 and the
/// rollback of an orphaned credential) lives in
/// `app_logic::ai_provider_management`, where it is tested.
#[tauri::command]
pub async fn add_ai_provider(
    state: State<'_, AppState>,
    config: AiProviderConfigInput,
) -> CommandResult<ProviderId> {
    ai_provider_management::add(
        &state.ai_provider_store,
        state.credential_store.as_ref(),
        &state.ai_provider_kinds,
        config,
    )
    .await
}

/// Spec 0007, Abschnitt 8.2: leeres `api_key`-Feld heißt "Credential
/// unverändert lassen", nicht "löschen"; erst die DB-Metadaten, dann (nur bei
/// nicht-leerem `api_key`) das Credential.
#[tauri::command]
pub async fn update_ai_provider(
    state: State<'_, AppState>,
    id: ProviderId,
    config: AiProviderConfigInput,
) -> CommandResult<()> {
    ai_provider_management::update(
        &state.ai_provider_store,
        state.credential_store.as_ref(),
        &state.ai_provider_kinds,
        id,
        config,
    )
    .await
}

/// Spec 0007, Abschnitt 8.2: ein aktiver Provider wird nicht gelöscht; Zeile
/// und Schlüssel verschwinden in einer Transaktion (ADR 0177).
/// Works for a config whose extension kind is not registered (issue #1637).
#[tauri::command]
pub async fn delete_ai_provider(state: State<'_, AppState>, id: ProviderId) -> CommandResult<()> {
    ai_provider_management::delete(
        &state.ai_provider_store,
        state.credential_store.as_ref(),
        id,
    )
    .await
}

#[tauri::command]
pub async fn set_active_ai_provider(
    state: State<'_, AppState>,
    id: ProviderId,
) -> CommandResult<()> {
    state
        .ai_provider_store
        .set_active(&id, chrono::Utc::now())
        .await
        .store_err()?;
    Ok(())
}

/// Spec 0025, Abschnitt 2 / Spec 0072, B1: `GET {base_url}/models` — läuft
/// mit den gerade im Formular eingegebenen, noch nicht gespeicherten Werten
/// (analog zu `test_connection`, Spec 0008 Abschnitt 7), nicht mit einer
/// bereits persistierten Config. `existing_provider_id` deckt denselben Fall
/// wie dort ab: ist das `api_key`-Feld leer (Bearbeiten eines gespeicherten
/// Providers, "leer = unverändert"), wird stattdessen dessen bereits
/// hinterlegtes Credential herangezogen.
///
/// Seit Spec 0072 auch für `anthropic` unterstützt — die frühere Annahme,
/// Anthropic habe "kein äquivalentes `/models`-Endpoint-Verhalten", traf
/// nicht zu (Spec 0072 §1: `GET /v1/models` existiert, ohne Beta-Header).
#[tauri::command]
pub async fn discover_models(
    state: State<'_, AppState>,
    config: AiProviderConfigInput,
    existing_provider_id: Option<ProviderId>,
) -> CommandResult<Vec<String>> {
    // Spec 0049, Fund 1: derselbe Reihenfolge-Grund wie in
    // `add_ai_provider`/`update_ai_provider` — hier zusätzlich relevant,
    // weil ein ungetrimmter `api_key` sonst direkt an den echten Provider
    // ginge und dort mit einem Auth-Fehler abgelehnt würde.
    let config = config.trimmed();
    // Issue #1637: an extension config has no models endpoint here — the
    // `matches!` below answers "not supported" for it, before any request.
    // Spec-Reviewer-Fund (Review dieses Schritts): seit Spec 0072 listet
    // dieser `matches!` alle vier heute existierenden `ProviderType`-
    // Varianten — für den aktuellen Typ also unerreichbar, nicht mehr "die
    // OpenAI-Familie plus jetzt Anthropic gegen den Rest abgrenzen". Bewusst
    // trotzdem stehen gelassen (nicht entfernt) als Verteidigung-in-der-
    // Tiefe für eine **künftige** fünfte `ProviderType`-Variante: die käme
    // ohne Anpassung hier automatisch auf diesen klaren Fehler statt
    // stillschweigend auf einen wahrscheinlich falsch geformten Request.
    if !model_discovery_supported(config.provider_type) {
        return Err(CommandError::with_code(
            "Modell-Discovery wird für diesen Provider-Typ nicht unterstützt",
            "AI_MODEL_DISCOVERY_UNSUPPORTED",
        ));
    }

    // Unabhängiger Review-Pass (Spec 0024/0025): ohne diese Prüfung fällt
    // ein fehlendes `base_url` unten stillschweigend auf
    // `DEFAULT_OPENAI_BASE_URL` zurück — bei `GenericOpenAiCompatible`/
    // `Ollama` ist das aber IMMER falsch (der ganze Sinn dieser Typen ist
    // ein eigener Endpunkt). Das Frontend erzwingt eine ausgefüllte
    // Base-URL nur bei Formular-Submit (`required`-Attribut); der
    // "Modelle laden"-Button ist `type="button"` und ruft diesen Command
    // schon VOR dem Ausfüllen auf. Ohne diese serverseitige Prüfung würde
    // der eingegebene API-Key an `api.openai.com` gehen — einen Dritten,
    // mit dem der Nutzer nie interagieren wollte. Dieselbe
    // Verteidigung-in-der-Tiefe wie die `provider_type`-Prüfung oben.
    if missing_required_base_url(config.provider_type, config.base_url.as_deref()) {
        return Err(CommandError::with_code(
            "Base-URL erforderlich, bevor Modelle geladen werden können",
            "AI_BASE_URL_REQUIRED",
        ));
    }

    let api_key = resolve_api_key(
        &state,
        &config,
        existing_provider_id,
        "API-Key erforderlich",
    )
    .await?;

    // Spec 0072, B1: same per-provider default as `build_ai_provider`.
    let base_url = config
        .base_url
        .as_deref()
        .unwrap_or_else(|| app_logic::ai_provider_factory::default_base_url(config.provider_type));

    // Spec 0069, Teil A4: mit `err.code()` statt über das blanket `From<E:
    // Display>` unten (`CommandError::from`), das den Code verwirft — sonst
    // zeigt "Modelle laden" bei z. B. `AI_MODEL_NOT_FOUND`/
    // `AI_LOCAL_PROVIDER_UNREACHABLE` nur den rohen Text ohne Übersetzung.
    let models = ai_providers::discover_models(
        config.provider_type,
        base_url,
        api_key.expose_secret(),
        &config.extra_headers,
    )
    .await
    .map_err(|err| CommandError::with_code(err.to_string(), err.code()))?;
    Ok(models)
}

/// Spec 0050, Teil 3: Ergebnis von [`test_ai_provider_credentials`] — genau
/// die drei von der Spec verlangten, unterscheidbaren Fälle ("gültig" /
/// "Authentifizierung fehlgeschlagen" / "nicht erreichbar"), analog zu
/// [`app_logic::dto::TestConnectionResult`] (Spec 0008) für Server.
///
/// Mapping-Entscheidung (nicht von der Spec explizit vorgegeben, hier
/// festgehalten statt stillschweigend getroffen): `AiError::
/// AuthenticationFailed` wird zu `AuthenticationFailed`, **jeder andere**
/// `AiError` (`RateLimited`, `NetworkError`, `InvalidResponse`,
/// `ContextTooLarge`, `ProviderUnavailable` — letzteres deckt laut
/// `app_logic::error::map_http_status`s eigenem Design-Kommentar auch einen
/// falschen Modellnamen ab, s. Spec 0049s Nachbericht) fällt in
/// `Unreachable`. Für einen dreiwertigen Test-Button ist das die
/// pragmatischste Aufteilung — ein `RateLimited` z. B. heißt zwar
/// eigentlich "Credentials sind gültig, aber gerade gedrosselt", passt
/// aber in keinen der beiden anderen Fälle.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TestAiProviderCredentialsResult {
    Valid,
    AuthenticationFailed,
    Unreachable {
        message: String,
        /// Spec 0069, Teil A4/E3 (BL-0153): additiv, optional — ein altes
        /// Frontend ignoriert das Feld, ein unbekannter Code fällt im
        /// Frontend weiterhin auf `message` zurück. Gesetzt aus
        /// `AiError::code()`, `None` nur wenn `classify_credential_test_
        /// result` je an einer Stelle ohne `AiError` (kann heute nicht
        /// vorkommen, s. `match` dort) aufgerufen würde.
        code: Option<&'static str>,
    },
}

/// Spec 0050, Teil 3: analog zu `test_connection` (Spec 0008, Abschnitt 7)
/// für Server — testet die **gerade eingegebenen, noch nicht
/// gespeicherten** Formulardaten mit einem echten, minimalen Request an den
/// Provider, bevor überhaupt gespeichert wird. `existing_provider_id` deckt
/// denselben "leer = unverändert"-Fall wie `discover_models` ab.
///
/// Nutzt `build_ai_provider` — denselben Konstruktionsweg wie ein echter
/// Chat-Request (Spec 0007, Abschnitt 8.3) — statt eines eigenen,
/// separaten HTTP-Aufbaus: funktioniert dadurch einheitlich für **alle**
/// vier Provider-Typen, inkl. Anthropic. Seit Spec 0072 gilt das auch für
/// `discover_models` (davor lehnte dieser Command Anthropic mangels
/// `/models`-Endpoint-Unterstützung ab — dieser Kommentar hielt den
/// Unterschied fest, den es inzwischen nicht mehr gibt). Der Request selbst
/// ist eine
/// einzelne, minimale Nutzernachricht ("Hi") — geht durch denselben
/// Redaction-sicheren Fehler-Logging-Pfad wie jeder reguläre Chat-Request
/// (Spec 0049, Fund 2), kein Sonderfall für den Testen-Button nötig. Führende
/// Bestätigungsanfragen des Providers werden als abgebrochen aufgelöst;
/// `Retrying`, `ProviderActivity`, `RequestUsage`, `Usage`, `WebActivity`
/// und `WebContentIngested` werden übersprungen. Alle zusammen sind durch
/// `MAX_CREDENTIAL_TEST_EVENTS` begrenzt; das erste andere Stream-Event
/// entscheidet, danach wird der Stream verworfen (nicht bis zum Ende
/// durchlaufen) — für eine Verbindungs-/
/// Auth-Prüfung reicht das, eine vollständige generierte Antwort
/// abzuwarten wäre unnötiger Zeit-/Token-Verbrauch.
/// Spec-Reviewer-Fund (Spec 0050, Review dieses Schritts): isoliert
/// gehalten, damit sich dieser Schutz (anders als `test_ai_provider_
/// credentials` selbst, das `tauri::State` braucht) ohne Weiteres
/// unit-testen lässt — derselbe Grund/dasselbe Muster wie
/// `map_connect_result` (Spec 0047) oder `should_create_chat_session`
/// (Spec 0040) an anderer Stelle in dieser Datei.
fn missing_required_base_url(
    provider_type: ssh_manager_core::ai::ProviderType,
    base_url: Option<&str>,
) -> bool {
    let needs_base_url = matches!(
        provider_type,
        ssh_manager_core::ai::ProviderType::GenericOpenAiCompatible
            | ssh_manager_core::ai::ProviderType::Ollama
    );
    needs_base_url && base_url.unwrap_or("").trim().is_empty()
}

#[cfg(test)]
mod missing_required_base_url_tests {
    use super::*;

    #[test]
    fn test_generic_openai_compatible_without_base_url_is_missing() {
        assert!(missing_required_base_url(
            ssh_manager_core::ai::ProviderType::GenericOpenAiCompatible,
            None
        ));
        assert!(missing_required_base_url(
            ssh_manager_core::ai::ProviderType::GenericOpenAiCompatible,
            Some("   ")
        ));
    }

    #[test]
    fn test_ollama_without_base_url_is_missing() {
        assert!(missing_required_base_url(
            ssh_manager_core::ai::ProviderType::Ollama,
            None
        ));
    }

    #[test]
    fn test_generic_openai_compatible_with_base_url_is_not_missing() {
        assert!(!missing_required_base_url(
            ssh_manager_core::ai::ProviderType::GenericOpenAiCompatible,
            Some("https://my-gateway.example/v1")
        ));
    }

    /// Der eigentliche Spec-Reviewer-Fund: `openai`/`anthropic` haben
    /// einen festen Standard-Endpunkt (s. `ai_provider_factory.rs`) — ein
    /// fehlendes `base_url` ist dort kein Fehler, sonst könnte man diese
    /// beiden Provider gar nicht ohne eine (für sie sinnlose) Base-URL
    /// testen.
    #[test]
    fn test_openai_and_anthropic_never_require_base_url() {
        assert!(!missing_required_base_url(
            ssh_manager_core::ai::ProviderType::OpenAi,
            None
        ));
        assert!(!missing_required_base_url(
            ssh_manager_core::ai::ProviderType::Anthropic,
            None
        ));
    }
}

/// Whether `discover_models` may call an HTTP endpoint for this type. Never
/// for `extension` (issue #1637).
fn model_discovery_supported(provider_type: ssh_manager_core::ai::ProviderType) -> bool {
    use ssh_manager_core::ai::ProviderType as P;
    match provider_type {
        P::OpenAi | P::Anthropic | P::GenericOpenAiCompatible | P::Ollama => true,
        P::Extension => false,
    }
}

/// Form key if filled, else the stored key of `existing_provider_id`, else `missing_message`.
async fn resolve_api_key(
    state: &AppState,
    config: &AiProviderConfigInput,
    existing_provider_id: Option<ProviderId>,
    missing_message: &str,
) -> CommandResult<SecretString> {
    if !config.api_key.is_empty() {
        return Ok(SecretString::from(config.api_key.clone()));
    }
    let id = existing_provider_id
        .ok_or(missing_message)
        .or_code("AI_API_KEY_REQUIRED")?;
    let existing = state.ai_provider_store.get(&id).await.store_err()?;
    let credential_ref = existing
        .credential_ref
        .ok_or("API-Key erforderlich")
        .or_code("AI_API_KEY_REQUIRED")?;
    // Stays a `SecretString` (zeroed on drop) until the HTTP client needs it.
    state
        .credential_store
        .get(&credential_ref)
        .map_err(secret_store_error)
}

#[tauri::command]
pub async fn test_ai_provider_credentials(
    state: State<'_, AppState>,
    config: AiProviderConfigInput,
    existing_provider_id: Option<ProviderId>,
) -> CommandResult<TestAiProviderCredentialsResult> {
    // Spec 0049, Fund 1: derselbe Grund wie bei `add_ai_provider`/
    // `discover_models` — vor jeder Verwendung von `api_key`/`base_url`.
    let config = config.trimmed();

    // Issue #1637: an extension config is tested through its kind, never
    // through an HTTP endpoint of the core.
    if config.provider_type == ssh_manager_core::ai::ProviderType::Extension {
        let credential = if config.api_key.is_empty() {
            match existing_provider_id {
                Some(id) => stored_credential(&state, id).await?,
                None => None,
            }
        } else {
            Some(SecretString::from(config.api_key.clone()))
        };
        return test_extension_credentials(&state.ai_provider_kinds, &config, credential).await;
    }

    // Same guard as in `discover_models` above (Spec 0050): never send the key
    // to the default endpoint when a custom one is required but missing.
    if missing_required_base_url(config.provider_type, config.base_url.as_deref()) {
        return Err(CommandError::with_code(
            "Base-URL erforderlich, bevor die Zugangsdaten getestet werden können",
            "AI_BASE_URL_REQUIRED",
        ));
    }

    let api_key = resolve_api_key(
        &state,
        &config,
        existing_provider_id,
        "API-Key erforderlich, bevor die Zugangsdaten getestet werden können",
    )
    .await?;

    let (provider, _budget) = build_ai_provider(
        &state.rate_limit_registry,
        config.provider_type,
        config.base_url.as_deref(),
        &config.model,
        api_key,
        config.supports_native_tool_calling,
        config.extra_headers.clone(),
        config.max_tokens_override,
        // Issue #162: der Zugangsdaten-Test braucht keine Web-Werkzeuge.
        false,
    );
    let provider = decorate_provider(
        &state.ai_provider_decorators,
        config.provider_type,
        config.base_url.as_deref(),
        &config.model,
        provider,
    );

    Ok(classify_credential_test_result(provider.as_ref()).await)
}

/// The stored credential of `id`, `None` when the config has none.
async fn stored_credential(
    state: &AppState,
    id: ProviderId,
) -> CommandResult<Option<SecretString>> {
    let existing = state.ai_provider_store.get(&id).await.store_err()?;
    match existing.credential_ref {
        Some(r) => state
            .credential_store
            .get(&r)
            .map(Some)
            .map_err(secret_store_error),
        None => Ok(None),
    }
}

/// Issue #1637: the credential test of an extension config. Asks the kind
/// (`AiProviderKind::test`); a kind without a test answers "not supported".
/// No HTTP request of the core is made.
async fn test_extension_credentials(
    kinds: &app_logic::ai_provider_kind::AiProviderKindRegistry,
    config: &AiProviderConfigInput,
    credential: Option<SecretString>,
) -> CommandResult<TestAiProviderCredentialsResult> {
    use app_logic::ai_provider_kind::{
        AiProviderBuildInput, AiProviderBuildPurpose, AiProviderKindTestOutcome,
    };
    let needs_credential = app_logic::ai_provider_management::validate_input(kinds, config)?;
    if needs_credential && credential.is_none() {
        return Err(CommandError::with_code(
            "API-Key erforderlich, bevor die Zugangsdaten getestet werden können",
            "AI_API_KEY_REQUIRED",
        ));
    }
    let kind_id = config.extension_kind.as_deref().unwrap_or("");
    let kind = kinds.get(kind_id).ok_or_else(|| {
        CommandError::with_code(
            format!("Unknown AI provider kind '{kind_id}'"),
            app_logic::ai_provider_management::AI_PROVIDER_KIND_UNKNOWN,
        )
    })?;
    let settings = config
        .extension_settings
        .clone()
        .unwrap_or(serde_json::Value::Null);
    let outcome = kind
        .test(AiProviderBuildInput {
            settings: &settings,
            model: &config.model,
            credential: needs_credential.then_some(credential).flatten(),
            purpose: AiProviderBuildPurpose::CredentialTest,
            supports_native_tool_calling: config.supports_native_tool_calling,
            max_tokens_override: config.max_tokens_override,
        })
        .await;
    match outcome {
        AiProviderKindTestOutcome::Valid => Ok(TestAiProviderCredentialsResult::Valid),
        AiProviderKindTestOutcome::AuthenticationFailed => {
            Ok(TestAiProviderCredentialsResult::AuthenticationFailed)
        }
        AiProviderKindTestOutcome::Unreachable(message) => {
            Ok(TestAiProviderCredentialsResult::Unreachable {
                message,
                code: None,
            })
        }
        AiProviderKindTestOutcome::NotSupported => Err(CommandError::with_code(
            "Testing the connection is not supported for this provider",
            "AI_PROVIDER_TEST_UNSUPPORTED",
        )),
    }
}

/// Upper bound on events read while skipping confirmation requests and
/// progress events (see `classify_credential_test_result`).
const MAX_CREDENTIAL_TEST_EVENTS: usize = 8;

/// Von `test_ai_provider_credentials` losgelöst, damit sich das
/// Ergebnis-Mapping (der eigentlich testenswerte Teil, s. Spec 0050,
/// Abschnitt "Testbarkeit": "gegen einen Mock-Provider") isoliert gegen
/// einen `dyn AiProvider` prüfen lässt, ohne einen echten HTTP-Request zu
/// brauchen — analog zum `Connector`-Trait-Muster in `test_connection.rs`
/// (Spec 0008). Baut selbst den minimalen `SessionContext` ("Hi"), da der
/// Inhalt für jeden Aufrufer identisch ist.
async fn classify_credential_test_result(
    provider: &dyn AiProvider,
) -> TestAiProviderCredentialsResult {
    let context = SessionContext {
        system_context: String::new(),
        history: vec![ChatMessage {
            role: Role::User,
            content: MessageContent::Text("Hi".to_string()),
        }],
        available_actions: Vec::new(),
        max_tokens_hint: None,
    };

    // Issue #833: fixed text, nothing to redact; still the common entry point.
    let Ok(context) = ssh_manager_core::ai::RedactedContext::seal(
        context,
        ssh_manager_core::ai::RequestMeta::other(),
        ssh_manager_core::ai::default_log_redactor(),
        &ssh_manager_core::ai::NoExtensionSealer,
    )
    .await;
    let mut events = provider.send(context);
    // Issues #1811, #1919: a provider may open with confirmation requests or
    // progress events. Nobody can answer here, so each confirmation is
    // resolved as cancelled; those and `Retrying`, `ProviderActivity`,
    // `RequestUsage`, `Usage`, `WebActivity` and `WebContentIngested` are
    // skipped and the next event decides. The bound counts skipped events
    // too; if it is reached, the result falls through to `Valid`. `events` is
    // dropped afterwards instead of being read to the end.
    let mut deciding_event = None;
    for _ in 0..MAX_CREDENTIAL_TEST_EVENTS {
        match events.next().await {
            Some(AiEvent::ConfirmationRequested(request)) => provider.resolve_confirmation(
                &request.request_id,
                ssh_manager_core::ai::ConfirmationOutcome::Cancelled,
            ),
            Some(
                AiEvent::Retrying { .. }
                | AiEvent::ProviderActivity(_)
                | AiEvent::RequestUsage(_)
                | AiEvent::Usage { .. }
                | AiEvent::WebActivity(_)
                | AiEvent::WebContentIngested,
            ) => {}
            other => {
                deciding_event = other;
                break;
            }
        }
    }

    match deciding_event {
        Some(AiEvent::Error(AiError::AuthenticationFailed)) => {
            TestAiProviderCredentialsResult::AuthenticationFailed
        }
        Some(AiEvent::Error(err)) => TestAiProviderCredentialsResult::Unreachable {
            message: err.to_string(),
            code: Some(err.code()),
        },
        _ => TestAiProviderCredentialsResult::Valid,
    }
}

/// Spec 0050, Teil 3 ("Testbarkeit"): "Testen-Button: gültiger Key →
/// 'gültig', falscher → 'Auth fehlgeschlagen', unerreichbar → 'nicht
/// erreichbar' (gegen einen Mock-Provider)" — genau das, gegen
/// `test_support::MockAiProvider`, ohne echten HTTP-Request.
#[cfg(test)]
mod credential_test_tests {
    use super::*;
    use crate::test_support::MockAiProvider;

    #[tokio::test]
    async fn test_valid_credentials_yield_valid() {
        let provider = MockAiProvider::new(vec![AiEvent::TextDelta("Hallo!".to_string())]);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(result, TestAiProviderCredentialsResult::Valid));
    }

    fn confirmation(id: &str) -> AiEvent {
        AiEvent::ConfirmationRequested(ssh_manager_core::ai::ProviderConfirmation {
            request_id: id.to_string(),
            title: "t".to_string(),
            detail: None,
            options: Vec::new(),
        })
    }

    #[tokio::test]
    async fn test_leading_confirmation_is_cancelled_then_auth_failure_decides() {
        let provider = MockAiProvider::new(vec![
            confirmation("r1"),
            AiEvent::Error(AiError::AuthenticationFailed),
        ]);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(
            result,
            TestAiProviderCredentialsResult::AuthenticationFailed
        ));
        assert_eq!(
            provider.resolved(),
            vec![(
                "r1".to_string(),
                ssh_manager_core::ai::ConfirmationOutcome::Cancelled
            )]
        );
    }

    #[tokio::test]
    async fn test_leading_confirmation_is_cancelled_then_text_yields_valid() {
        let provider = MockAiProvider::new(vec![
            confirmation("r1"),
            AiEvent::TextDelta("Hi".to_string()),
        ]);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(result, TestAiProviderCredentialsResult::Valid));
        assert_eq!(
            provider.resolved(),
            vec![(
                "r1".to_string(),
                ssh_manager_core::ai::ConfirmationOutcome::Cancelled
            )]
        );
    }

    #[tokio::test]
    async fn test_confirmation_reads_are_bounded() {
        let mut events: Vec<AiEvent> = (0..MAX_CREDENTIAL_TEST_EVENTS)
            .map(|i| confirmation(&format!("r{i}")))
            .collect();
        events.push(AiEvent::Error(AiError::AuthenticationFailed));
        let provider = MockAiProvider::new(events);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(result, TestAiProviderCredentialsResult::Valid));
        assert_eq!(provider.resolved().len(), MAX_CREDENTIAL_TEST_EVENTS);
    }

    fn retrying() -> AiEvent {
        AiEvent::Retrying {
            attempt: 1,
            max_attempts: 3,
            delay_secs: 1,
        }
    }

    fn activity() -> AiEvent {
        AiEvent::ProviderActivity(ssh_manager_core::ai::ProviderActivity {
            id: "a".to_string(),
            kind: ssh_manager_core::ai::ProviderActivityKind::Notice,
            title: "t".to_string(),
            detail: None,
            status: ssh_manager_core::ai::ProviderActivityStatus::Running,
        })
    }

    #[tokio::test]
    async fn test_leading_retry_then_auth_failure_yields_authentication_failed() {
        let provider = MockAiProvider::new(vec![
            retrying(),
            AiEvent::Error(AiError::AuthenticationFailed),
        ]);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(
            result,
            TestAiProviderCredentialsResult::AuthenticationFailed
        ));
    }

    #[tokio::test]
    async fn test_leading_activity_then_network_error_yields_unreachable() {
        let provider = MockAiProvider::new(vec![
            activity(),
            AiEvent::Error(AiError::NetworkError("down".to_string())),
        ]);

        let result = classify_credential_test_result(&provider).await;

        match result {
            TestAiProviderCredentialsResult::Unreachable { code, .. } => {
                assert_eq!(code, Some("AI_NETWORK_ERROR"));
            }
            other => panic!("erwartet: Unreachable, war: {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_leading_request_usage_then_text_yields_valid() {
        let provider = MockAiProvider::new(vec![
            AiEvent::RequestUsage(Default::default()),
            AiEvent::TextDelta("Hi".to_string()),
        ]);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(result, TestAiProviderCredentialsResult::Valid));
    }

    #[tokio::test]
    async fn test_each_skipped_event_kind_lets_auth_failure_decide() {
        let skipped = vec![
            retrying(),
            activity(),
            AiEvent::RequestUsage(Default::default()),
            AiEvent::Usage { input_tokens: 1 },
            AiEvent::WebActivity(ssh_manager_core::ai::WebActivity {
                kind: ssh_manager_core::ai::WebActivityKind::Search,
                input: "q".to_string(),
                results: Vec::new(),
                cited: Vec::new(),
                content: None,
                content_truncated: false,
                error_code: None,
            }),
            AiEvent::WebContentIngested,
        ];
        for event in skipped {
            let label = format!("{event:?}");
            let provider =
                MockAiProvider::new(vec![event, AiEvent::Error(AiError::AuthenticationFailed)]);

            let result = classify_credential_test_result(&provider).await;

            assert!(
                matches!(
                    result,
                    TestAiProviderCredentialsResult::AuthenticationFailed
                ),
                "{label} must be skipped"
            );
        }
    }

    #[tokio::test]
    async fn test_confirmation_then_retry_then_auth_failure_cancels_once() {
        let provider = MockAiProvider::new(vec![
            confirmation("r1"),
            retrying(),
            AiEvent::Error(AiError::AuthenticationFailed),
        ]);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(
            result,
            TestAiProviderCredentialsResult::AuthenticationFailed
        ));
        assert_eq!(
            provider.resolved(),
            vec![(
                "r1".to_string(),
                ssh_manager_core::ai::ConfirmationOutcome::Cancelled
            )]
        );
    }

    #[tokio::test]
    async fn test_skipped_events_count_against_the_bound() {
        let mut events: Vec<AiEvent> = (0..MAX_CREDENTIAL_TEST_EVENTS)
            .map(|_| retrying())
            .collect();
        events.push(AiEvent::Error(AiError::AuthenticationFailed));
        let provider = MockAiProvider::new(events);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(result, TestAiProviderCredentialsResult::Valid));
    }

    #[tokio::test]
    async fn test_auth_failure_yields_authentication_failed() {
        let provider = MockAiProvider::new(vec![AiEvent::Error(AiError::AuthenticationFailed)]);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(
            result,
            TestAiProviderCredentialsResult::AuthenticationFailed
        ));
    }

    #[tokio::test]
    async fn test_network_error_yields_unreachable() {
        let provider = MockAiProvider::new(vec![AiEvent::Error(AiError::NetworkError(
            "connection refused".to_string(),
        ))]);

        let result = classify_credential_test_result(&provider).await;

        match result {
            TestAiProviderCredentialsResult::Unreachable { message, code } => {
                assert!(message.contains("connection refused"));
                assert_eq!(code, Some("AI_NETWORK_ERROR"));
            }
            other => panic!("erwartet: Unreachable, war: {other:?}"),
        }
    }

    /// Test 5 (Spec 0069, Teil A4/BL-0153): `RateLimited`, `ModelNotFound`,
    /// `LocalProviderUnreachable` müssen als `Unreachable` mit dem
    /// jeweiligen Code ankommen — *Gegenbeweis:* vor diesem Schritt hatte
    /// `Unreachable` gar kein `code`-Feld.
    #[tokio::test]
    async fn test_unreachable_carries_the_specific_ai_error_code() {
        for (err, expected_code) in [
            (AiError::RateLimited, "AI_RATE_LIMITED"),
            (
                AiError::ModelNotFound("x".to_string()),
                "AI_MODEL_NOT_FOUND",
            ),
            (
                AiError::LocalProviderUnreachable("x".to_string()),
                "AI_LOCAL_PROVIDER_UNREACHABLE",
            ),
        ] {
            let provider = MockAiProvider::new(vec![AiEvent::Error(err)]);
            let result = classify_credential_test_result(&provider).await;
            match result {
                TestAiProviderCredentialsResult::Unreachable { code, .. } => {
                    assert_eq!(code, Some(expected_code));
                }
                other => panic!("erwartet: Unreachable, war: {other:?}"),
            }
        }
    }

    /// Spec 0006, Abschnitt 6 / `app_logic::error::map_http_status`s eigener
    /// Design-Kommentar: ein falscher Modellname landet nicht in einem
    /// eigenen Fall, sondern kollabiert auf `ProviderUnavailable` — dieser
    /// Test hält fest, dass das hier bewusst ebenfalls als `Unreachable`
    /// gilt (s. Doc-Kommentar auf `TestAiProviderCredentialsResult`), nicht
    /// als `AuthenticationFailed`.
    #[tokio::test]
    async fn test_provider_unavailable_yields_unreachable_not_auth_failed() {
        let provider = MockAiProvider::new(vec![AiEvent::Error(AiError::ProviderUnavailable(
            "HTTP 404: model not found".to_string(),
        ))]);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(
            result,
            TestAiProviderCredentialsResult::Unreachable { .. }
        ));
    }

    #[tokio::test]
    async fn test_empty_event_stream_yields_valid() {
        // Spec-Reviewer-Fund wäre denkbar: kein Event überhaupt (Stream
        // endet sofort) sollte nicht als Erfolg fehlinterpretiert werden
        // wie ein "es kam wenigstens etwas zurück"-Fall — dokumentiert das
        // aktuelle Verhalten (fällt auf `Valid` zurück, `_`-Arm) explizit,
        // statt es unbeobachtet zu lassen. In der Praxis unwahrscheinlich
        // (jeder reale `AiProvider` liefert entweder ein Event oder einen
        // `Error`), aber MockAiProvider mit leerem Vec macht genau das
        // reproduzierbar.
        let provider = MockAiProvider::new(vec![]);

        let result = classify_credential_test_result(&provider).await;

        assert!(matches!(result, TestAiProviderCredentialsResult::Valid));
    }
}

/// Spec 0025, Abschnitt 4: ruft den beim Provider hinterlegten
/// Attestierungs-Endpunkt ab und liefert die **rohe** Antwort unverändert
/// — anders als `discover_models` erst nach dem Speichern nutzbar
/// (`provider_id` statt Formulardaten), da der Endpunkt laut Spec "beim
/// Speichern und auf Wunsch erneut" abgerufen wird, nicht während der
/// Eingabe.
#[tauri::command]
pub async fn fetch_attestation_info(
    state: State<'_, AppState>,
    provider_id: ProviderId,
) -> CommandResult<String> {
    let existing = state
        .ai_provider_store
        .get(&provider_id)
        .await
        .store_err()?;
    // Issue #1637: an extension config has no attestation endpoint.
    if existing.provider_type == ssh_manager_core::ai::ProviderType::Extension {
        return Err(CommandError::with_code(
            "Kein Attestierungs-Endpunkt für diesen Provider konfiguriert",
            "AI_ATTESTATION_UNAVAILABLE",
        ));
    }
    let url = existing
        .attestation_url
        .ok_or("Kein Attestierungs-Endpunkt für diesen Provider konfiguriert")
        .or_code("AI_ATTESTATION_UNAVAILABLE")?;
    let info = ai_providers::fetch_attestation_info(&url)
        .await
        .map_err(CommandError::from)?;
    Ok(info)
}

/// Kein eigener `get_active`-Query in `SqliteAiProviderStore` (s. dortige
/// API) — bei der zu erwartenden geringen Providerzahl reicht ein Filter
/// über `list()`, ein zusätzlicher SQL-Pfad nur für diesen einen Aufrufer
/// wäre unnötige API-Fläche.
pub(super) async fn active_ai_provider_config(state: &AppState) -> CommandResult<AiProviderConfig> {
    pick_active_provider(state.ai_provider_store.list().await.store_err()?)
}

/// Reine Auswahl-Logik aus `active_ai_provider_config` herausgezogen (wie
/// `missing_required_base_url`/`map_connect_result` an anderer Stelle in
/// dieser Datei), damit sich der "kein aktiver Provider"-Fehlerfall ohne
/// eine vollständige `AppState` (u. a. `ProfileStore`, `CredentialStore`,
/// `HostKeyStore`, ...) testen lässt.
///
/// Spec 0069, Teil A4: Code statt eines rohen, hart-deutschen Strings —
/// die englische UI zeigte diesen Text vorher unübersetzt an (§1 der Spec,
/// Zeile "Kein aktiver KI-Provider beim Verbinden").
fn pick_active_provider(configs: Vec<AiProviderConfig>) -> CommandResult<AiProviderConfig> {
    configs.into_iter().find(|c| c.is_active).ok_or_else(|| {
        CommandError::with_code(
            "kein aktiver AI-Provider konfiguriert — bitte zuerst in den Einstellungen einrichten",
            "AI_NO_ACTIVE_PROVIDER",
        )
    })
}

#[cfg(test)]
mod pick_active_provider_tests {
    use super::*;
    use ssh_manager_core::profiles::CredentialRef;

    /// Test 9 (Spec 0069, Teil A4): kein aktiver Provider → Code
    /// `AI_NO_ACTIVE_PROVIDER`. *Gegenbeweis:* vor diesem Schritt lieferte
    /// dieser Zweig einen `CommandError` ohne `code` (über den blanket
    /// `From<E: Display>`).
    #[test]
    fn test_no_active_provider_yields_ai_no_active_provider_code() {
        let err = pick_active_provider(Vec::new()).expect_err("keine Configs → Fehler erwartet");
        assert_eq!(err.code, Some("AI_NO_ACTIVE_PROVIDER"));
    }

    #[test]
    fn test_no_provider_is_active_yields_ai_no_active_provider_code() {
        let inactive = test_ai_provider_config(false);
        let err = pick_active_provider(vec![inactive])
            .expect_err("keine aktive Config → Fehler erwartet");
        assert_eq!(err.code, Some("AI_NO_ACTIVE_PROVIDER"));
    }

    #[test]
    fn test_active_provider_among_several_is_returned() {
        let active = test_ai_provider_config(true);
        let id = active.id;
        let configs = vec![
            test_ai_provider_config(false),
            active,
            test_ai_provider_config(false),
        ];
        let picked = pick_active_provider(configs).expect("aktive Config vorhanden");
        assert_eq!(picked.id, id);
    }

    fn test_ai_provider_config(is_active: bool) -> AiProviderConfig {
        let now = chrono::Utc::now();
        AiProviderConfig {
            id: ProviderId::new(),
            display_name: "test".to_string(),
            provider_type: ssh_manager_core::ai::ProviderType::Anthropic,
            base_url: None,
            model: "claude-test".to_string(),
            credential_ref: Some(CredentialRef::new("test:ai")),
            is_active,
            supports_native_tool_calling: true,
            extra_headers: Vec::new(),
            max_tokens_override: None,
            web_research_enabled: true,
            attestation_url: None,
            extension_kind: None,
            extension_settings: None,
            created_at: now,
            updated_at: now,
        }
    }
}

#[cfg(test)]
mod extension_kind_tests {
    use super::*;
    use app_logic::ai_provider_kind::{
        AiProviderBuildInput, AiProviderKind, AiProviderKindRegistry,
    };
    use ssh_manager_core::ai::{AiProvider, ProviderType};
    use std::sync::Arc;

    struct Kind;
    impl AiProviderKind for Kind {
        fn id(&self) -> &str {
            "acme"
        }
        fn needs_credential(&self) -> bool {
            false
        }
        fn validate_settings(&self, _: &serde_json::Value) -> Result<(), String> {
            Ok(())
        }
        fn build(&self, _: AiProviderBuildInput<'_>) -> Result<Box<dyn AiProvider>, String> {
            Err("unused".into())
        }
    }

    fn input() -> AiProviderConfigInput {
        AiProviderConfigInput {
            provider_type: ProviderType::Extension,
            display_name: "A".into(),
            base_url: None,
            model: "m".into(),
            supports_native_tool_calling: true,
            api_key: String::new(),
            extra_headers: Vec::new(),
            attestation_url: None,
            max_tokens_override: None,
            web_research_enabled: true,
            extension_kind: Some("acme".into()),
            extension_settings: Some(serde_json::json!({})),
        }
    }

    #[tokio::test]
    async fn test_kind_without_test_answers_not_supported() {
        let kinds = AiProviderKindRegistry::new(vec![Arc::new(Kind)]).unwrap();
        let err = test_extension_credentials(&kinds, &input(), None)
            .await
            .unwrap_err();
        assert_eq!(err.code, Some("AI_PROVIDER_TEST_UNSUPPORTED"));
    }

    #[tokio::test]
    async fn test_unregistered_kind_is_rejected() {
        let err = test_extension_credentials(&AiProviderKindRegistry::default(), &input(), None)
            .await
            .unwrap_err();
        assert_eq!(err.code, Some("AI_PROVIDER_KIND_UNKNOWN"));
    }

    #[test]
    fn test_model_discovery_is_never_supported_for_extension() {
        assert!(!model_discovery_supported(ProviderType::Extension));
        assert!(model_discovery_supported(ProviderType::OpenAi));
    }
}
