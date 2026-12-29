//! Extension point: AI provider kinds contributed by the embedding
//! application (issue #1637, Spec 0006, Spec 0038 section 2).
//!
//! An integration registers [`AiProviderKind`]s through
//! `app_shell::Wiring::ai_provider_kinds`. A config of provider type
//! `extension` names one kind by id and carries the kind's settings (JSON);
//! connecting, notes, the risk second opinion and the credential test build
//! the provider through the kind. Community registers none.
//!
//! A kind only builds an `AiProvider`. It cannot reach the filter engine, the
//! confirmation path or redaction: the provider receives the `RedactedContext`
//! like every other provider, and an action it proposes goes through the
//! normal confirmation flow. **Settings are not secret storage**: they are
//! stored as plain JSON in the database, are part of backups and are returned
//! to the frontend; a secret belongs in the credential.

use std::collections::HashSet;
use std::sync::Arc;

use secrecy::SecretString;
use ssh_manager_core::ai::AiProvider;

/// Why a provider is being built (the factory's call sites).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiProviderBuildPurpose {
    /// The chat session of a connect.
    Chat,
    /// A note side call (shrink suggestion).
    Notes,
    /// The risk second opinion / injection check.
    SecondOpinion,
    /// The "test connection" button.
    CredentialTest,
}

/// Everything a kind gets to build a provider.
#[derive(Debug)]
pub struct AiProviderBuildInput<'a> {
    /// The settings that passed [`AiProviderKind::validate_settings`].
    pub settings: &'a serde_json::Value,
    pub model: &'a str,
    /// Read from the credential store only when the kind
    /// [needs one](AiProviderKind::needs_credential).
    pub credential: Option<SecretString>,
    pub purpose: AiProviderBuildPurpose,
    /// The config's flag. When `false`, wrap a text-only provider in
    /// `ai_providers::TextActionFallback` to get the shared text-action
    /// fallback.
    pub supports_native_tool_calling: bool,
    /// Overrides the provider's default output token limit, if set.
    pub max_tokens_override: Option<u32>,
}

/// Result of [`AiProviderKind::test`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiProviderKindTestOutcome {
    Valid,
    AuthenticationFailed,
    Unreachable(String),
    /// The default: the kind has no connection test.
    NotSupported,
}

/// One AI provider kind of the embedding application.
pub trait AiProviderKind: Send + Sync {
    /// Matches `^[a-z][a-z0-9_]{0,63}$` (checked at startup).
    fn id(&self) -> &str;

    /// Whether a config of this kind has a credential (API key).
    fn needs_credential(&self) -> bool;

    /// Checks the settings of a config; the error is shown to the user.
    fn validate_settings(&self, settings: &serde_json::Value) -> Result<(), String>;

    /// Builds the provider; the error is shown to the user. There is no
    /// fallback to another provider when this fails.
    fn build(&self, input: AiProviderBuildInput<'_>) -> Result<Box<dyn AiProvider>, String>;

    /// The "test connection" button. Default: not supported.
    fn test(&self, _input: AiProviderBuildInput<'_>) -> AiProviderKindTestFuture<'_> {
        Box::pin(async { AiProviderKindTestOutcome::NotSupported })
    }
}

/// Boxed future of [`AiProviderKind::test`] (keeps the trait object-safe).
pub type AiProviderKindTestFuture<'a> =
    std::pin::Pin<Box<dyn std::future::Future<Output = AiProviderKindTestOutcome> + Send + 'a>>;

/// `^[a-z][a-z0-9_]{0,63}$`
pub fn is_valid_kind_id(id: &str) -> bool {
    let mut chars = id.chars();
    matches!(chars.next(), Some('a'..='z'))
        && id.len() <= 64
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

/// The registered kinds, validated at startup.
#[derive(Default, Clone)]
pub struct AiProviderKindRegistry {
    kinds: Vec<Arc<dyn AiProviderKind>>,
}

impl std::fmt::Debug for AiProviderKindRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.kinds.iter().map(|k| k.id()))
            .finish()
    }
}

impl AiProviderKindRegistry {
    /// An invalid or duplicate id is a programming error of the embedding
    /// application: the caller fails startup.
    pub fn new(kinds: Vec<Arc<dyn AiProviderKind>>) -> Result<Self, String> {
        let mut seen = HashSet::new();
        for kind in &kinds {
            let id = kind.id();
            if !is_valid_kind_id(id) {
                return Err(format!("invalid AI provider kind id '{id}'"));
            }
            if !seen.insert(id.to_string()) {
                return Err(format!("duplicate AI provider kind id '{id}'"));
            }
        }
        Ok(Self { kinds })
    }

    /// The kind registered under `id`.
    pub fn get(&self, id: &str) -> Option<&Arc<dyn AiProviderKind>> {
        self.kinds.iter().find(|k| k.id() == id)
    }

    /// `true` if no kind is registered (always the case in Community).
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }

    /// Number of registered kinds.
    pub fn len(&self) -> usize {
        self.kinds.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Stub(&'static str);
    impl AiProviderKind for Stub {
        fn id(&self) -> &str {
            self.0
        }
        fn needs_credential(&self) -> bool {
            false
        }
        fn validate_settings(&self, _: &serde_json::Value) -> Result<(), String> {
            Ok(())
        }
        fn build(&self, _: AiProviderBuildInput<'_>) -> Result<Box<dyn AiProvider>, String> {
            Err("stub".into())
        }
    }

    fn reg(ids: &[&'static str]) -> Result<AiProviderKindRegistry, String> {
        AiProviderKindRegistry::new(
            ids.iter()
                .map(|i| Arc::new(Stub(i)) as Arc<dyn AiProviderKind>)
                .collect(),
        )
    }

    #[test]
    fn test_kind_id_syntax() {
        for ok in ["a", "acme_llm", "a1_b2", &"a".repeat(64)] {
            assert!(is_valid_kind_id(ok), "{ok}");
        }
        for bad in ["", "A", "1a", "_a", "a-b", "a b", "ä", &"a".repeat(65)] {
            assert!(!is_valid_kind_id(bad), "{bad}");
        }
    }

    #[test]
    fn test_registry_rejects_invalid_and_duplicate_ids() {
        assert!(reg(&["good", "other"]).is_ok());
        assert!(reg(&["Bad"]).unwrap_err().contains("invalid"));
        assert!(reg(&["dup", "dup"]).unwrap_err().contains("duplicate"));
        assert!(reg(&[]).unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_default_test_reports_not_supported() {
        let kind = Stub("x");
        let settings = serde_json::json!({});
        let outcome = kind
            .test(AiProviderBuildInput {
                settings: &settings,
                model: "m",
                credential: None,
                purpose: AiProviderBuildPurpose::CredentialTest,
                supports_native_tool_calling: true,
                max_tokens_override: None,
            })
            .await;
        assert_eq!(outcome, AiProviderKindTestOutcome::NotSupported);
    }
}
