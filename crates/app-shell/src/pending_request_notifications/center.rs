//! The logic of the macOS backend, independent of the OS: the notification
//! identifier of a request and which identifiers to remove. The OS side
//! (`UNUserNotificationCenter`) sits behind [`Center`], so a fake covers this
//! on every platform.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use app_logic::pending_request_notifier::PendingRequestId;
use ssh_manager_core::sync::lock_tolerating_poison;

use super::NotificationBackend;

const IDENTIFIER_PREFIX: &str = "smart-ssh.pending-request.";

/// The notification identifier of request `id`.
pub(super) fn identifier(id: PendingRequestId) -> String {
    format!("{IDENTIFIER_PREFIX}{id}")
}

/// The request a notification identifier belongs to; `None` for any other
/// identifier.
pub(super) fn request_id(identifier: &str) -> Option<PendingRequestId> {
    PendingRequestId::parse_str(identifier.strip_prefix(IDENTIFIER_PREFIX)?).ok()
}

/// The callback with the answer of the authorization prompt.
pub(super) type Done = Box<dyn FnOnce(bool) + Send>;

/// What the OS notification center offers.
pub(super) trait Center: Send + Sync {
    /// Asks for authorization and calls `done(granted)` once the user (or an
    /// earlier decision) has answered. Called before the first notification only.
    fn request_authorization(&self, done: Done);
    /// Reports, once per run and without content (Spec 0094), that
    /// notifications are not authorized.
    fn authorization_denied(&self);
    fn add(&self, identifier: &str, title: &str, body: &str);
    /// Removes the delivered and the pending notifications of these identifiers.
    fn remove(&self, identifiers: &[String]);
}

/// What is known about the authorization.
enum Authorization {
    /// Not asked yet.
    Unasked,
    /// Asked, no answer yet: notifications wait in `queued`.
    Asked,
    Granted,
    Denied,
}

struct State {
    authorization: Authorization,
    /// Notifications shown while the authorization is unanswered.
    queued: Vec<(PendingRequestId, String, String)>,
    /// Requests with a notification, to remove them all at once.
    shown: HashSet<PendingRequestId>,
}

pub(super) struct CenterBackend<C: Center> {
    center: Arc<C>,
    state: Arc<Mutex<State>>,
}

impl<C: Center + 'static> CenterBackend<C> {
    pub(super) fn new(center: C) -> Self {
        Self {
            center: Arc::new(center),
            state: Arc::new(Mutex::new(State {
                authorization: Authorization::Unasked,
                queued: Vec::new(),
                shown: HashSet::new(),
            })),
        }
    }
}

