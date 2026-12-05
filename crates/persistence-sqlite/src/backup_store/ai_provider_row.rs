use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Row of `ai_provider_configs`. The extension fields (issue #1637) are
/// absent for the built-in kinds, so such rows serialize exactly as before
/// and backups made earlier still load. `credential_ref` is `None` only for
/// an extension kind that needs no credential; `extension_settings` is the
/// stored JSON text, as is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiProviderRow {
    pub id: Uuid,
    pub provider_type: String,
    pub display_name: String,
    pub base_url: Option<String>,
    pub model: String,
    pub supports_native_tool_calling: bool,
    #[serde(default)]
    pub credential_ref: Option<String>,
    pub is_active: bool,
    pub created_at: String,
    pub updated_at: String,
    pub extra_headers: String,
    pub attestation_url: Option<String>,
    pub max_tokens_override: Option<i64>,
    pub web_research_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension_settings: Option<String>,
}
