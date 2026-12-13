//! Issue #1639 (Spec 0006): provider-requested confirmations of one session.
//!
//! A provider asks the user something while its answer streams
//! (`AiEvent::ConfirmationRequested`). The chat turn registers the request
//! here and shows it; the user's answer arrives through
//! `Session::answer_provider_confirmation` and goes back to the provider via
//! `AiProvider::resolve_confirmation`. Whatever else ends a request (turn
//! stopped, stream ended, session closed or dropped) resolves it as
//! `Cancelled`: unanswered means rejected. Nothing here executes anything or
//! touches the filter engine; a confirmation is not an `ActionProposed`.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::pending_request_notifier::PendingRequestGuard;
use ssh_manager_core::ai::{AiProvider, ConfirmationOutcome, ProviderConfirmation};
use ssh_manager_core::sync::lock_tolerating_poison;

/// How [`ProviderConfirmations::answer`] treated an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderAnswerResult {
    /// Handed to the provider.
    Resolved,
    /// No open request with this id (already settled, never existed): ignored.
    UnknownRequest,
    /// The request is open but has no such option: ignored, stays open.
    UnknownOption,
}

/// One open request: the option ids it accepts, and (issue #1709) the report
/// that the user is being asked. The report ends when the entry is dropped;
/// it is dropped after the registry lock is released.
struct OpenRequest {
    options: Vec<String>,
    _notice: Option<PendingRequestGuard>,
}

/// Open provider confirmations: request id → the open request (accepted
/// option ids and the report that the user is being asked).
#[derive(Default)]
pub struct ProviderConfirmations {
    open: Mutex<HashMap<String, OpenRequest>>,
}

impl ProviderConfirmations {
    /// `true` while a request with this id is open.
    pub fn is_open(&self, request_id: &str) -> bool {
        lock_tolerating_poison(&self.open).contains_key(request_id)
    }

