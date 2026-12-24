//! Create/update/delete/list of AI provider configs, including the ones of
//! kinds contributed by the embedding application (issue #1637). The Tauri
//! commands in `app_shell::commands::ai_providers` are thin wrappers around
//! these functions, which take the stores explicitly so they can be tested.

use persistence_sqlite::SqliteAiProviderStore;
use secrecy::SecretString;
use ssh_manager_core::ai::{ProviderId, ProviderType};
use ssh_manager_core::profiles::CredentialStore;

use crate::ai_provider_kind::AiProviderKindRegistry;
use crate::dto::{credential_ref_for, AiProviderConfigDto, AiProviderConfigInput};
use crate::error::{
    secret_store_error, CommandError, CommandResult, ResultCodeExt, StoreResultExt,
};

/// The config names a kind this installation does not register.
pub const AI_PROVIDER_KIND_UNKNOWN: &str = "AI_PROVIDER_KIND_UNKNOWN";
/// The kind rejected the settings; the message is the kind's own.
pub const AI_PROVIDER_SETTINGS_INVALID: &str = "AI_PROVIDER_SETTINGS_INVALID";
/// Extension fields on a built-in config, or a change this config cannot take.
pub const AI_PROVIDER_EXTENSION_INVALID: &str = "AI_PROVIDER_EXTENSION_INVALID";

/// Validates the extension part of `input` and returns whether the stored
/// config has a credential: always for the built-in kinds, for an extension
/// config when its kind needs one.
pub fn validate_input(
    kinds: &AiProviderKindRegistry,
    input: &AiProviderConfigInput,
) -> CommandResult<bool> {
    if input.provider_type != ProviderType::Extension {
        if input.extension_kind.is_some() || input.extension_settings.is_some() {
            return Err(CommandError::with_code(
                "Extension fields are only allowed for extension providers",
                AI_PROVIDER_EXTENSION_INVALID,
            ));
        }
        return Ok(true);
    }
    // An extension config never talks to an endpoint of its own: these
    // fields belong to the built-in kinds (the kind's settings carry what it
    // needs), and `discover_models`/`fetch_attestation_info` must never find
    // an URL to call.
    if input.base_url.is_some()
        || input.attestation_url.is_some()
        || !input.extra_headers.is_empty()
    {
        return Err(CommandError::with_code(
            "Base URL, attestation URL and extra headers are not used by extension providers",
            AI_PROVIDER_EXTENSION_INVALID,
        ));
    }
    let kind_id = input.extension_kind.as_deref().unwrap_or("");
    let kind = kinds.get(kind_id).ok_or_else(|| {
        CommandError::with_code(
            format!("Unknown AI provider kind '{kind_id}'"),
            AI_PROVIDER_KIND_UNKNOWN,
        )
    })?;
    let settings = input.extension_settings.as_ref().ok_or_else(|| {
        CommandError::with_code(
            "Settings are required for an extension provider",
            AI_PROVIDER_SETTINGS_INVALID,
        )
    })?;
    kind.validate_settings(settings)
        .or_code(AI_PROVIDER_SETTINGS_INVALID)?;
    Ok(kind.needs_credential())
}

/// All configs as DTOs, with whether their kind is available here.
pub async fn list(
    store: &SqliteAiProviderStore,
    kinds: &AiProviderKindRegistry,
) -> CommandResult<Vec<AiProviderConfigDto>> {
    let configs = store.list().await.store_err()?;
    Ok(configs
        .iter()
        .map(|c| AiProviderConfigDto::from(c).with_availability(kinds))
        .collect())
}

/// Validates and creates a config; the row is written first, then its API key
/// (if any). If the key cannot be stored, the row is removed again.
pub async fn add(
    store: &SqliteAiProviderStore,
    credentials: &(dyn CredentialStore + Sync),
    kinds: &AiProviderKindRegistry,
    config: AiProviderConfigInput,
) -> CommandResult<ProviderId> {
    let config = config.trimmed();
    config
        .validate_max_tokens_override()
        .or_code("AI_MAX_TOKENS_OVERRIDE_INVALID")?;
    let has_credential = validate_input(kinds, &config)?;
    if has_credential
        && config.provider_type == ProviderType::Extension
        && config.api_key.is_empty()
    {
        return Err(CommandError::with_code(
            "API key required",
            "AI_API_KEY_REQUIRED",
        ));
    }
    let id = ProviderId::new();
    let credential_ref = credential_ref_for(id);
    let config_key = config.api_key.clone();
    let new_config = config.into_new_config_with_credential(id, has_credential);
    // The row first, then the key: a backup import or change set that runs in
    // between must see a provider that owns the key, never a key without one
    // (it would be left out as unowned).
    store
        .create(&new_config)
        .await
        .map_err(CommandError::from)?;
    if has_credential {
        if let Err(err) = credentials.set(&credential_ref, SecretString::from(config_key)) {
            // Best effort: do not leave a provider without its key behind; the
            // key error is the one worth reporting.
            let _ = store.delete(&id).await;
            return Err(secret_store_error(err));
        }
    }
    Ok(id)
}

/// Validates and updates a config. A non-empty API key replaces the stored
/// one; an empty one keeps it. The fields and a new key are written in one
/// database transaction (ADR 0178).
pub async fn update(
    store: &SqliteAiProviderStore,
    kinds: &AiProviderKindRegistry,
    id: ProviderId,
    config: AiProviderConfigInput,
) -> CommandResult<()> {
    let config = config.trimmed();
    config
        .validate_max_tokens_override()
        .or_code("AI_MAX_TOKENS_OVERRIDE_INVALID")?;
    let has_credential = validate_input(kinds, &config)?;
    let existing = store.get(&id).await.store_err()?;
    // The credential reference never changes after creation: a config cannot
    // move between built-in and extension, nor to a kind that needs a
    // credential when it has none.
    let is_extension = config.provider_type == ProviderType::Extension;
    let was_extension = existing.provider_type == ProviderType::Extension;
    if is_extension != was_extension || (existing.credential_ref.is_none() && has_credential) {
        return Err(CommandError::with_code(
            "This provider cannot be changed to that kind; add a new provider instead",
            AI_PROVIDER_EXTENSION_INVALID,
        ));
    }
    let api_key = config.api_key.clone();
    // The fields and a new key are written in one database transaction
    // (ADR 0178): either both change or neither does.
    // The store writes a new key only to the provider's own reference, taken from the row it updates.
    let new_key = (!api_key.is_empty() && has_credential).then(|| SecretString::from(api_key));
    store
        .update_fields(&config.into_update(id), new_key.as_ref())
        .await
        .store_err()
}

/// Deletes a config. Also works for a config whose extension kind is not
/// registered.
///
/// The store deletes the row and, in the same transaction, its key from the
/// application database (ADR 0178): the active-provider check, the row and the
/// key succeed or fail together, so a failure leaves everything in place.
/// There is deliberately no credential-store call afterwards: in production the
/// key lives in the database store, and a second delete outside the
/// transaction would reopen the window in which a concurrent activation can
/// leave an active provider without its key.
pub async fn delete(store: &SqliteAiProviderStore, id: ProviderId) -> CommandResult<()> {
    store.delete(&id).await.store_err()
}

#[cfg(test)]
mod tests;
