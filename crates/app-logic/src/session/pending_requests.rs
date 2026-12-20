//! Reporting of requests that wait for the user (issue #1709): the
//! session's side of `pending_request_notifier`.

use super::Session;
use crate::state::SessionId;
use ssh_manager_core::sync::lock_tolerating_poison;

impl Session {
    /// Issue #1709: sets up reporting of pending requests. Only at
    /// construction.
    pub fn with_pending_request_reporting(
        mut self,
        reporting: Option<crate::pending_request_notifier::PendingRequestReporting>,
    ) -> Self {
        self.pending_requests = reporting;
        self
    }

    /// Issue #1709: reports a request of this session that waits for the
    /// user. `None` when nobody listens; the guard ends the request when it
    /// drops.
    pub(crate) fn begin_pending_request(
        &self,
        kind: crate::pending_request_notifier::PendingRequestKind,
        source: crate::pending_request_notifier::RequestSource,
        tab: Option<SessionId>,
    ) -> Option<crate::pending_request_notifier::PendingRequestGuard> {
        self.pending_requests
            .as_ref()
            .map(|reporting| reporting.begin(kind, source, tab))
    }

    /// Issue #1709: a note suggestion after the disconnect waits for the
    /// user. App-wide, so it belongs to no tab.
    pub(crate) fn begin_note_request(
        &self,
    ) -> Option<crate::pending_request_notifier::PendingRequestGuard> {
        use crate::pending_request_notifier::{PendingRequestKind, RequestSource};
        self.begin_pending_request(
            PendingRequestKind::NoteSuggestion,
            RequestSource::AiChat,
            None,
        )
    }

    /// Issue #1709: the AI asked a question; it waits until the user writes
    /// the next message. An earlier open question ends first.
    pub(crate) fn begin_question_request(&self, tab: SessionId) {
        use crate::pending_request_notifier::{PendingRequestKind, RequestSource};
        let guard = self.begin_pending_request(
            PendingRequestKind::Question,
            RequestSource::AiChat,
            Some(tab),
        );
        // Dropped after the lock is released: the notifier runs lock-free.
        let previous =
            std::mem::replace(&mut *lock_tolerating_poison(&self.question_request), guard);
        drop(previous);
    }

    /// Issue #1709: ends the open AI question (next user message, new chat,
    /// tab closed). A no-op without one.
    pub(crate) fn end_question_request(&self) {
        let previous = lock_tolerating_poison(&self.question_request).take();
        drop(previous);
    }
}