    /// Ids of all open requests, sorted for a stable order.
    pub fn open_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = lock_tolerating_poison(&self.open).keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Registers an open request. `false` when the id is already open (the
    /// provider reused it): the new request is ignored, so the open one gets
    /// exactly one outcome. `notice` is the pending-request guard of this
    /// request: it is kept while the request is open, and dropped (the user
    /// is no longer told) once it is answered, cancelled or ignored here.
    pub fn register(
        &self,
        request: &ProviderConfirmation,
        notice: Option<PendingRequestGuard>,
    ) -> bool {
        let mut open = lock_tolerating_poison(&self.open);
        if open.contains_key(&request.request_id) {
            return false;
        }
        open.insert(
            request.request_id.clone(),
            OpenRequest {
                options: request.options.iter().map(|o| o.id.clone()).collect(),
                _notice: notice,
            },
        );
        true
    }

    /// Passes the user's choice to `provider`. Unknown request or option ids
    /// are ignored and logged, never an error for the caller. The removal and
    /// the resolve happen under the registry lock, so a concurrent
    /// `refuse_unless_open` of the same id cannot add a second outcome.
    pub fn answer(
        &self,
        provider: &dyn AiProvider,
        request_id: &str,
        option_id: &str,
    ) -> ProviderAnswerResult {
        let mut open = lock_tolerating_poison(&self.open);
        let removed = match open.get(request_id) {
            None => {
                tracing::warn!("answer for an unknown provider confirmation ignored");
                return ProviderAnswerResult::UnknownRequest;
            }
            Some(open_request) if !open_request.options.iter().any(|o| o == option_id) => {
                tracing::warn!("answer with an unknown option for a provider confirmation ignored");
                return ProviderAnswerResult::UnknownOption;
            }
            Some(_) => open.remove(request_id),
        };
        provider.resolve_confirmation(
            request_id,
            ConfirmationOutcome::Chosen(option_id.to_string()),
        );
        drop(open);
        // The report ends here, outside the registry lock.
        drop(removed);
        ProviderAnswerResult::Resolved
    }

    /// Resolves a request that is never shown as `Cancelled`, unless its id is
    /// open: the check and the resolve happen under the registry lock, so a
    /// concurrent `register` of the same id cannot get a second outcome.
    /// Returns `false` (nothing resolved) when the id is open.
    pub fn refuse_unless_open(&self, provider: &dyn AiProvider, request_id: &str) -> bool {
        let open = lock_tolerating_poison(&self.open);
        if open.contains_key(request_id) {
            return false;
        }
        provider.resolve_confirmation(request_id, ConfirmationOutcome::Cancelled);
        drop(open);
        true
    }

    /// Resolves one open request as `Cancelled` (under the registry lock);
    /// `false` if it was not open.
    pub fn cancel(&self, provider: &dyn AiProvider, request_id: &str) -> bool {
        let mut open = lock_tolerating_poison(&self.open);
        let removed = open.remove(request_id);
        if removed.is_some() {
            provider.resolve_confirmation(request_id, ConfirmationOutcome::Cancelled);
        }
        drop(open);
        // The report ends outside the registry lock.
        let was_open = removed.is_some();
        drop(removed);
        was_open
    }

    /// Resolves every open request as `Cancelled` (under the registry lock)
    /// and returns their ids.
    pub fn cancel_all(&self, provider: &dyn AiProvider) -> Vec<String> {
        let mut open = lock_tolerating_poison(&self.open);
        let removed: Vec<(String, OpenRequest)> = open.drain().collect();
        for (id, _) in &removed {
            provider.resolve_confirmation(id, ConfirmationOutcome::Cancelled);
        }
        drop(open);
        // The reports end outside the registry lock.
        removed.into_iter().map(|(id, _)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_manager_core::ai::{ConfirmationOption, ConfirmationOptionKind};

    fn request(id: &str) -> ProviderConfirmation {
        ProviderConfirmation {
            request_id: id.to_string(),
            title: "Read file?".to_string(),
            detail: None,
            options: vec![ConfirmationOption {
                id: "yes".to_string(),
                label: "Allow once".to_string(),
                kind: ConfirmationOptionKind::AllowOnce,
            }],
        }
    }

    #[test]
    fn open_ids_lists_only_requests_that_are_still_open() {
        let open = ProviderConfirmations::default();
        assert!(open.register(&request("b"), None));
        assert!(open.register(&request("a"), None));
        assert_eq!(open.open_ids(), vec!["a".to_string(), "b".to_string()]);
        assert!(
            !open.register(&request("a"), None),
            "a reused open id is refused"
        );
        // The re-sync list must drop a request once it is settled.
        open.open.lock().unwrap().remove("a");
        assert_eq!(open.open_ids(), vec!["b".to_string()]);
    }

    /// Provider that records whether the registry lock was held while it was
    /// asked to resolve.
    struct LockProbe<'a> {
        registry: &'a ProviderConfirmations,
        lock_was_held: Mutex<Vec<bool>>,
    }

    impl AiProvider for LockProbe<'_> {
        fn send(
            &self,
            _context: ssh_manager_core::ai::RedactedContext,
        ) -> std::pin::Pin<Box<dyn futures::Stream<Item = ssh_manager_core::ai::AiEvent> + Send>>
        {
            Box::pin(futures::stream::empty())
        }

        fn resolve_confirmation(&self, _request_id: &str, _outcome: ConfirmationOutcome) {
            let held = self.registry.open.try_lock().is_err();
            self.lock_was_held.lock().unwrap().push(held);
        }
    }

    /// The check and the resolve are one step under the lock, so a concurrent
    /// `register` of the same id cannot slip in between.
    #[test]
    fn refuse_unless_open_resolves_under_the_registry_lock() {
        let registry = ProviderConfirmations::default();
        let probe = LockProbe {
            registry: &registry,
            lock_was_held: Mutex::new(Vec::new()),
        };
        assert!(registry.register(&request("a"), None));
        assert!(
            !registry.refuse_unless_open(&probe, "a"),
            "open id: no outcome"
        );
        assert!(probe.lock_was_held.lock().unwrap().is_empty());
        assert!(registry.refuse_unless_open(&probe, "b"));
        assert_eq!(*probe.lock_was_held.lock().unwrap(), vec![true]);
    }

    /// Answer, cancel and cancel_all remove the id and resolve in one step
    /// under the lock, so a side call cannot see the id as not open in between.
    #[test]
    fn answer_cancel_and_cancel_all_resolve_under_the_registry_lock() {
        let registry = ProviderConfirmations::default();
        let probe = LockProbe {
            registry: &registry,
            lock_was_held: Mutex::new(Vec::new()),
        };
        assert!(registry.register(&request("a"), None));
        assert_eq!(
            registry.answer(&probe, "a", "yes"),
            ProviderAnswerResult::Resolved
        );
        assert!(registry.register(&request("b"), None));
        assert!(registry.cancel(&probe, "b"));
        assert!(registry.register(&request("c"), None));
        assert_eq!(registry.cancel_all(&probe), vec!["c".to_string()]);
        assert_eq!(*probe.lock_was_held.lock().unwrap(), vec![true, true, true]);
    }

    /// Issue #1709: an open request reports pending; answering and
    /// cancelling each end the report exactly once.
    #[test]
    fn answered_and_cancelled_requests_end_their_report_once() {
        use crate::pending_request_notifier::{
            ActionCategory, PendingRequestKind, PendingRequestNotifier, PendingRequestReporting,
            RecordingPendingRequestNotifier, RequestSource,
        };
        let recorder = std::sync::Arc::new(RecordingPendingRequestNotifier::default());
        let notifier: std::sync::Arc<dyn PendingRequestNotifier> = recorder.clone();
        let reporting = PendingRequestReporting::new(notifier, "web-01".into());
        let registry = ProviderConfirmations::default();
        let probe = LockProbe {
            registry: &registry,
            lock_was_held: Mutex::new(Vec::new()),
        };
        for id in ["a", "b"] {
            let guard = reporting.begin(
                PendingRequestKind::ActionConfirmation(ActionCategory::Provider),
                RequestSource::AiChat,
                None,
            );
            assert!(registry.register(&request(id), Some(guard)));
        }
        assert_eq!(recorder.pending().len(), 2);
        assert!(recorder.ended().is_empty());
        assert_eq!(
            registry.answer(&probe, "a", "yes"),
            ProviderAnswerResult::Resolved
        );
        assert_eq!(recorder.ended().len(), 1);
        assert!(registry.cancel(&probe, "b"));
        assert!(!registry.cancel(&probe, "b"), "already settled");
        let mut ended = recorder.ended();
        ended.sort();
        let mut pending: Vec<_> = recorder.pending().iter().map(|p| p.id).collect();
        pending.sort();
        assert_eq!(ended, pending, "each request ended exactly once");
    }
}
