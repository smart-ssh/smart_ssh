//! Konkrete `AiProvider`-Implementierungen (Spec 0006) gegen echte HTTP-APIs.
//!
//! Analog zu `persistence-sqlite` (Spec 0004) und `ssh-transport` (Spec
//! 0005): `ssh-manager-core::ai` definiert nur die Traits, alles I/O
//! (HTTP-Requests, SSE-Streaming) lebt hier.

mod action;
mod anthropic;
mod common;
mod content;
mod discovery;
mod error;
mod fallback;
mod openai_common;
mod openai_compatible;
mod openai_responses;
mod overload;
mod rate_limit_budget;
mod request_logging;
mod retry;
mod sse;
#[cfg(test)]
mod test_support;
mod usage;

pub use action::{tool_call_to_event, tool_parameters_json_schema};
pub use anthropic::AnthropicProvider;
pub use common::prompt_format::{history_entry_text, role_label};
pub use discovery::{discover_models, fetch_attestation_info};
pub use fallback::TextActionFallback;
pub use openai_common::StreamOptionsRejections;
pub use openai_compatible::OpenAiCompatibleProvider;
pub use openai_responses::OpenAiResponsesProvider;
pub use rate_limit_budget::{
    provider_identity_key, ProviderBudgetGuard, RateLimitHeaderSnapshot, RateLimitRegistry,
    RawCounter,
};
