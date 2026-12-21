//! Baut die konkrete `crates/ai-providers`-Implementierung für eine
//! gespeicherte `AiProviderConfig` (Spec 0007, Abschnitt 8).

use std::sync::Arc;

use crate::ai_provider_decorator::{apply_decorators, AiProviderDecorator, AiProviderInfo};
use crate::ai_provider_kind::{
    AiProviderBuildInput, AiProviderBuildPurpose, AiProviderKindRegistry,
};
use ai_providers::{
    provider_identity_key, AnthropicProvider, OpenAiCompatibleProvider, OpenAiResponsesProvider,
    ProviderBudgetGuard, RateLimitRegistry,
};
use persistence_sqlite::AiProviderConfig;
use secrecy::{ExposeSecret, SecretString};
use ssh_manager_core::ai::{AiProvider, ProviderType};
use ssh_manager_core::profiles::{CredentialError, CredentialStore};

/// Base URL used for OpenAI-compatible providers when none is configured.
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
/// Base URL used for Anthropic providers when none is configured.
pub const DEFAULT_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";

/// Endpoint when no base URL is set: Anthropic's own, else official OpenAI (Spec 0072, B1).
pub fn default_base_url(provider_type: ProviderType) -> &'static str {
    match provider_type {
        ProviderType::Anthropic => DEFAULT_ANTHROPIC_BASE_URL,
        _ => DEFAULT_OPENAI_BASE_URL,
    }
}

/// The official OpenAI API: provider type `openai` without a base URL or
/// with the default one (ADR 0124). Only this combination uses the
/// Responses API; custom endpoints, generic compatible endpoints and Ollama
/// keep the Chat Completions request unchanged.
pub fn is_official_openai(provider_type: ProviderType, base_url: Option<&str>) -> bool {
    provider_type == ProviderType::OpenAi
        && base_url.is_none_or(|url| url.trim().trim_end_matches('/') == DEFAULT_OPENAI_BASE_URL)
}

