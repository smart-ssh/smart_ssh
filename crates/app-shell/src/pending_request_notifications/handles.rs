//! The delivered notifications of one backend, by request id.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use app_logic::pending_request_notifier::PendingRequestId;
use app_logic::tasks::TaskScope;
use ssh_manager_core::sync::lock_tolerating_poison;

/// The kept handle and the one it replaced.
type Sent<H> = (Arc<H>, Option<Arc<H>>);

struct State<H> {
    delivered: HashMap<PendingRequestId, Arc<H>>,
    /// Sends in flight: the request id and the number of the send. A send
    /// whose entry is gone when it completes was removed meanwhile.
    sending: HashMap<PendingRequestId, u64>,
    next_send: u64,
}

pub(super) struct Handles<H> {
    state: Mutex<State<H>>,
}

impl<H> Default for Handles<H> {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                delivered: HashMap::new(),
                sending: HashMap::new(),
                next_send: 0,
            }),
        }
    }
}

impl<H> Handles<H> {
    /// Keeps `handle` for `id`; returns the handle it replaces.
    #[cfg(test)]
    pub(super) fn insert(&self, id: PendingRequestId, handle: Arc<H>) -> Option<Arc<H>> {
        lock_tolerating_poison(&self.state)
            .delivered
            .insert(id, handle)
    }

    /// Removes the delivered notification of `id` and cancels a send of it
    /// that is still in flight.
    pub(super) fn take(&self, id: PendingRequestId) -> Option<Arc<H>> {
        let mut state = lock_tolerating_poison(&self.state);
        state.sending.remove(&id);
        state.delivered.remove(&id)
    }

    /// Forgets `id` only while it still maps to `handle` (a newer
    /// notification for the same id stays).
    pub(super) fn forget(&self, id: PendingRequestId, handle: &Arc<H>) {
        let mut state = lock_tolerating_poison(&self.state);
        if state
            .delivered
            .get(&id)
            .is_some_and(|h| Arc::ptr_eq(h, handle))
        {
            state.delivered.remove(&id);
        }
    }

    pub(super) fn take_all(&self) -> Vec<Arc<H>> {
        let mut state = lock_tolerating_poison(&self.state);
        state.sending.clear();
        state.delivered.drain().map(|(_, h)| h).collect()
    }

    /// Marks a send for `id` as started; a newer send supersedes an older one.
    fn begin_send(&self, id: PendingRequestId) -> u64 {
        let mut state = lock_tolerating_poison(&self.state);
        let send = state.next_send;
        state.next_send += 1;
        state.sending.insert(id, send);
        send
    }

    /// Ends the send: `Ok((kept, replaced))` while it is still wanted;
    /// `Err(handle)` when the request ended or a newer send took over
    /// meanwhile, so the caller closes the handle.
    fn finish_send(
        &self,
        id: PendingRequestId,
        send: u64,
        handle: Arc<H>,
    ) -> Result<Sent<H>, Arc<H>> {
        let mut state = lock_tolerating_poison(&self.state);
        if state.sending.get(&id) != Some(&send) {
            return Err(handle);
        }
        state.sending.remove(&id);
        let old = state.delivered.insert(id, Arc::clone(&handle));
        Ok((handle, old))
    }

    /// Ends a failed send; `true` while it is still wanted.
    fn fail_send(&self, id: PendingRequestId, send: u64) -> bool {
        let mut state = lock_tolerating_poison(&self.state);
        if state.sending.get(&id) == Some(&send) {
            state.sending.remove(&id);
            return true;
        }
        false
    }
}

