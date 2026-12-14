//! Issue #1639: events for provider activity notices and provider-requested
//! confirmations (Spec 0006). Display only; the texts are untrusted plain text.

use serde::Serialize;

use crate::event_names as names;
use crate::events::{emit, EventEmitter};
use crate::state::SessionId;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatProviderActivityPayload {
    session_id: SessionId,
    activity: crate::dto::ProviderActivityDto,
}

/// Issue #1639: an AI provider shows a notice (or updates the one with the
/// same `activity.id`). Display only; plain text.
pub fn emit_chat_provider_activity(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    activity: crate::dto::ProviderActivityDto,
) {
    emit(
        emitter,
        names::CHAT_PROVIDER_ACTIVITY,
        &ChatProviderActivityPayload {
            session_id,
            activity,
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatProviderConfirmationPayload {
    session_id: SessionId,
    request_id: String,
    title: String,
    detail: Option<String>,
    options: Vec<crate::dto::ProviderConfirmationOptionDto>,
}

/// Issue #1639: an AI provider asks the user a question while its answer
/// streams. The answer goes back through the `answer_provider_confirmation`
/// command. Not an action proposal: nothing is executed by the answer.
pub fn emit_chat_provider_confirmation(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    confirmation: &ssh_manager_core::ai::ProviderConfirmation,
) {
    emit(
        emitter,
        names::CHAT_PROVIDER_CONFIRMATION,
        &ChatProviderConfirmationPayload {
            session_id,
            request_id: confirmation.request_id.clone(),
            title: confirmation.title.clone(),
            detail: confirmation.detail.clone(),
            options: confirmation
                .options
                .iter()
                .map(crate::dto::ProviderConfirmationOptionDto::from)
                .collect(),
        },
    );
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct ChatProviderConfirmationSettledPayload {
    session_id: SessionId,
    request_id: String,
    /// The chosen option id; `None` when the request was cancelled (turn
    /// stopped or stream ended): treated as rejected. When the session is
    /// closed no settled event is sent.
    chosen_option_id: Option<String>,
}

/// Issue #1639: a provider confirmation is settled (answered or cancelled),
/// so the frontend can close it.
pub fn emit_chat_provider_confirmation_settled(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    request_id: &str,
    chosen_option_id: Option<String>,
) {
    emit(
        emitter,
        names::CHAT_PROVIDER_CONFIRMATION_SETTLED,
        &ChatProviderConfirmationSettledPayload {
            session_id,
            request_id: request_id.to_string(),
            chosen_option_id,
        },
    );
}