/// Builds a provider of a built-in type; `ProviderType::Extension` is not
/// built here (see [`build_ai_provider_from_config`]).
///
/// `base_url` ist in der Persistenz nur für `generic_openai_compatible`/
/// `ollama` als Pflichtfeld vorgesehen (Spec 0007, Abschnitt 8.3); für
/// `openai`/`anthropic` fällt diese Funktion auf den offiziellen
/// Standard-Endpoint zurück, falls trotzdem einer hinterlegt wurde, wird er
/// respektiert (deckt z. B. einen unternehmensinternen Azure-/Proxy-
/// Endpoint ab, ohne dass die Spec das explizit vorsehen musste).
///
/// Spec 0061: gibt zusätzlich den (ggf. mit anderen Aufrufern über
/// `registry` geteilten) [`ProviderBudgetGuard`] dieser Provider-Identität
/// zurück — der einzige Konstruktions-Trichter (Spec 0022, Abschnitt 3:
/// "der Provider-API-Key wird beim Aufbau der `AiProvider`-Instanz
/// einmalig gelesen") ist auch der einzige Ort, an dem `base_url`/`model`/
/// der entschärfte `api_key` gleichzeitig vorliegen, um
/// [`provider_identity_key`] zu bilden, BEVOR der Key als reiner `String`
/// im Provider verschwindet.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub fn build_ai_provider(
    registry: &RateLimitRegistry,
    provider_type: ProviderType,
    base_url: Option<&str>,
    model: &str,
    api_key: SecretString,
    supports_native_tool_calling: bool,
    // Spec 0025, Abschnitt 3 — nur für die OpenAI-kompatible Familie
    // (`OpenAiCompatibleProvider`); `AnthropicProvider` braucht wegen des
    // abweichenden Request-Formats eine eigene Erweiterung, falls das
    // später gewünscht wird (nicht Teil dieser Spec).
    extra_headers: Vec<(String, String)>,
    // Spec 0065, Teil 4: „Automatisch" (`None`) bei beiden Familien —
    // reicht unverändert an den jeweiligen Provider-Konstruktor durch, s.
    // dortigen `max_tokens_override`-Doc-Kommentar zur Rangfolge gegenüber
    // `SessionContext::max_tokens_hint`.
    max_tokens_override: Option<u32>,
    // Issue #162: serverseitige Web-Recherche — wirkt nur bei Providern
    // mit serverseitigen Web-Werkzeugen (Anthropic, offizielles OpenAI über
    // die Responses API, ADR 0127). Die OpenAI-kompatible Familie bekommt
    // nie ein Web-Werkzeug: ob ein beliebiger kompatibler Endpunkt eines
    // kennt, lässt sich nicht sicher feststellen (ADR 0117).
    web_research_enabled: bool,
) -> (Box<dyn AiProvider>, Arc<ProviderBudgetGuard>) {
    let api_key = api_key.expose_secret().to_string();
    let resolved_base_url = base_url.unwrap_or_else(|| default_base_url(provider_type));
    let budget = registry.guard_for(&provider_identity_key(resolved_base_url, model, &api_key));
    let provider: Box<dyn AiProvider> = match provider_type {
        ProviderType::Anthropic => Box::new(
            AnthropicProvider::new(
                resolved_base_url,
                model,
                api_key,
                supports_native_tool_calling,
                budget.clone(),
                max_tokens_override,
            )
            .with_web_research(web_research_enabled),
        ),
        // Issue #1637: an extension config is built through its kind
        // (`build_ai_provider_from_config`), never here. Reaching this arm is
        // a programming error: answer with a provider that fails every
        // request instead of talking to a default endpoint with the key.
        ProviderType::Extension => Box::new(RefusingProvider),
        ProviderType::OpenAi | ProviderType::GenericOpenAiCompatible | ProviderType::Ollama => {
            if is_official_openai(provider_type, base_url) {
                // Issue #168: only the official provider has the Responses
                // `web_search` tool; compatible endpoints never get one.
                Box::new(
                    OpenAiResponsesProvider::new(
                        resolved_base_url,
                        model,
                        api_key,
                        supports_native_tool_calling,
                        extra_headers,
                        max_tokens_override,
                    )
                    .with_web_research(web_research_enabled),
                )
            } else {
                Box::new(OpenAiCompatibleProvider::new(
                    resolved_base_url,
                    model,
                    api_key,
                    supports_native_tool_calling,
                    extra_headers,
                    registry.stream_options_rejections(),
                    max_tokens_override,
                ))
            }
        }
    };
    (provider, budget)
}

/// Fails every request; see the `ProviderType::Extension` arm of
/// [`build_ai_provider`].
struct RefusingProvider;

impl AiProvider for RefusingProvider {
    fn send(
        &self,
        _context: ssh_manager_core::ai::RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = ssh_manager_core::ai::AiEvent> + Send>> {
        Box::pin(futures::stream::once(async {
            ssh_manager_core::ai::AiEvent::Error(ssh_manager_core::ai::AiError::InvalidResponse(
                "an extension provider must be built through its kind".to_string(),
            ))
        }))
    }
}

/// Issue #1246: passes a built provider through the registered decorators
/// (registration order). No decorator: the provider is returned unchanged.
/// Only type, endpoint (`base_url`, or the per-type default when `None`) and
/// model reach a decorator, never the key or extra headers.
pub fn decorate_provider(
    decorators: &[Arc<dyn AiProviderDecorator>],
    provider_type: ProviderType,
    base_url: Option<&str>,
    model: &str,
    provider: Box<dyn AiProvider>,
) -> Box<dyn AiProvider> {
    if decorators.is_empty() {
        return provider;
    }
    let info = AiProviderInfo {
        provider_type,
        base_url: base_url
            .unwrap_or_else(|| default_base_url(provider_type))
            .to_string(),
        model: model.to_string(),
    };
    apply_decorators(decorators, &info, provider)
}

/// Why a provider could not be built from a stored config.
#[derive(Debug)]
pub enum AiProviderBuildError {
    Credential(CredentialError),
    /// Issue #1637: the config names an extension kind this installation
    /// does not register (or the config has no kind at all).
    UnknownKind(String),
    /// Issue #1637: the kind refused to build; the kind's own message.
    Kind {
        kind: String,
        message: String,
    },
}

impl std::fmt::Display for AiProviderBuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Credential(e) => write!(f, "{e}"),
            Self::UnknownKind(kind) => write!(
                f,
                "The AI provider kind '{kind}' is not available in this installation"
            ),
            Self::Kind { kind, message } => {
                write!(f, "The AI provider kind '{kind}' failed: {message}")
            }
        }
    }
}

