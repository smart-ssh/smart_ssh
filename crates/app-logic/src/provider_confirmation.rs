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
//!
//! A request that is never shown (malformed, or asked in a side call on the
//! session's own provider) is refused through `refuse_unless_open`: resolved as
//! `Cancelled`, unless its id is open, in which case the user's answer stays
//! the one outcome. Every outcome (answer, cancel, cancel-all, refusal) is
//! sent while the registry lock is held, so each open registration gets at most
//! one outcome. A request refused before it was registered (see the limitation
//! below) is still registered afterwards and gets a second outcome later (the
//! user's answer, or a cancel: turn stopped or ended, session closed or
//! dropped). A provider must use a fresh request id for every request on one
//! instance (never reuse one, not after settlement, not across concurrent
//! streams) and treat the first outcome
//! per id as final.
//! Known limitation: between the provider emitting a question and the chat
//! turn registering it, a side call on the session provider can get the same
//! id, find it not open and cancel it (fails closed; see ADR 0171).

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::pending_request_notifier::PendingRequestGuard;
use ssh_manager_core::ai::{AiProvider, ConfirmationOutcome, ProviderConfirmation};
use ssh_manager_core::sync::lock_tolerating_poison;

/// How [`ProviderConfirmations::answer`] treated an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderAnswerResult {
    /// Handed to the provider.
    Resolved,
    /// No open registration with this key (already settled, never existed): ignored.
    UnknownRequest,
    /// The registration is open but has no such option: ignored, stays open.
    UnknownOption,
}

/// One open registration; the provider's own request id is `request.request_id`.
struct OpenRequest {
    /// The sanitized request as shown to the user (kept so a re-sync can show
    /// a question whose event the webview missed).
    request: ProviderConfirmation,
    /// Issue #1709: the report that the user is being asked. It ends when the
    /// entry is dropped, which happens after the registry lock is released.
    _notice: Option<PendingRequestGuard>,
}

#[derive(Default)]
struct Inner {
    /// Next key; only ever incremented, so a key is never reused in a session.
    next_key: u64,
    open: BTreeMap<u64, OpenRequest>,
}

/// Open provider confirmations of a session, keyed by a registry-generated key
/// (per-session monotonic counter, rendered as a decimal string). The key, not
/// the provider's request id, identifies a question towards the user: a
/// provider that reuses a request id after settlement gets a new key, so an
/// answer or settle event can only ever concern the registration it was made
/// for. The provider's request id is used only for `resolve_confirmation`.
#[derive(Default)]
pub struct ProviderConfirmations {
    inner: Mutex<Inner>,
}

/// The registry key a caller-supplied string stands for: only the exact string
/// `register` issued (decimal, no sign, no leading zeros). Anything else that
/// `u64::from_str` would still accept (`+5`, `05`) names no registration, so
/// the settled event can only ever echo a key the registry issued.
fn parse_key(key: &str) -> Option<u64> {
    key.parse::<u64>().ok().filter(|k| k.to_string() == key)
}

impl ProviderConfirmations {
    /// `true` while a request with this provider request id is open.
    pub fn is_open(&self, request_id: &str) -> bool {
        lock_tolerating_poison(&self.inner)
            .open
            .values()
            .any(|r| r.request.request_id == request_id)
    }

    /// All open registrations as (key, request), in registration order.
    pub fn open_requests(&self) -> Vec<(String, ProviderConfirmation)> {
        lock_tolerating_poison(&self.inner)
            .open
            .iter()
            .map(|(key, r)| (key.to_string(), r.request.clone()))
            .collect()
    }

    /// Registers an open request and returns its new key. `None` when the
    /// provider request id is already open (the provider reused it): the new
    /// request is ignored, so the open one gets exactly one outcome. `notice`
    /// is the pending-request guard of this request: kept while the request
    /// is open, dropped once it is answered, cancelled or ignored here.
    pub fn register(
        &self,
        request: &ProviderConfirmation,
        notice: Option<PendingRequestGuard>,
    ) -> Option<String> {
        let mut inner = lock_tolerating_poison(&self.inner);
        if inner
            .open
            .values()
            .any(|r| r.request.request_id == request.request_id)
        {
            return None;
        }
        let key = inner.next_key;
        inner.next_key += 1;
        inner.open.insert(
            key,
            OpenRequest {
                request: request.clone(),
                _notice: notice,
            },
        );
        Some(key.to_string())
    }

