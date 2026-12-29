//! Generic registry of confirmations that are waiting for an answer (host-key
//! trust, action approval): one `oneshot` channel per waiting operation
//! instead of polling. One generic type serves both
//! `HostKeyUserDecision` and `ActionUserDecision`.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use tokio::sync::oneshot;

use ssh_manager_core::sync::lock_tolerating_poison;

/// Identity of ONE registration (Spec 0068). The same key can be registered
/// again (host key: a `connect()` retry under the same `SessionId`); a waiter
/// that gives up removes only the entry of ITS generation via
/// [`ConfirmationRegistry::cancel_if_current`], never one registered since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistrationGeneration(u64);

impl RegistrationGeneration {
    /// The raw counter value, sent as `promptId` in
    /// `host-key-verification-needed`/`-ended` so that the frontend can tell
    /// two prompts under the same `SessionId` (retry) apart. The answer
    /// carries it back (`confirm_host_key`, checked by
    /// [`ConfirmationRegistry::resolve_if_current`]) so it applies only to
    /// the prompt the user saw.
    pub fn as_u64(self) -> u64 {
        self.0
    }

    /// The generation a prompt id received from the frontend stands for.
    pub fn from_u64(raw: u64) -> Self {
        Self(raw)
    }
}

/// Why [`ConfirmationRegistry::resolve_if_current`] did not deliver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveRefusal {
    /// Nothing waits for the key (any more), or the waiter is gone.
    NotPending(String),
    /// Another registration waits for the key: the answer belonged to an
    /// older prompt and was discarded; the current registration stays.
    Superseded,
}

/// Waiting confirmations by key `K`, each answered with a value of type `T`.
pub struct ConfirmationRegistry<K, T> {
    /// All access goes through [`lock_tolerating_poison`] (Spec 0088, A2.2):
    /// a waiter that gave up is removed in the `Drop` of
    /// `orchestration::pending_confirmation::ConfirmationCleanup`, and a
    /// panic in a `Drop` during unwinding aborts the process. The map is only
    /// changed by self-contained operations, so poisoning says nothing about
    /// a half-finished state.
    pending: Mutex<HashMap<K, (RegistrationGeneration, oneshot::Sender<T>)>>,
    next_generation: AtomicU64,
    /// Values that arrived for a key before it was registered
    /// (see [`ConfirmationRegistry::resolve_or_remember`]); delivered by the
    /// next `register*` of that key.
    remembered: Mutex<HashMap<K, T>>,
}

impl<K: Eq + Hash, T> Default for ConfirmationRegistry<K, T> {
    fn default() -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
            next_generation: AtomicU64::new(0),
            remembered: Mutex::new(HashMap::new()),
        }
    }
}

impl<K: Eq + Hash, T> ConfirmationRegistry<K, T> {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `key` as waiting and returns the `Receiver` the caller
    /// awaits. An existing entry for the same `key` is replaced (its `Sender`
    /// is dropped, so that `.await` ends with a `RecvError`); this happens when
    /// a `connect()` retry registers again under the same `SessionId`. A value
    /// remembered by [`Self::resolve_or_remember`] is delivered at once.
    pub fn register(&self, key: K) -> oneshot::Receiver<T> {
        self.register_tracked(key).1
    }

    /// Like [`Self::register`], also returns the generation of this
    /// registration for [`Self::cancel_if_current`] (Spec 0068).
    pub fn register_tracked(&self, key: K) -> (RegistrationGeneration, oneshot::Receiver<T>) {
        let (tx, rx) = oneshot::channel();
        let generation =
            RegistrationGeneration(self.next_generation.fetch_add(1, Ordering::Relaxed));
        // Lock order `pending` → `remembered`, same as `resolve_or_remember`.
        let mut pending = lock_tolerating_poison(&self.pending);
        let remembered = lock_tolerating_poison(&self.remembered).remove(&key);
        if let Some(value) = remembered {
            // A fresh channel: the receiver is alive, so this cannot fail.
            // Already resolved, so nothing is left to wait for in `pending`.
            let _ = tx.send(value);
            return (generation, rx);
        }
        pending.insert(key, (generation, tx));
        (generation, rx)
    }

    /// Like [`Self::resolve`], but when nothing is registered for `key` yet,
    /// the value is kept and handed to the next registration of `key`
    /// (a cancel between approval and the start of the command must not get
    /// lost). Returns whether it was delivered right away.
    pub fn resolve_or_remember(&self, key: K, value: T) -> bool {
        let mut pending = lock_tolerating_poison(&self.pending);
        if let Some((_, sender)) = pending.remove(&key) {
            return sender.send(value).is_ok();
        }
        // Held while `pending` is locked, so a concurrent `register` either
        // sees the value or is seen by the `pending` lookup above.
        lock_tolerating_poison(&self.remembered).insert(key, value);
        false
    }

