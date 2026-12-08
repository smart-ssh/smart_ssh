use serde::Serialize;

/// Issue #600: optional provider details of a `chat-error` (shown under
/// "Details"). `provider_message` must already be redacted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct ChatErrorDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_error_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_message: Option<String>,
    /// Issue #694: name of the provider and the exceeded limit in seconds
    /// for the timeout errors (shown in the translated message).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Issue #631: when access returns after a provider usage limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_returns: Option<String>,
    /// Spec 0039, §3: the error as the AI gets it, with the server's text
    /// fenced. MCP passes this form on to its client instead of `message`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_text: Option<String>,
}