    /// Passes the user's choice to `provider`. Unknown keys or option ids are
    /// ignored and logged, never an error for the caller. The removal and the
    /// resolve happen under the registry lock, so a concurrent
    /// `refuse_unless_open` of the same request id cannot add a second outcome.
    pub fn answer(
        &self,
        provider: &dyn AiProvider,
        key: &str,
        option_id: &str,
    ) -> ProviderAnswerResult {
        let mut inner = lock_tolerating_poison(&self.inner);
        let Some(key) = parse_key(key).filter(|k| inner.open.contains_key(k)) else {
            tracing::warn!("answer for an unknown provider confirmation ignored");
            return ProviderAnswerResult::UnknownRequest;
        };
        if !inner.open[&key]
            .request
            .options
            .iter()
            .any(|o| o.id == option_id)
        {
            tracing::warn!("answer with an unknown option for a provider confirmation ignored");
            return ProviderAnswerResult::UnknownOption;
        }
        let Some(request) = inner.open.remove(&key) else {
            return ProviderAnswerResult::UnknownRequest;
        };
        provider.resolve_confirmation(
            &request.request.request_id,
            ConfirmationOutcome::Chosen(option_id.to_string()),
        );
        drop(inner);
        // The report ends here, outside the registry lock.
        drop(request);
        ProviderAnswerResult::Resolved
    }

    /// Resolves a request that is never shown as `Cancelled`, unless its
    /// request id is open: the check and the resolve happen under the registry
    /// lock, so a concurrent `register` of the same id cannot get a second
    /// outcome. Returns `false` (nothing resolved) when the id is open.
    pub fn refuse_unless_open(&self, provider: &dyn AiProvider, request_id: &str) -> bool {
        let inner = lock_tolerating_poison(&self.inner);
        if inner
            .open
            .values()
            .any(|r| r.request.request_id == request_id)
        {
            return false;
        }
        provider.resolve_confirmation(request_id, ConfirmationOutcome::Cancelled);
        drop(inner);
        true
    }

    /// Resolves one open registration as `Cancelled` (under the registry
    /// lock); `false` if it was not open.
    pub fn cancel(&self, provider: &dyn AiProvider, key: &str) -> bool {
        let mut inner = lock_tolerating_poison(&self.inner);
        let Some(request) = parse_key(key).and_then(|k| inner.open.remove(&k)) else {
            return false;
        };
        provider.resolve_confirmation(&request.request.request_id, ConfirmationOutcome::Cancelled);
        drop(inner);
        // The report ends outside the registry lock.
        drop(request);
        true
    }

    /// Resolves every open registration as `Cancelled` (under the registry
    /// lock) and returns their keys.
    pub fn cancel_all(&self, provider: &dyn AiProvider) -> Vec<String> {
        let mut inner = lock_tolerating_poison(&self.inner);
        let open = std::mem::take(&mut inner.open);
        let mut keys = Vec::with_capacity(open.len());
        for (key, request) in &open {
            provider
                .resolve_confirmation(&request.request.request_id, ConfirmationOutcome::Cancelled);
            keys.push(key.to_string());
        }
        drop(inner);
        // The reports end outside the registry lock.
        drop(open);
        keys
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
    fn open_requests_lists_only_registrations_that_are_still_open() {
        let open = ProviderConfirmations::default();
        let b = open.register(&request("b"), None).unwrap();
        let a = open.register(&request("a"), None).unwrap();
        let keys = |open: &ProviderConfirmations| -> Vec<String> {
            open.open_requests().into_iter().map(|(k, _)| k).collect()
        };
        assert_eq!(keys(&open), vec![b.clone(), a.clone()]);
        assert_eq!(open.open_requests()[0].1.request_id, "b");
        assert!(
            open.register(&request("a"), None).is_none(),
            "a reused open id is refused"
        );
        // The re-sync list must drop a registration once it is settled.
        let probe = LockProbe::new(&open);
        assert!(open.cancel(&probe, &a));
        assert_eq!(keys(&open), vec![b]);
    }

    /// A provider that reuses a request id after settlement gets a new key,
    /// and an answer with the old key neither resolves nor disturbs the new
    /// registration: each registration gets exactly one outcome.
    #[test]
    fn reused_request_id_gets_a_new_key_and_a_stale_key_is_ignored() {
        let registry = ProviderConfirmations::default();
        let probe = LockProbe::new(&registry);
        let first = registry.register(&request("x"), None).unwrap();
        assert_eq!(
            registry.answer(&probe, &first, "yes"),
            ProviderAnswerResult::Resolved
        );
        let second = registry.register(&request("x"), None).unwrap();
        assert_ne!(first, second);
        assert_eq!(
            registry.answer(&probe, &first, "yes"),
            ProviderAnswerResult::UnknownRequest
        );
        assert!(!registry.cancel(&probe, &first));
        assert!(registry.is_open("x"), "the newer registration stays open");
        assert_eq!(probe.resolved.lock().unwrap().len(), 1);
        assert_eq!(
            registry.answer(&probe, "not-a-key", "yes"),
            ProviderAnswerResult::UnknownRequest
        );
        assert_eq!(
            registry.answer(&probe, &second, "nope"),
            ProviderAnswerResult::UnknownOption
        );
        assert_eq!(
            registry.answer(&probe, &second, "yes"),
            ProviderAnswerResult::Resolved
        );
        assert_eq!(probe.resolved.lock().unwrap().len(), 2);
    }

    /// A key that parses to an issued number but is not the issued string
    /// (`+0`, `00`) does not answer or cancel that registration.
    #[test]
    fn only_the_exact_issued_key_is_accepted() {
        let registry = ProviderConfirmations::default();
        let probe = LockProbe::new(&registry);
        let key = registry.register(&request("a"), None).unwrap();
        assert_eq!(key, "0");
        for alias in ["+0", "00", " 0", "0 ", "-0", ""] {
            assert_eq!(
                registry.answer(&probe, alias, "yes"),
                ProviderAnswerResult::UnknownRequest,
                "{alias:?}"
            );
            assert!(!registry.cancel(&probe, alias), "{alias:?}");
        }
        assert!(probe.resolved.lock().unwrap().is_empty());
        assert_eq!(
            registry.answer(&probe, &key, "yes"),
            ProviderAnswerResult::Resolved
        );
    }

    /// Provider that records whether the registry lock was held while it was
    /// asked to resolve.
    struct LockProbe<'a> {
        registry: &'a ProviderConfirmations,
        lock_was_held: Mutex<Vec<bool>>,
        /// Provider request ids that got an outcome.
        resolved: Mutex<Vec<String>>,
    }

