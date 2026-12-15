//! Pending requests that wait for the user (issue #1709, Spec 0119).
//!
//! The backend tells a [`PendingRequestNotifier`] when a request starts
//! waiting for the user and when it ends, on every path. The platform side
//! (`app-shell`) decides what to show; on platforms without an
//! implementation nothing is installed and every call is a no-op.
//!
//! The notifier is a pure observer: it never decides, approves or delays
//! anything. [`PendingRequestGuard`] calls it behind `catch_unwind`, so a
//! panicking notifier cannot alter the outcome of the request it observes.
//! A request carries only its kind, the server name and the source — never
//! command, path, file, note, question or prompt text.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, OnceLock};

use crate::ids::SessionId;
#[cfg(any(test, feature = "test-support"))]
use ssh_manager_core::sync::lock_tolerating_poison;

/// Identifies one pending request. Fresh per request; not an action id.
pub type PendingRequestId = uuid::Uuid;

/// What an action confirmation is about (no content, only the category).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionCategory {
    Command,
    FileRead,
    FileWrite,
    NoteUpdate,
    Document,
    /// A confirmation the AI provider asks for itself; its content is not
    /// known to the app, so it is not named.
    Provider,
}

impl ActionCategory {
    /// The category of an action: only what kind of thing is asked, never
    /// its content.
    pub(crate) fn of(action: &ssh_manager_core::profiles::AiAction) -> Self {
        use ssh_manager_core::profiles::AiAction;
        match action {
            AiAction::SuggestCommand { .. } => Self::Command,
            AiAction::ReadRemoteFile { .. } => Self::FileRead,
            AiAction::WriteRemoteFile { .. } => Self::FileWrite,
            AiAction::ProposeNoteUpdate { .. } => Self::NoteUpdate,
            AiAction::GenerateDocument { .. } => Self::Document,
            // A question is not an action to confirm; it never reaches this step.
            AiAction::AskUser { .. } => Self::Command,
        }
    }
}

/// The kind of request that waits for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingRequestKind {
    /// An action whose final decision is "confirm".
    ActionConfirmation(ActionCategory),
    /// An action that a later check (second opinion) turned into "confirm".
    Escalation(ActionCategory),
    /// A question of the AI; answered by the next user message.
    Question,
    /// A suggestion to update or shrink the server note.
    NoteSuggestion,
    /// An unknown or changed host key.
    HostKey,
    /// A password or one-time-code prompt of a login.
    AuthPrompt,
}

/// Who asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestSource {
    /// The app itself (host key check, login prompt, note suggestion).
    App,
    AiChat,
    /// An MCP client. The name is untrusted input chosen by the client.
    Mcp {
        client_name: Option<String>,
    },
}

/// A request that waits for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRequest {
    pub id: PendingRequestId,
    pub kind: PendingRequestKind,
    pub server_name: String,
    pub source: RequestSource,
    /// The tab the request belongs to; `None` for app-wide requests.
    pub tab: Option<SessionId>,
}

/// The platform side. Both calls must return quickly and never panic; the
/// default implementations do nothing.
pub trait PendingRequestNotifier: Send + Sync {
    /// `request` is now waiting for the user.
    fn request_pending(&self, _request: PendingRequest) {}
    /// The request with this id is over (decided, timed out, abandoned).
    /// Called exactly once per `request_pending`.
    fn request_ended(&self, _id: PendingRequestId) {}
}

/// The community default: nobody is told.
pub struct NoopPendingRequestNotifier;

impl PendingRequestNotifier for NoopPendingRequestNotifier {}

/// A notifier that can be installed once after the app state exists (the
/// window it needs is created later). Until then it does nothing.
#[derive(Default)]
pub struct DeferredPendingRequestNotifier {
    inner: OnceLock<Arc<dyn PendingRequestNotifier>>,
}

impl DeferredPendingRequestNotifier {
    /// Installs the real notifier; a second call is ignored.
    pub fn install(&self, notifier: Arc<dyn PendingRequestNotifier>) {
        if self.inner.set(notifier).is_err() {
            tracing::warn!("pending request notifier installed twice, ignoring the second");
        }
    }
}

impl PendingRequestNotifier for DeferredPendingRequestNotifier {
    fn request_pending(&self, request: PendingRequest) {
        if let Some(inner) = self.inner.get() {
            inner.request_pending(request);
        }
    }
    fn request_ended(&self, id: PendingRequestId) {
        if let Some(inner) = self.inner.get() {
            inner.request_ended(id);
        }
    }
}

/// Reports one pending request for as long as it lives: `request_pending`
/// when created, `request_ended` exactly once when dropped — on every path,
/// including a dropped future and an unwinding panic. Holds no lock.
pub struct PendingRequestGuard {
    notifier: Arc<dyn PendingRequestNotifier>,
    id: PendingRequestId,
}