    /// Drops a value kept by [`Self::resolve_or_remember`] that no registration
    /// will ever pick up (the action ended without registering).
    /// Lock order `pending` → `remembered`, like the other methods.
    pub fn forget(&self, key: &K) {
        let _pending = lock_tolerating_poison(&self.pending);
        lock_tolerating_poison(&self.remembered).remove(key);
    }

    /// Number of values kept for a later registration (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn remembered_len(&self) -> usize {
        lock_tolerating_poison(&self.remembered).len()
    }

    /// Resolves the waiting confirmation for `key`. Errors when none is
    /// waiting (any more): a duplicate `respond_to_action` for the same
    /// `action_id`, or the waiting operation ended otherwise (session
    /// disconnected, app closing).
    pub fn resolve(&self, key: &K, value: T) -> Result<(), String> {
        let sender = lock_tolerating_poison(&self.pending)
            .remove(key)
            .map(|(_, sender)| sender)
            .ok_or_else(|| "keine wartende Bestätigung für diese ID gefunden".to_string())?;
        sender
            .send(value)
            .map_err(|_| "der wartende Vorgang wurde bereits beendet".to_string())
    }

    /// Like [`Self::resolve`], but only for the registration `generation`
    /// (the prompt the user answered). A registration made since stays
    /// pending and gets no answer.
    pub fn resolve_if_current(
        &self,
        key: &K,
        generation: RegistrationGeneration,
        value: T,
    ) -> Result<(), ResolveRefusal> {
        let mut pending = lock_tolerating_poison(&self.pending);
        match pending.get(key) {
            None => {
                return Err(ResolveRefusal::NotPending(
                    "keine wartende Bestätigung für diese ID gefunden".to_string(),
                ))
            }
            Some((current, _)) if *current != generation => return Err(ResolveRefusal::Superseded),
            Some(_) => {}
        }
        let (_, sender) = pending.remove(key).expect("entry checked above");
        drop(pending);
        sender.send(value).map_err(|_| {
            ResolveRefusal::NotPending("der wartende Vorgang wurde bereits beendet".to_string())
        })
    }

    /// Removes `key` without sending an answer, for a waiter that gives up
    /// itself (a backend timeout on a `Receiver` nobody awaits any more) so
    /// that no dead `Sender` stays in the map. Best effort: nothing happens if
    /// the entry is already gone (e.g. a race with `resolve`).
    ///
    /// Only for keys that are never registered again: a `cancel` that runs for
    /// the OLD waiter after a re-registration would remove the NEW entry and
    /// leave its waiter hanging. For such keys (host key / `SessionId`) use
    /// [`Self::cancel_if_current`]; the action registry uses it as well.
    pub fn cancel(&self, key: &K) {
        lock_tolerating_poison(&self.pending).remove(key);
    }

    /// Removes `key` only if the entry still comes from the registration
    /// `generation` (Spec 0068); an entry registered since (e.g. by a
    /// `connect()` retry) stays. Returns whether something was removed.
    pub fn cancel_if_current(&self, key: &K, generation: RegistrationGeneration) -> bool {
        let mut pending = lock_tolerating_poison(&self.pending);
        if pending
            .get(key)
            .is_some_and(|(current, _)| *current == generation)
        {
            pending.remove(key);
            true
        } else {
            false
        }
    }

    /// Whether an entry is still waiting for `key`. Distinguishes "removed
    /// actively" (`cancel`) from "the `Receiver` was merely dropped" (both make
    /// a later `resolve` fail, but only the former removes the map entry).
    /// Production code uses it too (`get_chat_resync`).
    pub fn contains(&self, key: &K) -> bool {
        lock_tolerating_poison(&self.pending).contains_key(key)
    }
}

/// Stable error code for [`resolve_action_confirmation`] when no
/// confirmation is waiting for the id (issue #628: expired or already
/// answered). The frontend switches the card to its "expired" state.
pub const ACTION_CONFIRMATION_UNKNOWN: &str = "ACTION_CONFIRMATION_UNKNOWN";

