//! The delivered notifications of one backend, by request id.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use app_logic::pending_request_notifier::PendingRequestId;
use ssh_manager_core::sync::lock_tolerating_poison;

pub(super) struct Handles<H> {
    map: Mutex<HashMap<PendingRequestId, Arc<H>>>,
}

impl<H> Default for Handles<H> {
    fn default() -> Self {
        Self {
            map: Mutex::default(),
        }
    }
}

impl<H> Handles<H> {
    /// Keeps `handle` for `id`; returns the handle it replaces.
    pub(super) fn insert(&self, id: PendingRequestId, handle: Arc<H>) -> Option<Arc<H>> {
        lock_tolerating_poison(&self.map).insert(id, handle)
    }

    pub(super) fn take(&self, id: PendingRequestId) -> Option<Arc<H>> {
        lock_tolerating_poison(&self.map).remove(&id)
    }

    /// Forgets `id` only while it still maps to `handle` (a newer
    /// notification for the same id stays).
    pub(super) fn forget(&self, id: PendingRequestId, handle: &Arc<H>) {
        let mut map = lock_tolerating_poison(&self.map);
        if map.get(&id).is_some_and(|h| Arc::ptr_eq(h, handle)) {
            map.remove(&id);
        }
    }

    pub(super) fn take_all(&self) -> Vec<Arc<H>> {
        lock_tolerating_poison(&self.map)
            .drain()
            .map(|(_, h)| h)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_returns_the_handle_of_that_id_only_once() {
        let handles = Handles::<&str>::default();
        let (a, b) = (PendingRequestId::new_v4(), PendingRequestId::new_v4());
        handles.insert(a, Arc::new("a"));
        handles.insert(b, Arc::new("b"));
        assert_eq!(handles.take(a).as_deref(), Some(&"a"));
        assert!(handles.take(a).is_none());
        assert_eq!(handles.take(b).as_deref(), Some(&"b"));
    }

    #[test]
    fn take_all_empties_the_map() {
        let handles = Handles::<u8>::default();
        handles.insert(PendingRequestId::new_v4(), Arc::new(1));
        handles.insert(PendingRequestId::new_v4(), Arc::new(2));
        let mut all: Vec<u8> = handles.take_all().iter().map(|h| **h).collect();
        all.sort_unstable();
        assert_eq!(all, [1, 2]);
        assert!(handles.take_all().is_empty());
    }

    #[test]
    fn forget_keeps_a_newer_handle_for_the_same_id() {
        let handles = Handles::<u8>::default();
        let id = PendingRequestId::new_v4();
        let old = Arc::new(1);
        handles.insert(id, old.clone());
        let replaced = handles.insert(id, Arc::new(2));
        assert!(replaced.is_some_and(|h| Arc::ptr_eq(&h, &old)));
        handles.forget(id, &old);
        assert_eq!(handles.take(id).as_deref(), Some(&2));
    }
}