    impl<'a> LockProbe<'a> {
        fn new(registry: &'a ProviderConfirmations) -> Self {
            Self {
                registry,
                lock_was_held: Mutex::new(Vec::new()),
                resolved: Mutex::new(Vec::new()),
            }
        }
    }

    impl AiProvider for LockProbe<'_> {
        fn send(
            &self,
            _context: ssh_manager_core::ai::RedactedContext,
        ) -> std::pin::Pin<Box<dyn futures::Stream<Item = ssh_manager_core::ai::AiEvent> + Send>>
        {
            Box::pin(futures::stream::empty())
        }

        fn resolve_confirmation(&self, request_id: &str, _outcome: ConfirmationOutcome) {
            self.resolved.lock().unwrap().push(request_id.to_string());
            let held = self.registry.inner.try_lock().is_err();
            self.lock_was_held.lock().unwrap().push(held);
        }
    }

    /// The check and the resolve are one step under the lock, so a concurrent
    /// `register` of the same id cannot slip in between.
    #[test]
    fn refuse_unless_open_resolves_under_the_registry_lock() {
        let registry = ProviderConfirmations::default();
        let probe = LockProbe::new(&registry);
        registry.register(&request("a"), None).unwrap();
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
        let probe = LockProbe::new(&registry);
        let a = registry.register(&request("a"), None).unwrap();
        assert_eq!(
            registry.answer(&probe, &a, "yes"),
            ProviderAnswerResult::Resolved
        );
        let b = registry.register(&request("b"), None).unwrap();
        assert!(registry.cancel(&probe, &b));
        let c = registry.register(&request("c"), None).unwrap();
        assert_eq!(registry.cancel_all(&probe), vec![c]);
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
        let probe = LockProbe::new(&registry);
        let mut keys = Vec::new();
        for id in ["a", "b"] {
            let guard = reporting.begin(
                PendingRequestKind::ActionConfirmation(ActionCategory::Provider),
                RequestSource::AiChat,
                None,
            );
            keys.push(registry.register(&request(id), Some(guard)).unwrap());
        }
        assert_eq!(recorder.pending().len(), 2);
        assert!(recorder.ended().is_empty());
        assert_eq!(
            registry.answer(&probe, &keys[0], "yes"),
            ProviderAnswerResult::Resolved
        );
        assert_eq!(recorder.ended().len(), 1);
        assert!(registry.cancel(&probe, &keys[1]));
        assert!(!registry.cancel(&probe, &keys[1]), "already settled");
        let mut ended = recorder.ended();
        ended.sort();
        let mut pending: Vec<_> = recorder.pending().iter().map(|p| p.id).collect();
        pending.sort();
        assert_eq!(ended, pending, "each request ended exactly once");
    }
}