impl std::error::Error for AiProviderBuildError {}

/// The command error of a failed build: the credential error as before, an
/// unknown kind and a failing kind with their own codes.
pub fn build_error_to_command(err: AiProviderBuildError) -> crate::error::CommandError {
    match err {
        AiProviderBuildError::Credential(e) => crate::error::secret_store_error(e),
        AiProviderBuildError::UnknownKind(_) => crate::error::CommandError::with_code(
            err.to_string(),
            crate::ai_provider_management::AI_PROVIDER_KIND_UNKNOWN,
        ),
        AiProviderBuildError::Kind { .. } => {
            crate::error::CommandError::with_code(err.to_string(), "AI_PROVIDER_BUILD_FAILED")
        }
    }
}

impl From<CredentialError> for AiProviderBuildError {
    fn from(e: CredentialError) -> Self {
        Self::Credential(e)
    }
}

/// Issue #1637: the budget identity of an extension config is the kind id
/// (as endpoint), the model and a hash of the credential and the settings
/// JSON: two configs of one kind share a budget exactly when they would talk
/// to the same account, settings and model; changing either starts afresh.
fn extension_budget_key(
    kind: &str,
    model: &str,
    credential: Option<&SecretString>,
    settings: &serde_json::Value,
) -> String {
    let material = format!(
        "{}\0{}",
        credential.map_or("", |c| c.expose_secret()),
        settings
    );
    provider_identity_key(&format!("extension:{kind}"), model, &material)
}

/// The id of the kind a config names; `None` for a built-in config.
fn extension_kind_of(config: &AiProviderConfig) -> Option<&str> {
    (config.provider_type == ProviderType::Extension)
        .then(|| config.extension_kind.as_deref().unwrap_or(""))
}

/// Whether a credential has to be read for `config`. A built-in config
/// always needs one; an extension config only when its kind says so. An
/// unregistered kind needs none: the build fails before any read.
fn credential_needed(kinds: &AiProviderKindRegistry, config: &AiProviderConfig) -> bool {
    match extension_kind_of(config) {
        None => true,
        Some(kind) => kinds.get(kind).is_some_and(|k| k.needs_credential()),
    }
}

/// Builds the provider of an extension config through its kind (no fallback
/// to another provider) and the matching budget guard.
fn build_extension_provider(
    registry: &RateLimitRegistry,
    kinds: &AiProviderKindRegistry,
    config: &AiProviderConfig,
    credential: Option<SecretString>,
    purpose: AiProviderBuildPurpose,
) -> Result<(Box<dyn AiProvider>, Arc<ProviderBudgetGuard>), AiProviderBuildError> {
    let kind_id = extension_kind_of(config).unwrap_or("");
    let kind = kinds
        .get(kind_id)
        .ok_or_else(|| AiProviderBuildError::UnknownKind(kind_id.to_string()))?;
    let settings = config
        .extension_settings
        .clone()
        .unwrap_or(serde_json::Value::Null);
    let budget = registry.guard_for(&extension_budget_key(
        kind_id,
        &config.model,
        credential.as_ref(),
        &settings,
    ));
    let provider = kind
        .build(AiProviderBuildInput {
            settings: &settings,
            model: &config.model,
            credential,
            purpose,
            supports_native_tool_calling: config.supports_native_tool_calling,
            max_tokens_override: config.max_tokens_override,
        })
        .map_err(|message| AiProviderBuildError::Kind {
            kind: kind_id.to_string(),
            message,
        })?;
    Ok((provider, budget))
}