impl PendingRequestGuard {
    fn begin(notifier: Arc<dyn PendingRequestNotifier>, request: PendingRequest) -> Self {
        let id = request.id;
        // A panicking observer must not change what it observes.
        if catch_unwind(AssertUnwindSafe(|| notifier.request_pending(request))).is_err() {
            tracing::warn!("pending request notifier panicked in request_pending");
        }
        Self { notifier, id }
    }

    /// The id the notifier was given.
    pub fn id(&self) -> PendingRequestId {
        self.id
    }
}

impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        if catch_unwind(AssertUnwindSafe(|| self.notifier.request_ended(self.id))).is_err() {
            tracing::warn!("pending request notifier panicked in request_ended");
        }
    }
}

/// What a session needs to report its requests: the notifier and the name
/// of its server (display only).
#[derive(Clone)]
pub struct PendingRequestReporting {
    notifier: Arc<dyn PendingRequestNotifier>,
    server_name: String,
}

impl PendingRequestReporting {
    pub fn new(notifier: Arc<dyn PendingRequestNotifier>, server_name: String) -> Self {
        Self {
            notifier,
            server_name,
        }
    }

    /// Reports a request for `tab` and returns its guard.
    pub fn begin(
        &self,
        kind: PendingRequestKind,
        source: RequestSource,
        tab: Option<SessionId>,
    ) -> PendingRequestGuard {
        begin_request(&self.notifier, self.server_name.clone(), kind, source, tab)
    }
}

/// Reports a request with an explicit server name (flows without a session:
/// host key, login prompt, note shrink).
pub fn begin_request(
    notifier: &Arc<dyn PendingRequestNotifier>,
    server_name: String,
    kind: PendingRequestKind,
    source: RequestSource,
    tab: Option<SessionId>,
) -> PendingRequestGuard {
    PendingRequestGuard::begin(
        Arc::clone(notifier),
        PendingRequest {
            id: uuid::Uuid::new_v4(),
            kind,
            server_name,
            source,
            tab,
        },
    )
}

/// Test double that records every call, in order.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct RecordingPendingRequestNotifier {
    calls: std::sync::Mutex<Vec<RecordedCall>>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedCall {
    Pending(PendingRequest),
    Ended(PendingRequestId),
}

#[cfg(any(test, feature = "test-support"))]
impl RecordingPendingRequestNotifier {
    pub fn calls(&self) -> Vec<RecordedCall> {
        lock_tolerating_poison(&self.calls).clone()
    }
    pub fn pending(&self) -> Vec<PendingRequest> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                RecordedCall::Pending(r) => Some(r),
                RecordedCall::Ended(_) => None,
            })
            .collect()
    }
    pub fn ended(&self) -> Vec<PendingRequestId> {
        self.calls()
            .into_iter()
            .filter_map(|c| match c {
                RecordedCall::Ended(id) => Some(id),
                RecordedCall::Pending(_) => None,
            })
            .collect()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl PendingRequestNotifier for RecordingPendingRequestNotifier {
    fn request_pending(&self, request: PendingRequest) {
        lock_tolerating_poison(&self.calls).push(RecordedCall::Pending(request));
    }
    fn request_ended(&self, id: PendingRequestId) {
        lock_tolerating_poison(&self.calls).push(RecordedCall::Ended(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Panicker;
    impl PendingRequestNotifier for Panicker {
        fn request_pending(&self, _: PendingRequest) {
            panic!("boom");
        }
        fn request_ended(&self, _: PendingRequestId) {
            panic!("boom");
        }
    }

    #[test]
    fn guard_reports_pending_then_ended_once() {
        let rec = Arc::new(RecordingPendingRequestNotifier::default());
        let notifier: Arc<dyn PendingRequestNotifier> = rec.clone();
        let reporting = PendingRequestReporting::new(notifier, "web-01".into());
        let guard = reporting.begin(PendingRequestKind::HostKey, RequestSource::AiChat, None);
        assert_eq!(rec.pending().len(), 1);
        assert!(rec.ended().is_empty());
        let id = guard.id();
        drop(guard);
        assert_eq!(rec.ended(), vec![id]);
    }

    #[test]
    fn panicking_notifier_does_not_propagate() {
        let notifier: Arc<dyn PendingRequestNotifier> = Arc::new(Panicker);
        let guard = begin_request(
            &notifier,
            "s".into(),
            PendingRequestKind::Question,
            RequestSource::AiChat,
            None,
        );
        drop(guard);
    }

    #[test]
    fn deferred_notifier_is_a_noop_until_installed() {
        let deferred = DeferredPendingRequestNotifier::default();
        let rec = Arc::new(RecordingPendingRequestNotifier::default());
        let request = PendingRequest {
            id: uuid::Uuid::new_v4(),
            kind: PendingRequestKind::Question,
            server_name: "s".into(),
            source: RequestSource::AiChat,
            tab: None,
        };
        deferred.request_pending(request.clone());
        assert!(rec.calls().is_empty());
        deferred.install(rec.clone());
        deferred.request_pending(request);
        assert_eq!(rec.pending().len(), 1);
    }
}
