//! Issue #1639 (Spec 0006): what the chat turn does with the two provider
//! events that are not model output: activity notices and confirmations.
//!
//! Both are display / question only. They reach neither the filter engine
//! nor a follow-up round, and their texts are untrusted (Spec 0039): they are
//! redacted and length-limited before they are shown or stored, shown as
//! plain text, and never sent back to a provider.

use ssh_manager_core::ai::{
    ChatMessage, MessageContent, ProviderActivity, ProviderConfirmation, Role,
};

use super::chat_turn::push_history;
use crate::dto::ProviderActivityDto;
use crate::events::EventEmitter;
use crate::provider_events::{
    emit_chat_provider_activity, emit_chat_provider_confirmation,
    emit_chat_provider_confirmation_settled,
};
use crate::session::Session;
use crate::state::SessionId;

/// Shows the notice and stores it; a later event with the same id replaces
/// the earlier entry in the history and in the stored chat, so a reload shows
/// one up-to-date entry.
pub(super) async fn handle_activity(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    activity: ProviderActivity,
) {
    let Some(activity) = activity.sanitized(session.redactor.as_ref()) else {
        tracing::warn!(
            "provider activity dropped: id is empty, over-long, contains a control \
         character or is changed by the redactor"
        );
        return;
    };
    emit_chat_provider_activity(emitter, session_id, ProviderActivityDto::from(&activity));
    let message = ChatMessage {
        role: Role::Assistant,
        content: MessageContent::ProviderActivity(activity),
    };
    if replace_in_history(session, &message).await {
        persist_update(session, &message).await;
    } else {
        push_history(session, message).await;
    }
}

fn same_activity(a: &MessageContent, b: &MessageContent) -> bool {
    matches!((a, b), (MessageContent::ProviderActivity(a), MessageContent::ProviderActivity(b)) if a.id == b.id)
}

async fn replace_in_history(session: &Session, message: &ChatMessage) -> bool {
    let mut ctx = session.ai.context.lock().await;
    match ctx
        .history
        .iter_mut()
        .find(|m| same_activity(&m.content, &message.content))
    {
        Some(existing) => {
            *existing = message.clone();
            true
        }
        None => false,
    }
}

async fn persist_update(session: &Session, message: &ChatMessage) {
    let Some(store) = &session.persistence.chat_session_store else {
        return;
    };
    let Some(chat_session_id) = *session.persistence.chat_session_id.lock().await else {
        return;
    };
    match store
        .update_provider_activity(chat_session_id, message)
        .await
    {
        Ok(true) => {}
        // Not stored yet (e.g. persistence started after the first event).
        Ok(false) => match store.append_message(chat_session_id, message).await {
            Ok(_) => {}
            Err(err) => tracing::warn!(error = %err, "provider activity persistence failed"),
        },
        Err(err) => tracing::warn!(error = %err, "provider activity update failed"),
    }
}

/// Shows the confirmation to the user and remembers it as open. A malformed
/// request is refused right away (resolved as cancelled), so the provider is
/// never left waiting. A request that reuses the id of an open one is logged
/// and ignored without an outcome: the open request's eventual outcome is the
/// one answer for that id.
pub(super) fn handle_confirmation(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    request: ProviderConfirmation,
) {
    if session.provider_confirmation_is_open(&request.request_id) {
        tracing::warn!("provider confirmation ignored: request id is already open");
        return;
    }
    if !request.is_well_formed(session.redactor.as_ref()) {
        tracing::warn!("provider confirmation refused: malformed request");
        session.refuse_provider_confirmation(&request);
        return;
    }
    let request = request.sanitized(session.redactor.as_ref());
    if session.register_provider_confirmation(&request, session_id) {
        emit_chat_provider_confirmation(emitter, session_id, &request);
    }
}

/// Resolves every open provider confirmation as cancelled when the turn's
/// event loop ends on any path — stop (the future is dropped), stream end,
/// error — and tells the frontend to close them.
pub(super) struct OpenConfirmationsGuard<'a> {
    pub session: &'a Session,
    pub session_id: SessionId,
    pub emitter: &'a dyn EventEmitter,
}

impl Drop for OpenConfirmationsGuard<'_> {
    fn drop(&mut self) {
        for request_id in self.session.cancel_provider_confirmations() {
            emit_chat_provider_confirmation_settled(
                self.emitter,
                self.session_id,
                &request_id,
                None,
            );
        }
    }
}