/// The "endpoint" a decorator sees for a config: the effective base URL, or
/// `extension:<kind>` for an extension config.
fn decorator_endpoint(config: &AiProviderConfig) -> Option<String> {
    extension_kind_of(config)
        .map(|k| format!("extension:{k}"))
        .or_else(|| config.base_url.clone())
}

/// Builds the provider of `config` from an already read `credential` (built-in
/// type or extension kind) and passes it through the decorators.
fn build_from_credential(
    registry: &RateLimitRegistry,
    kinds: &AiProviderKindRegistry,
    config: &AiProviderConfig,
    credential: Option<SecretString>,
    web_research_enabled: bool,
    purpose: AiProviderBuildPurpose,
    decorators: &[Arc<dyn AiProviderDecorator>],
) -> Result<(Box<dyn AiProvider>, Arc<ProviderBudgetGuard>), AiProviderBuildError> {
    let (provider, budget) = if config.provider_type == ProviderType::Extension {
        build_extension_provider(registry, kinds, config, credential, purpose)?
    } else {
        let api_key = credential.ok_or_else(|| {
            AiProviderBuildError::Credential(CredentialError::Backend(
                "no credential reference stored for this provider".to_string(),
            ))
        })?;
        build_ai_provider(
            registry,
            config.provider_type,
            config.base_url.as_deref(),
            &config.model,
            api_key,
            config.supports_native_tool_calling,
            config.extra_headers.clone(),
            config.max_tokens_override,
            web_research_enabled,
        )
    };
    let provider = decorate_provider(
        decorators,
        config.provider_type,
        decorator_endpoint(config).as_deref(),
        &config.model,
        provider,
    );
    Ok((provider, budget))
}

/// Issue #249: der eine Pfad „API-Key aus dem `CredentialStore` lesen und
/// den Provider bauen“ für `connect()`, die Notiz-Kürzung und die Zweitmeinung. Der Key wird
/// hier genau einmal gelesen (Spec 0022, Abschnitt 3); der gebaute Provider
/// hat strukturell keinen Zugriff auf den Store, `send()` liest also nie
/// erneut. Die Anzahl der Store-Lesevorgänge ist damit eine Eigenschaft
/// dieser Funktion und wird dort getestet.
///
/// Issue #1637: a credential is read only when one is needed (always for the
/// built-in kinds, for an extension config when its kind says so); an
/// extension config is built through its registered kind.
pub fn build_ai_provider_from_config(
    registry: &RateLimitRegistry,
    kinds: &AiProviderKindRegistry,
    credential_store: &dyn CredentialStore,
    config: &AiProviderConfig,
    web_research_enabled: bool,
    purpose: AiProviderBuildPurpose,
    decorators: &[Arc<dyn AiProviderDecorator>],
) -> Result<(Box<dyn AiProvider>, Arc<ProviderBudgetGuard>), AiProviderBuildError> {
    let credential = match (&config.credential_ref, credential_needed(kinds, config)) {
        (Some(r), true) => Some(credential_store.get(r)?),
        _ => None,
    };
    build_from_credential(
        registry,
        kinds,
        config,
        credential,
        web_research_enabled,
        purpose,
        decorators,
    )
}