/// Sends the notification of `id` in a supervised task, so a hanging
/// notification service never stalls the caller (the request flow).
/// `on_sent` gets the handle that stays (and the one it replaces, to close);
/// `on_failed` runs while the notification is still wanted. A handle of a
/// send that was cancelled meanwhile goes to `discard`.
/// Returns `false` when the scope no longer runs tasks.
pub(super) fn send_in_task<H, E, S, Fut>(
    scope: &TaskScope,
    handles: &Arc<Handles<H>>,
    id: PendingRequestId,
    send: S,
    on_sent: impl FnOnce(Arc<H>, Option<Arc<H>>) + Send + 'static,
    on_failed: impl FnOnce(E) + Send + 'static,
    discard: impl FnOnce(Arc<H>) + Send + 'static,
) -> bool
where
    H: Send + Sync + 'static,
    E: Send + 'static,
    S: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<H, E>> + Send + 'static,
{
    let send_no = handles.begin_send(id);
    let task_handles = Arc::clone(handles);
    let spawned = scope.spawn("pending-request-notification-send", async move {
        match send().await {
            Ok(handle) => match task_handles.finish_send(id, send_no, Arc::new(handle)) {
                Ok((handle, old)) => on_sent(handle, old),
                Err(handle) => discard(handle),
            },
            Err(err) => {
                if task_handles.fail_send(id, send_no) {
                    on_failed(err);
                }
            }
        }
    });
    if !spawned {
        // Nothing runs the send: do not leave a send in flight.
        handles.fail_send(id, send_no);
    }
    spawned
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

#[cfg(test)]
mod send_tests {
    use super::*;
    use app_logic::tasks::TaskSupervisor;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::oneshot;

    type Counter = Arc<AtomicUsize>;

    fn count(c: &Counter) -> impl FnOnce(Arc<u8>) + Send + 'static {
        let c = c.clone();
        move |_| {
            c.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn a_send_that_never_completes_does_not_block_the_caller() {
        let sup = TaskSupervisor::new();
        let scope = sup.app_scope();
        let handles = Arc::new(Handles::<u8>::default());
        let started = send_in_task(
            &scope,
            &handles,
            PendingRequestId::new_v4(),
            std::future::pending::<Result<u8, ()>>,
            |_, _| {},
            |_| {},
            |_| {},
        );
        // Returned at once although the send never ends.
        assert!(started);
    }

    #[tokio::test]
    async fn a_send_that_completes_after_its_request_ended_is_discarded() {
        let sup = TaskSupervisor::new();
        let scope = sup.app_scope();
        let handles = Arc::new(Handles::<u8>::default());
        let id = PendingRequestId::new_v4();
        let (release, gate) = oneshot::channel::<()>();
        let (done_tx, done_rx) = oneshot::channel::<()>();
        let (kept, discarded) = (Counter::default(), Counter::default());
        let (discard_count, done_tx) = (count(&discarded), Mutex::new(Some(done_tx)));
        send_in_task(
            &scope,
            &handles,
            id,
            move || async move {
                let _ = gate.await;
                Ok::<u8, ()>(1)
            },
            {
                let kept = kept.clone();
                move |_, _| {
                    kept.fetch_add(1, Ordering::SeqCst);
                }
            },
            |_| {},
            move |h| {
                discard_count(h);
                if let Some(tx) = lock_tolerating_poison(&done_tx).take() {
                    let _ = tx.send(());
                }
            },
        );
        // The request ends while the send is still in flight.
        assert!(handles.take(id).is_none());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), done_rx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(discarded.load(Ordering::SeqCst), 1);
        assert_eq!(kept.load(Ordering::SeqCst), 0);
        assert!(handles.take(id).is_none());
    }

    #[tokio::test]
    async fn a_completed_send_keeps_its_handle_and_a_failed_one_reports() {
        let sup = TaskSupervisor::new();
        let scope = sup.app_scope();
        let handles = Arc::new(Handles::<u8>::default());
        let (ok_id, bad_id) = (PendingRequestId::new_v4(), PendingRequestId::new_v4());
        let (tx, rx) = oneshot::channel::<&'static str>();
        let tx = Arc::new(Mutex::new(Some(tx)));
        let report =
            move |what: &'static str, tx: Arc<Mutex<Option<oneshot::Sender<&'static str>>>>| {
                if let Some(tx) = lock_tolerating_poison(&tx).take() {
                    let _ = tx.send(what);
                }
            };
        let r2 = report;
        send_in_task(
            &scope,
            &handles,
            ok_id,
            || async { Ok::<u8, ()>(7) },
            move |_, _| report("sent", tx),
            |_| {},
            |_| {},
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), rx)
                .await
                .unwrap()
                .unwrap(),
            "sent"
        );
        assert_eq!(handles.take(ok_id).as_deref(), Some(&7));
        let (tx3, rx3) = oneshot::channel::<&'static str>();
        let tx3 = Arc::new(Mutex::new(Some(tx3)));
        send_in_task(
            &scope,
            &handles,
            bad_id,
            || async { Err::<u8, ()>(()) },
            |_, _| {},
            move |()| r2("failed", tx3),
            |_| {},
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), rx3)
                .await
                .unwrap()
                .unwrap(),
            "failed"
        );
    }

    /// Starts a send that waits for `gate`; returns what ended it.
    fn gated_send(
        scope: &TaskScope,
        handles: &Arc<Handles<u8>>,
        id: PendingRequestId,
        gate: oneshot::Receiver<Result<u8, ()>>,
    ) -> oneshot::Receiver<&'static str> {
        let (tx, rx) = oneshot::channel();
        let tx = Arc::new(Mutex::new(Some(tx)));
        let end = |what: &'static str, tx: Arc<Mutex<Option<oneshot::Sender<&'static str>>>>| {
            if let Some(tx) = lock_tolerating_poison(&tx).take() {
                let _ = tx.send(what);
            }
        };
        let (t1, t2, t3) = (tx.clone(), tx.clone(), tx);
        send_in_task(
            scope,
            handles,
            id,
            || async move { gate.await.unwrap() },
            move |_, _| end("sent", t1),
            move |()| end("failed", t2),
            move |_| end("discarded", t3),
        );
        rx
    }

    async fn ended(rx: oneshot::Receiver<&'static str>) -> &'static str {
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn take_all_cancels_sends_in_flight() {
        let sup = TaskSupervisor::new();
        let handles = Arc::new(Handles::<u8>::default());
        let id = PendingRequestId::new_v4();
        let (release, gate) = oneshot::channel();
        let rx = gated_send(&sup.app_scope(), &handles, id, gate);
        assert!(handles.take_all().is_empty());
        release.send(Ok(1)).unwrap();
        assert_eq!(ended(rx).await, "discarded");
        assert!(handles.take(id).is_none());
    }

    #[tokio::test]
    async fn a_send_that_fails_after_its_request_ended_does_not_fall_back() {
        let sup = TaskSupervisor::new();
        let scope = sup.app_scope();
        let handles = Arc::new(Handles::<u8>::default());
        let (id, other) = (PendingRequestId::new_v4(), PendingRequestId::new_v4());
        let (release, gate) = oneshot::channel();
        let rx = gated_send(&scope, &handles, id, gate);
        handles.take(id);
        release.send(Err(())).unwrap();
        // A later send runs behind the failed one on the same scope; the
        // failed one reported nothing (its channel is dropped unused).
        let (release2, gate2) = oneshot::channel();
        let rx2 = gated_send(&scope, &handles, other, gate2);
        release2.send(Err(())).unwrap();
        assert_eq!(ended(rx2).await, "failed");
        assert!(rx.await.is_err(), "the cancelled send must not report");
    }

    #[tokio::test]
    async fn a_scope_that_runs_no_tasks_leaves_no_send_in_flight() {
        let sup = TaskSupervisor::new();
        let scope = sup.app_scope();
        scope.cancel();
        let handles = Arc::new(Handles::<u8>::default());
        let id = PendingRequestId::new_v4();
        let started = send_in_task(
            &scope,
            &handles,
            id,
            std::future::pending::<Result<u8, ()>>,
            |_, _| {},
            |_| {},
            |_| {},
        );
        assert!(!started);
        assert!(!handles.fail_send(id, 0), "the send entry was removed");
    }
}