impl<C: Center + 'static> NotificationBackend for CenterBackend<C> {
    fn show(&self, id: PendingRequestId, title: &str, body: &str) {
        let mut state = lock_tolerating_poison(&self.state);
        match state.authorization {
            // Without authorization `add` fails every time: not called.
            Authorization::Denied => return,
            Authorization::Granted => {
                state.shown.insert(id);
                // The same identifier replaces a notification of the same request.
                self.center.add(&identifier(id), title, body);
                return;
            }
            Authorization::Asked => {}
            Authorization::Unasked => {
                state.authorization = Authorization::Asked;
                let center = self.center.clone();
                let shared = self.state.clone();
                // The answer may come before `request_authorization` returns,
                // so the lock is released first (see below).
                let done = Box::new(move |granted: bool| {
                    let mut state = lock_tolerating_poison(&shared);
                    let queued = std::mem::take(&mut state.queued);
                    if granted {
                        state.authorization = Authorization::Granted;
                        for (id, title, body) in queued {
                            // A request that ended meanwhile is not shown.
                            if state.shown.contains(&id) {
                                center.add(&identifier(id), &title, &body);
                            }
                        }
                    } else {
                        state.authorization = Authorization::Denied;
                        state.shown.clear();
                        drop(state);
                        center.authorization_denied();
                    }
                });
                state.shown.insert(id);
                state.queued.push((id, title.to_owned(), body.to_owned()));
                drop(state);
                self.center.request_authorization(done);
                return;
            }
        }
        state.shown.insert(id);
        state.queued.push((id, title.to_owned(), body.to_owned()));
    }

    fn remove(&self, id: PendingRequestId) {
        let mut state = lock_tolerating_poison(&self.state);
        state.shown.remove(&id);
        state.queued.retain(|(queued, ..)| *queued != id);
        drop(state);
        self.center.remove(&[identifier(id)]);
    }

    fn remove_all(&self) {
        let mut state = lock_tolerating_poison(&self.state);
        state.queued.clear();
        let ids: Vec<String> = state.shown.drain().map(identifier).collect();
        drop(state);
        if !ids.is_empty() {
            self.center.remove(&ids);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Default)]
    struct Fake {
        log: Mutex<Vec<String>>,
        /// The answer of the authorization prompt, when it is given.
        pending: Mutex<Option<Done>>,
        denied_reports: Mutex<usize>,
    }

    impl Fake {
        fn answer(&self, granted: bool) {
            let done = self.pending.lock().unwrap().take().expect("asked");
            done(granted);
        }
    }

    impl Center for Arc<Fake> {
        fn request_authorization(&self, done: Done) {
            self.log.lock().unwrap().push("auth".into());
            *self.pending.lock().unwrap() = Some(done);
        }
        fn authorization_denied(&self) {
            *self.denied_reports.lock().unwrap() += 1;
        }
        fn add(&self, identifier: &str, _title: &str, _body: &str) {
            self.log.lock().unwrap().push(format!("add {identifier}"));
        }
        fn remove(&self, identifiers: &[String]) {
            let mut ids = identifiers.to_vec();
            ids.sort();
            self.log
                .lock()
                .unwrap()
                .push(format!("remove {}", ids.join(",")));
        }
    }

    fn backend() -> (CenterBackend<Arc<Fake>>, Arc<Fake>) {
        let fake = Arc::new(Fake::default());
        (CenterBackend::new(fake.clone()), fake)
    }

    fn log(fake: &Fake) -> Vec<String> {
        fake.log.lock().unwrap().clone()
    }

    #[test]
    fn identifier_maps_back_to_the_request_id() {
        let id = PendingRequestId::new_v4();
        assert_eq!(request_id(&identifier(id)), Some(id));
    }

    #[test]
    fn foreign_identifiers_belong_to_no_request() {
        assert_eq!(request_id("something-else"), None);
        assert_eq!(request_id("smart-ssh.pending-request."), None);
        assert_eq!(request_id("smart-ssh.pending-request.not-a-uuid"), None);
        let id = PendingRequestId::new_v4();
        assert_eq!(request_id(&format!("other.{id}")), None);
    }

    #[test]
    fn authorization_is_asked_once_and_notifications_wait_for_the_answer() {
        let (backend, fake) = backend();
        let (a, b) = (PendingRequestId::new_v4(), PendingRequestId::new_v4());
        backend.show(a, "t", "b");
        backend.show(b, "t", "b");
        assert_eq!(log(&fake), ["auth".to_string()], "no add before the answer");
        fake.answer(true);
        let mut got = log(&fake);
        got[1..].sort();
        let mut want = [
            format!("add {}", identifier(a)),
            format!("add {}", identifier(b)),
        ];
        want.sort();
        assert_eq!(got[0], "auth");
        assert_eq!(got[1..], want[..]);
        // Granted: later requests are added at once.
        let c = PendingRequestId::new_v4();
        backend.show(c, "t", "b");
        assert_eq!(log(&fake).last(), Some(&format!("add {}", identifier(c))));
        assert_eq!(*fake.denied_reports.lock().unwrap(), 0);
    }

    #[test]
    fn denied_authorization_adds_nothing_and_is_reported_once() {
        let (backend, fake) = backend();
        for _ in 0..3 {
            backend.show(PendingRequestId::new_v4(), "t", "b");
        }
        fake.answer(false);
        for _ in 0..3 {
            backend.show(PendingRequestId::new_v4(), "t", "b");
        }
        assert_eq!(log(&fake), ["auth".to_string()], "no add while denied");
        assert_eq!(*fake.denied_reports.lock().unwrap(), 1);
    }

    #[test]
    fn a_request_that_ended_before_the_answer_is_not_added() {
        let (backend, fake) = backend();
        let (a, b) = (PendingRequestId::new_v4(), PendingRequestId::new_v4());
        backend.show(a, "t", "b");
        backend.show(b, "t", "b");
        backend.remove(a);
        fake.answer(true);
        let log = log(&fake);
        assert!(!log.contains(&format!("add {}", identifier(a))));
        assert!(log.contains(&format!("add {}", identifier(b))));
    }

    #[test]
    fn remove_removes_the_identifier_of_that_request_only() {
        let (backend, fake) = backend();
        let (a, b) = (PendingRequestId::new_v4(), PendingRequestId::new_v4());
        backend.show(a, "t", "b");
        fake.answer(true);
        backend.show(b, "t", "b");
        backend.remove(a);
        assert_eq!(
            log(&fake).last(),
            Some(&format!("remove {}", identifier(a)))
        );
        // `b` is still removed by `remove_all`.
        backend.remove_all();
        assert_eq!(
            log(&fake).last(),
            Some(&format!("remove {}", identifier(b)))
        );
    }

    #[test]
    fn remove_all_removes_every_shown_request_once() {
        let (backend, fake) = backend();
        let (a, b) = (PendingRequestId::new_v4(), PendingRequestId::new_v4());
        backend.show(a, "t", "b");
        fake.answer(true);
        backend.show(b, "t", "b");
        backend.remove_all();
        let mut want = [identifier(a), identifier(b)];
        want.sort();
        assert_eq!(
            log(&fake).last(),
            Some(&format!("remove {}", want.join(",")))
        );
        let before = log(&fake).len();
        backend.remove_all();
        assert_eq!(log(&fake).len(), before, "nothing left to remove");
    }
}