/// [`build_ai_provider_from_config`] for async callers: the key is read on
/// the blocking pool (issue #898), then the provider is built as before.
pub async fn build_ai_provider_from_config_async(
    registry: &RateLimitRegistry,
    kinds: &AiProviderKindRegistry,
    credential_store: Arc<dyn CredentialStore + Send + Sync>,
    config: &AiProviderConfig,
    web_research_enabled: bool,
    purpose: AiProviderBuildPurpose,
    decorators: &[Arc<dyn AiProviderDecorator>],
) -> Result<(Box<dyn AiProvider>, Arc<ProviderBudgetGuard>), AiProviderBuildError> {
    let credential = match (&config.credential_ref, credential_needed(kinds, config)) {
        (Some(r), true) => {
            let credential_ref = r.clone();
            Some(
                persistence_sqlite::runtime_bridge::spawn_blocking_io(move || {
                    credential_store.get(&credential_ref)
                })
                .await?,
            )
        }
        _ => None,
    };
    build_from_credential(
        registry,
        kinds,
        config,
        credential,
        web_research_enabled,
        purpose,
        decorators,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_official_openai_endpoint_uses_the_responses_api() {
        use ssh_manager_core::ai::ProviderType as P;
        assert!(is_official_openai(P::OpenAi, None));
        assert!(is_official_openai(P::OpenAi, Some(DEFAULT_OPENAI_BASE_URL)));
        assert!(is_official_openai(
            P::OpenAi,
            Some("https://api.openai.com/v1/")
        ));
        // Custom base URL (proxy), generic compatible endpoints and Ollama
        // stay on Chat Completions, even with the official URL.
        assert!(!is_official_openai(
            P::OpenAi,
            Some("https://proxy.example.com/v1")
        ));
        assert!(!is_official_openai(P::GenericOpenAiCompatible, None));
        assert!(!is_official_openai(
            P::GenericOpenAiCompatible,
            Some(DEFAULT_OPENAI_BASE_URL)
        ));
        assert!(!is_official_openai(
            P::Ollama,
            Some("http://localhost:11434/v1")
        ));
        assert!(!is_official_openai(P::Anthropic, None));
    }

    use ssh_manager_core::ai::SessionContext;
    use ssh_manager_core::profiles::CredentialRef;

    use super::*;
    use crate::test_support::InMemoryCredentialStore;

    fn empty_context() -> SessionContext {
        SessionContext {
            system_context: String::new(),
            history: Vec::new(),
            available_actions: Vec::new(),
            max_tokens_hint: None,
        }
    }

    fn test_config(credential_ref: CredentialRef) -> AiProviderConfig {
        let now = chrono::Utc::now();
        AiProviderConfig {
            id: ssh_manager_core::ai::ProviderId::new(),
            provider_type: ProviderType::OpenAi,
            display_name: "Test".to_string(),
            base_url: None,
            model: "gpt-4o".to_string(),
            supports_native_tool_calling: true,
            credential_ref: Some(credential_ref),
            is_active: true,
            extra_headers: Vec::new(),
            attestation_url: None,
            max_tokens_override: None,
            web_research_enabled: false,
            extension_kind: None,
            extension_settings: None,
            created_at: now,
            updated_at: now,
        }
    }

    /// Issue #1637: the budget identity covers the credential and the
    /// settings; changing either gives a fresh budget.
    #[test]
    fn test_extension_budget_key_depends_on_credential_and_settings() {
        let a = SecretString::from("key-a".to_string());
        let b = SecretString::from("key-b".to_string());
        let s1 = serde_json::json!({"region": "eu"});
        let s2 = serde_json::json!({"region": "us"});
        let base = extension_budget_key("acme", "m", Some(&a), &s1);
        assert_eq!(base, extension_budget_key("acme", "m", Some(&a), &s1));
        assert_ne!(base, extension_budget_key("acme", "m", Some(&b), &s1));
        assert_ne!(base, extension_budget_key("acme", "m", Some(&a), &s2));
        assert_ne!(base, extension_budget_key("acme", "m", None, &s1));
        assert_ne!(
            extension_budget_key("acme", "m", None, &s1),
            extension_budget_key("acme", "m", None, &s2)
        );
    }

    /// Spec 0022, Abschnitt 3, erster Punkt (Issue #249): der Provider-API-
    /// Key wird beim Aufbau der `AiProvider`-Instanz **einmalig** aus dem
    /// `CredentialStore` gelesen. Der Test geht über den Produktionspfad
    /// (`build_ai_provider_from_config`, den `connect()` und die Notiz-
    /// Kürzung nutzen) und zählt die Store-Zugriffe über mehrere `send()`-
    /// Aufrufe hinweg. Gegenprobe: liest der Helper den Store zweimal (oder
    /// bei jedem Aufruf), schlägt die Zählung fehl.
    #[test]
    fn test_provider_api_key_read_once_regardless_of_send_call_count() {
        let credential_ref = CredentialRef::new("ai-provider:test");
        let store = InMemoryCredentialStore::new().with_secret(&credential_ref, "sk-test-key");
        let config = test_config(credential_ref);

        let registry = RateLimitRegistry::new();
        let (provider, _budget) = build_ai_provider_from_config(
            &registry,
            &AiProviderKindRegistry::default(),
            &store,
            &config,
            false,
            AiProviderBuildPurpose::Chat,
            &[],
        )
        .expect("Key muss auflösbar sein");
        assert_eq!(store.get_calls(), 1);

        for _ in 0..5 {
            let _ = provider.send(ssh_manager_core::ai::RedactedContext::for_tests(
                empty_context(),
            ));
        }

        assert_eq!(
            store.get_calls(),
            1,
            "der Provider-API-Key darf über mehrere send()-Aufrufe hinweg nicht erneut aus dem CredentialStore gelesen werden"
        );
    }

    /// Spec 0007, 8.3: a contributed kind receives the config's native tool
    /// calling flag and max-tokens override unchanged; the dialog offers both
    /// controls for such kinds because of this.
    #[test]
    fn test_extension_kind_receives_tool_calling_flag_and_max_tokens() {
        use std::sync::Mutex;

        type Seen = Option<(bool, Option<u32>)>;
        struct Capture(Arc<Mutex<Seen>>);
        impl crate::ai_provider_kind::AiProviderKind for Capture {
            fn id(&self) -> &str {
                "acme"
            }
            fn needs_credential(&self) -> bool {
                false
            }
            fn validate_settings(&self, _: &serde_json::Value) -> Result<(), String> {
                Ok(())
            }
            fn build(
                &self,
                input: AiProviderBuildInput<'_>,
            ) -> Result<Box<dyn AiProvider>, String> {
                *self.0.lock().unwrap() = Some((
                    input.supports_native_tool_calling,
                    input.max_tokens_override,
                ));
                Ok(Box::new(RefusingProvider))
            }
        }

        let seen = Arc::new(Mutex::new(None));
        let kinds = AiProviderKindRegistry::new(vec![Arc::new(Capture(seen.clone()))]).unwrap();
        let mut config = test_config(CredentialRef::new("unused"));
        config.provider_type = ProviderType::Extension;
        config.extension_kind = Some("acme".to_string());
        config.credential_ref = None;
        config.supports_native_tool_calling = false;
        config.max_tokens_override = Some(2048);

        let result = build_ai_provider_from_config(
            &RateLimitRegistry::new(),
            &kinds,
            &InMemoryCredentialStore::new(),
            &config,
            false,
            AiProviderBuildPurpose::Chat,
            &[],
        );
        assert!(result.is_ok());
        assert_eq!(*seen.lock().unwrap(), Some((false, Some(2048))));
    }

    /// Ein fehlender Key ist ein Fehler des Helpers, kein stiller Fallback.
    #[test]
    fn test_build_ai_provider_from_config_fails_without_stored_key() {
        let store = InMemoryCredentialStore::new();
        let config = test_config(CredentialRef::new("ai-provider:missing"));
        let registry = RateLimitRegistry::new();

        let result = build_ai_provider_from_config(
            &registry,
            &AiProviderKindRegistry::default(),
            &store,
            &config,
            false,
            AiProviderBuildPurpose::Chat,
            &[],
        );

        assert!(matches!(
            result,
            Err(AiProviderBuildError::Credential(CredentialError::NotFound(
                _
            )))
        ));
    }

    /// Spec 0061, Abschnitt 2 (die Kern-Entscheidung): zwei Aufrufe mit
    /// identischem Key/Endpunkt/Modell (z. B. Haupt-Provider und
    /// Zweitmeinungs-Provider, wenn ein Nutzer denselben Provider für beide
    /// wählt) müssen sich EIN Budget teilen, nicht zwei unabhängige
    /// bekommen.
    #[test]
    fn test_build_ai_provider_shares_one_budget_for_the_same_identity() {
        let registry = RateLimitRegistry::new();
        let (_provider_a, budget_a) = build_ai_provider(
            &registry,
            ProviderType::Anthropic,
            None,
            "claude-test",
            SecretString::from("sk-same-key".to_string()),
            true,
            Vec::new(),
            None,
            false,
        );
        let (_provider_b, budget_b) = build_ai_provider(
            &registry,
            ProviderType::Anthropic,
            None,
            "claude-test",
            SecretString::from("sk-same-key".to_string()),
            true,
            Vec::new(),
            None,
            false,
        );

        assert!(
            std::sync::Arc::ptr_eq(&budget_a, &budget_b),
            "gleicher Key/Endpunkt/Modell muss denselben Budget-Wächter liefern"
        );
    }

    /// Gegenprobe: ein anderer Key (andere Provider-Identität) bekommt
    /// einen eigenständigen Wächter — sonst würden fremde Accounts
    /// versehentlich ein Budget teilen.
    #[test]
    fn test_build_ai_provider_uses_separate_budgets_for_different_identities() {
        let registry = RateLimitRegistry::new();
        let (_provider_a, budget_a) = build_ai_provider(
            &registry,
            ProviderType::Anthropic,
            None,
            "claude-test",
            SecretString::from("sk-key-one".to_string()),
            true,
            Vec::new(),
            None,
            false,
        );
        let (_provider_b, budget_b) = build_ai_provider(
            &registry,
            ProviderType::Anthropic,
            None,
            "claude-test",
            SecretString::from("sk-key-two".to_string()),
            true,
            Vec::new(),
            None,
            false,
        );

        assert!(
            !std::sync::Arc::ptr_eq(&budget_a, &budget_b),
            "unterschiedliche Keys dürfen sich kein Budget teilen"
        );
    }

    // --- Issue #1246: provider decorators --------------------------------

    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use futures::Stream;
    use ssh_manager_core::ai::{AiEvent, RedactedContext};

    struct Inner {
        web_disabled: Arc<AtomicBool>,
        resolved: Arc<Mutex<Vec<String>>>,
    }
    impl AiProvider for Inner {
        fn send(&self, _c: RedactedContext) -> Pin<Box<dyn Stream<Item = AiEvent> + Send>> {
            Box::pin(futures::stream::empty())
        }
        fn disable_web_research(&self) {
            self.web_disabled.store(true, Ordering::SeqCst);
        }
        fn last_request_id(&self) -> Option<uuid::Uuid> {
            Some(uuid::Uuid::nil())
        }
        fn resolve_confirmation(
            &self,
            request_id: &str,
            _outcome: ssh_manager_core::ai::ConfirmationOutcome,
        ) {
            self.resolved.lock().unwrap().push(request_id.to_string());
        }
    }

    /// Wrapper that forwards everything, as the trait docs demand.
    struct Wrap(Box<dyn AiProvider>);
    impl AiProvider for Wrap {
        fn send(&self, c: RedactedContext) -> Pin<Box<dyn Stream<Item = AiEvent> + Send>> {
            self.0.send(c)
        }
        fn disable_web_research(&self) {
            self.0.disable_web_research();
        }
        fn last_request_id(&self) -> Option<uuid::Uuid> {
            self.0.last_request_id()
        }
        fn resolve_confirmation(
            &self,
            request_id: &str,
            outcome: ssh_manager_core::ai::ConfirmationOutcome,
        ) {
            self.0.resolve_confirmation(request_id, outcome);
        }
    }

    struct Recorder {
        name: &'static str,
        log: Arc<Mutex<Vec<(String, AiProviderInfo)>>>,
    }
    impl AiProviderDecorator for Recorder {
        fn decorate(
            &self,
            info: &AiProviderInfo,
            provider: Box<dyn AiProvider>,
        ) -> Box<dyn AiProvider> {
            self.log
                .lock()
                .unwrap()
                .push((self.name.to_string(), info.clone()));
            Box::new(Wrap(provider))
        }
    }

    fn recorder(
        name: &'static str,
        log: &Arc<Mutex<Vec<(String, AiProviderInfo)>>>,
    ) -> Arc<dyn AiProviderDecorator> {
        Arc::new(Recorder {
            name,
            log: log.clone(),
        })
    }

    #[test]
    fn test_no_decorator_returns_provider_unchanged() {
        let flag = Arc::new(AtomicBool::new(false));
        let provider: Box<dyn AiProvider> = Box::new(Inner {
            web_disabled: flag,
            resolved: Arc::default(),
        });
        let raw = &*provider as *const dyn AiProvider as *const ();
        let out = decorate_provider(&[], ProviderType::OpenAi, None, "m", provider);
        assert_eq!(&*out as *const dyn AiProvider as *const (), raw);
    }

    /// Covers the connect / notes / second-opinion path (all use the async
    /// from-config builder): the decorator wraps and sees no key.
    #[tokio::test]
    async fn test_from_config_async_applies_decorators_in_order_without_key() {
        let credential_ref = CredentialRef::new("ai-provider:deco");
        let store = Arc::new(
            InMemoryCredentialStore::new().with_secret(&credential_ref, "sk-secret-value"),
        );
        let config = test_config(credential_ref);
        let log = Arc::new(Mutex::new(Vec::new()));
        let decorators = vec![recorder("first", &log), recorder("second", &log)];

        let registry = RateLimitRegistry::new();
        let _ = build_ai_provider_from_config_async(
            &registry,
            &AiProviderKindRegistry::default(),
            store,
            &config,
            false,
            AiProviderBuildPurpose::Chat,
            &decorators,
        )
        .await
        .expect("key resolvable");

        let log = log.lock().unwrap();
        let names: Vec<_> = log.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["first", "second"]);
        assert_eq!(log[0].1.model, "gpt-4o");
        assert_eq!(log[0].1.base_url, DEFAULT_OPENAI_BASE_URL);
        assert!(!format!("{:?}", log[0].1).contains("sk-secret-value"));
    }

    #[test]
    fn test_from_config_sync_applies_decorator() {
        let credential_ref = CredentialRef::new("ai-provider:deco2");
        let store = InMemoryCredentialStore::new().with_secret(&credential_ref, "sk-x");
        let config = test_config(credential_ref);
        let log = Arc::new(Mutex::new(Vec::new()));
        let registry = RateLimitRegistry::new();
        let _ = build_ai_provider_from_config(
            &registry,
            &AiProviderKindRegistry::default(),
            &store,
            &config,
            false,
            AiProviderBuildPurpose::Chat,
            &[recorder("only", &log)],
        )
        .unwrap();
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    /// Credential-test path: `decorate_provider` on a directly built provider.
    #[test]
    fn test_decorate_provider_for_credential_test_path() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let registry = RateLimitRegistry::new();
        let (provider, _b) = build_ai_provider(
            &registry,
            ProviderType::Anthropic,
            None,
            "claude-x",
            SecretString::from("sk-y"),
            true,
            Vec::new(),
            None,
            false,
        );
        let _ = decorate_provider(
            &[recorder("cred", &log)],
            ProviderType::Anthropic,
            None,
            "claude-x",
            provider,
        );
        let log = log.lock().unwrap();
        assert_eq!(log[0].1.base_url, DEFAULT_ANTHROPIC_BASE_URL);
        assert_eq!(log[0].1.provider_type, ProviderType::Anthropic);
    }

    #[test]
    fn test_forwarding_wrapper_keeps_web_research_and_request_id() {
        let flag = Arc::new(AtomicBool::new(false));
        let resolved = Arc::new(Mutex::new(Vec::new()));
        let inner: Box<dyn AiProvider> = Box::new(Inner {
            web_disabled: flag.clone(),
            resolved: resolved.clone(),
        });
        let log = Arc::new(Mutex::new(Vec::new()));
        let out = decorate_provider(
            &[recorder("w", &log)],
            ProviderType::OpenAi,
            None,
            "m",
            inner,
        );
        out.disable_web_research();
        assert!(flag.load(Ordering::SeqCst));
        assert_eq!(out.last_request_id(), Some(uuid::Uuid::nil()));
        out.resolve_confirmation("req", ssh_manager_core::ai::ConfirmationOutcome::Cancelled);
        assert_eq!(*resolved.lock().unwrap(), vec!["req".to_string()]);
    }
}