/// Resolves a pending action confirmation. An unknown id (expired after the
/// timeout, already answered, flow ended) is logged as WARN — id only, never
/// note content — and returned with the distinct code
/// [`ACTION_CONFIRMATION_UNKNOWN`].
pub fn resolve_action_confirmation(
    registry: &ConfirmationRegistry<crate::state::ActionId, crate::dto::ActionUserDecision>,
    action_id: &crate::state::ActionId,
    decision: crate::dto::ActionUserDecision,
) -> Result<(), crate::error::CommandError> {
    registry.resolve(action_id, decision).map_err(|err| {
        tracing::warn!(
            ?action_id,
            "respond_to_action for an unknown or expired action confirmation"
        );
        crate::error::CommandError::with_code(err, ACTION_CONFIRMATION_UNKNOWN)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #1632: a value sent before the registration reaches it.
    #[test]
    fn test_resolve_or_remember_before_and_after_registration() {
        let registry: ConfirmationRegistry<u8, ()> = ConfirmationRegistry::new();
        assert!(!registry.resolve_or_remember(1, ()));
        let mut early = registry.register(1);
        assert!(early.try_recv().is_ok(), "remembered value delivered");
        let mut later = registry.register(2);
        assert!(registry.resolve_or_remember(2, ()));
        assert!(later.try_recv().is_ok());
        let mut other = registry.register(3);
        assert!(other.try_recv().is_err(), "nothing remembered for key 3");
    }

    /// Spec 0068, Teil 5b — die bekannte Falle: gibt ein ALTER Wartender
    /// auf, nachdem derselbe Schlüssel neu registriert wurde, darf sein
    /// Aufräumen den NEUEN Eintrag nicht entfernen.
    #[tokio::test]
    async fn test_cancel_if_current_never_removes_a_re_registered_entry() {
        let registry: ConfirmationRegistry<u32, &'static str> = ConfirmationRegistry::new();
        let (old_generation, _old_rx) = registry.register_tracked(7);
        let (new_generation, new_rx) = registry.register_tracked(7);
        assert_ne!(old_generation, new_generation);

        assert!(!registry.cancel_if_current(&7, old_generation));
        assert!(registry.contains(&7), "neuer Eintrag muss bleiben");

        registry
            .resolve(&7, "trust")
            .expect("neuer Wartender muss erreichbar bleiben");
        let value = tokio::time::timeout(std::time::Duration::from_secs(5), new_rx)
            .await
            .expect("darf nicht hängen")
            .expect("Sender darf nicht gedroppt sein");
        assert_eq!(value, "trust");
    }

    /// Spec 0088, T6c (A2.2): Ist die interne Sperre
    /// vergiftet, verhält sich die Registry wie ohne Vergiftung.
    ///
    /// The cancel methods matter most: they run in the `Drop` of the waiter. A panic there while another panic is
    /// unwinding would abort the process.
    #[tokio::test]
    async fn test_a_poisoned_registry_lock_makes_no_method_panic() {
        let registry: ConfirmationRegistry<u32, &'static str> = ConfirmationRegistry::new();
        ssh_manager_core::sync::poison_for_test(&registry.pending);

        // register: liefert weiterhin einen benutzbaren Empfänger.
        let (generation, rx) = registry.register_tracked(1);
        assert!(registry.contains(&1));

        // resolve: erreicht den Wartenden.
        registry
            .resolve(&1, "ja")
            .expect("resolve muss über eine vergiftete Sperre hinweg zustellen");
        let value = tokio::time::timeout(std::time::Duration::from_secs(5), rx)
            .await
            .expect("darf nicht hängen")
            .expect("Sender darf nicht gedroppt sein");
        assert_eq!(value, "ja");
        assert!(!registry.contains(&1));

        // cancel_if_current: greift nur für die eigene Generation.
        let (own, _rx2) = registry.register_tracked(2);
        assert_ne!(generation, own);
        assert!(!registry.cancel_if_current(&2, generation));
        assert!(registry.contains(&2));
        assert!(registry.cancel_if_current(&2, own));
        assert!(!registry.contains(&2));

        // cancel: entfernt den Eintrag, ein späteres resolve scheitert.
        let _rx3 = registry.register(3);
        registry.cancel(&3);
        assert!(!registry.contains(&3));
        assert!(registry.resolve(&3, "zu spät").is_err());
    }

    #[test]
    fn test_cancel_if_current_removes_its_own_entry() {
        let registry: ConfirmationRegistry<u32, ()> = ConfirmationRegistry::new();
        let (generation, _rx) = registry.register_tracked(7);
        assert!(registry.cancel_if_current(&7, generation));
        assert!(!registry.contains(&7));
        assert!(registry.resolve(&7, ()).is_err());
    }

    #[test]
    fn test_issue_628_unknown_action_id_logs_warn_and_returns_distinct_code() {
        use crate::dto::ActionUserDecision;
        crate::test_support::log_capture::start_recording();
        let registry = ConfirmationRegistry::new();
        let id = uuid::Uuid::new_v4();
        let err = resolve_action_confirmation(&registry, &id, ActionUserDecision::Deny)
            .expect_err("unknown id must fail");
        assert_eq!(err.code, Some(ACTION_CONFIRMATION_UNKNOWN));
        let text = crate::test_support::log_capture::recorded_text();
        assert!(text.contains("WARN"), "{text}");
        assert!(text.contains(&id.to_string()), "{text}");

        // A pending id still resolves normally.
        let _rx = registry.register(id);
        assert!(resolve_action_confirmation(&registry, &id, ActionUserDecision::Deny).is_ok());
    }
}
