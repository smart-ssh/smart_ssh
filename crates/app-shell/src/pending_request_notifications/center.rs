//! The logic of the macOS backend, independent of the OS: the notification
//! identifier of a request and which identifiers to remove. The OS side
//! (`UNUserNotificationCenter`) sits behind [`Center`], so a fake covers this
//! on every platform.

use std::collections::HashSet;
use std::sync::Mutex;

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

/// What the OS notification center offers.
pub(super) trait Center: Send + Sync {
    /// Asks for authorization (called before the first notification only).
    fn request_authorization(&self);
    fn add(&self, identifier: &str, title: &str, body: &str);
    /// Removes the delivered and the pending notifications of these identifiers.
    fn remove(&self, identifiers: &[String]);
}

pub(super) struct CenterBackend<C: Center> {
    center: C,
    authorization_asked: std::sync::Once,
    /// Requests with a notification, to remove them all at once.
    shown: Mutex<HashSet<PendingRequestId>>,
}

impl<C: Center> CenterBackend<C> {
    pub(super) fn new(center: C) -> Self {
        Self {
            center,
            authorization_asked: std::sync::Once::new(),
            shown: Mutex::new(HashSet::new()),
        }
    }
}

impl<C: Center> NotificationBackend for CenterBackend<C> {
    fn show(&self, id: PendingRequestId, title: &str, body: &str) {
        self.authorization_asked
            .call_once(|| self.center.request_authorization());
        lock_tolerating_poison(&self.shown).insert(id);
        // The same identifier replaces a notification of the same request.
        self.center.add(&identifier(id), title, body);
    }

    fn remove(&self, id: PendingRequestId) {
        lock_tolerating_poison(&self.shown).remove(&id);
        self.center.remove(&[identifier(id)]);
    }

    fn remove_all(&self) {
        let ids: Vec<String> = lock_tolerating_poison(&self.shown)
            .drain()
            .map(identifier)
            .collect();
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
    }

    impl Center for Arc<Fake> {
        fn request_authorization(&self) {
            self.log.lock().unwrap().push("auth".into());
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
    fn authorization_is_asked_once_before_the_first_notification() {
        let (backend, fake) = backend();
        let (a, b) = (PendingRequestId::new_v4(), PendingRequestId::new_v4());
        backend.show(a, "t", "b");
        backend.show(b, "t", "b");
        assert_eq!(
            log(&fake),
            [
                "auth".to_string(),
                format!("add {}", identifier(a)),
                format!("add {}", identifier(b)),
            ]
        );
    }

    #[test]
    fn remove_removes_the_identifier_of_that_request_only() {
        let (backend, fake) = backend();
        let (a, b) = (PendingRequestId::new_v4(), PendingRequestId::new_v4());
        backend.show(a, "t", "b");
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
