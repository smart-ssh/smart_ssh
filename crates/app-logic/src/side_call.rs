//! Collectors for text-only AI side calls (Issue #1006, #1922).
//!
//! A side call is a single AI request made next to the chat turn: it offers no
//! tools, its answer is collected as text and the caller maps how the stream
//! ended ([`SideCallEnd`]) to its own result. Callers:
//! - `second_opinion` (data-risk second opinion, injection check),
//! - `compaction` (rolling summary),
//! - `orchestration::notes` (auto-title) and its `shrink` step (note shrink).
//!
//! A question the provider asks during a side call cannot be answered by
//! anyone: it is resolved as cancelled, except for an id the session's chat
//! turn holds open (see [`collect_session_side_call_text`]).

use futures::StreamExt;

use ssh_manager_core::ai::{AiError, AiEvent, AiProvider, AiUsage};

/// How a side-call stream ended (Issue #1006); each caller maps it itself.
pub(crate) enum SideCallEnd {
    Done,
    Truncated,
    Refused,
    Error(AiError),
    /// No terminal event.
    StreamEnded,
}

/// Shared collector for text-only AI side calls: sends `context` to
/// `provider`, appends `TextDelta`s,
/// ignores events a side call never expects (no tool schemas, no web tools)
/// and hands each `RequestUsage` to `on_usage` **as it arrives**, so callers
/// running under a timeout keep the usage when the timeout fires. A
/// `ConfirmationRequested` is not ignored: it is resolved as cancelled on
/// `provider`, because nobody can answer in a side call; see
/// [`collect_session_side_call_text`] for ids open in a chat turn.
pub(crate) async fn collect_side_call_text<F, Fut>(
    provider: &dyn AiProvider,
    context: ssh_manager_core::ai::RedactedContext,
    on_usage: F,
) -> (String, SideCallEnd)
where
    F: FnMut(AiUsage) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    collect_side_call(
        provider,
        context,
        |request| {
            provider.resolve_confirmation(
                &request.request_id,
                ssh_manager_core::ai::ConfirmationOutcome::Cancelled,
            )
        },
        on_usage,
    )
    .await
}

/// [`collect_side_call_text`] on the session's own `provider`: a question whose
/// id is open in the session's chat turn gets no outcome (the user's answer is
/// the one outcome for that id), any other is cancelled.
pub(crate) async fn collect_session_side_call_text<F, Fut>(
    session: &crate::session::Session,
    provider: &dyn AiProvider,
    context: ssh_manager_core::ai::RedactedContext,
    on_usage: F,
) -> (String, SideCallEnd)
where
    F: FnMut(AiUsage) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    collect_side_call(
        provider,
        context,
        |request| session.refuse_provider_confirmation(request),
        on_usage,
    )
    .await
}

/// `refuse` answers a `ConfirmationRequested` (nobody can answer in a side
/// call; the caller decides how it is resolved).
async fn collect_side_call<F, Fut>(
    provider: &dyn AiProvider,
    context: ssh_manager_core::ai::RedactedContext,
    refuse: impl Fn(&ssh_manager_core::ai::ProviderConfirmation),
    mut on_usage: F,
) -> (String, SideCallEnd)
where
    F: FnMut(AiUsage) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let mut stream = provider.send(context);
    let mut text = String::new();
    while let Some(event) = stream.next().await {
        let end = match event {
            AiEvent::TextDelta(delta) => {
                text.push_str(&delta);
                continue;
            }
            AiEvent::RequestUsage(usage) => {
                on_usage(usage).await;
                continue;
            }
            AiEvent::Done => SideCallEnd::Done,
            AiEvent::TextTruncated => SideCallEnd::Truncated,
            AiEvent::Refused => SideCallEnd::Refused,
            AiEvent::Error(err) => SideCallEnd::Error(err),
            // Issue #1639: unanswered means rejected, except an id that the
            // session's chat turn holds open (`collect_session_side_call_text`).
            AiEvent::ConfirmationRequested(request) => {
                refuse(&request);
                continue;
            }
            // Side calls offer no tools; stray events are ignored.
            AiEvent::ActionProposed(_)
            | AiEvent::WebActivity(_)
            | AiEvent::ProviderActivity(_)
            | AiEvent::WebContentIngested
            | AiEvent::Usage { .. }
            | AiEvent::Retrying { .. }
            | AiEvent::InvalidToolCall { .. } => continue,
        };
        return (text, end);
    }
    (text, SideCallEnd::StreamEnded)
}
