//! Generisches Register für wartende Bestätigungen (Host-Key-Trust,
//! Aktions-Freigabe) — je ein `oneshot`-Kanal pro wartendem Vorgang statt
//! Busy-Waiting/Polling (Aufgabenstellung Teil 2, Punkt 2/4). Ein
//! gemeinsamer generischer Typ statt zweier fast identischer
//! Kopien für `HostKeyUserDecision`/`ActionUserDecision`.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use tokio::sync::oneshot;

use ssh_manager_core::sync::lock_tolerating_poison;

/// Spec 0068, Teil 5b: Identität EINER Registrierung. Derselbe Schlüssel
/// kann neu registriert werden (Host-Key: `connect()`-Retry unter derselben
/// `SessionId`); wer aufgibt, räumt über [`ConfirmationRegistry::
/// cancel_if_current`] nur den Eintrag mit SEINER Generation ab, nie einen
/// inzwischen neu registrierten.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistrationGeneration(u64);

impl RegistrationGeneration {
    /// Issue #37: der rohe Zählerwert — als `promptId` in
    /// `host-key-verification-needed`/`-ended`, damit das Frontend zwei
    /// Abfragen unter derselben `SessionId` (Retry) auseinanderhält. Reine
    /// Kennung, keine Berechtigung: `confirm_host_key` prüft sie nicht.
    pub fn as_u64(self) -> u64 {
        self.0
    }
}

pub struct ConfirmationRegistry<K, T> {
    /// Spec 0088, A2.2: Alle Zugriffe laufen über
    /// [`lock_tolerating_poison`] statt `lock().unwrap()`. Grund: Das
    /// Abräumen eines aufgegebenen Wartens passiert im `Drop` von
    /// `orchestration::pending_confirmation::ConfirmationCleanup` — und ein
    /// Panic in einem `Drop` während des Abwickelns eines anderen Panics
    /// bricht den Prozess ab. Der geschützte Wert ist eine `HashMap`, jede
    /// einzelne Operation darauf ist in sich abgeschlossen; eine Vergiftung
    /// sagt hier nichts über einen halbfertigen Zwischenzustand aus. Die
    /// öffentliche API bleibt davon unberührt.
    pending: Mutex<HashMap<K, (RegistrationGeneration, oneshot::Sender<T>)>>,
    next_generation: AtomicU64,
    /// Issue #1632: values that arrived for a key before it was registered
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
    pub fn new() -> Self {
        Self::default()
    }

    /// Registriert `key` als wartend und liefert den `Receiver`, auf den
    /// der Aufrufer awaitet. Ein evtl. bereits vorhandener Eintrag für
    /// denselben `key` wird ersetzt (dessen `Sender` wird gedroppt, der
    /// dortige `.await` bricht mit einem `RecvError` ab) — kann bei
    /// `connect()`-Retries nach `trust()` vorkommen (neuer Verbindungs-
    /// versuch registriert unter derselben `SessionId` neu).
    pub fn register(&self, key: K) -> oneshot::Receiver<T> {
        self.register_tracked(key).1
    }

    /// Wie [`Self::register`], liefert zusätzlich die Generation dieser
    /// Registrierung für [`Self::cancel_if_current`] (Spec 0068, Teil 5b).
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
    /// (issue #1632: a cancel between approval and the start of the command
    /// must not get lost). Returns whether it was delivered right away.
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
    /// will ever pick up (issue #1652: the action ended without registering).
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

    /// Löst die wartende Bestätigung für `key` auf. Fehler, falls keine
    /// Bestätigung (mehr) aussteht — z. B. doppelter `respond_to_action`-
    /// Aufruf für dieselbe `action_id`, oder der wartende Vorgang wurde
    /// bereits anderweitig beendet (Session getrennt, App beendet).
    pub fn resolve(&self, key: &K, value: T) -> Result<(), String> {
        let sender = lock_tolerating_poison(&self.pending)
            .remove(key)
            .map(|(_, sender)| sender)
            .ok_or_else(|| "keine wartende Bestätigung für diese ID gefunden".to_string())?;
        sender
            .send(value)
            .map_err(|_| "der wartende Vorgang wurde bereits beendet".to_string())
    }

    /// Entfernt `key` aus der Warteliste, ohne eine Bestätigung zu senden —
    /// für den Fall, dass der WARTENDE selbst aufgibt (Spec 0046, Fund 4:
    /// ein Backend-Timeout auf einen `Receiver`, den niemand mehr abwartet,
    /// sobald diese Funktion zurückkehrt), statt dass ein Antwortender
    /// (`resolve`) den Eintrag abräumt. Ohne dieses aktive Aufräumen bliebe
    /// der `Sender` verwaist in der Map — kein Speicherleck in dem Sinne,
    /// dass irgendetwas wächst, aber ein toter Eintrag, der nie wieder
    /// gebraucht wird. Best-effort: fehlt der Eintrag bereits (z. B. eine
    /// seltene Race mit einem gleichzeitigen `resolve()`), passiert
    /// nichts.
    ///
    /// **Vorsicht bei Schlüsseln, die erneut registriert werden können**
    /// (spec-reviewer-Fund, Review dieses Schritts): `register()`s eigener
    /// Kommentar oben beschreibt genau diesen Fall für die Host-Key-
    /// Registry (`SessionId`, `connect()`-Retry registriert unter
    /// demselben Schlüssel neu). Ein `cancel(key)`, das nach so einer
    /// Neu-Registrierung noch für den ALTEN Wartenden ausgeführt wird,
    /// würde den NEUEN Eintrag entfernen, ohne dass dessen `Receiver`
    /// davon weiß — der neue Wartende würde dann selbst ewig hängen.
    /// Aktuell (Spec 0046, Fund 4) ruft nur die `ActionId`-Instanz dieser
    /// Registry `cancel()` auf, wo `action_id`s nie wiederverwendet
    /// werden — kein betroffener Aufrufer heute. Vor einer Wiederverwendung
    /// auf einem Schlüsseltyp mit Neu-Registrierung (z. B. Host-Key/
    /// `SessionId`) erst prüfen, ob eine Identitätsprüfung (z. B. über
    /// einen bei `register()` mit ausgegebenen Generation-Zähler) nötig
    /// wird. → Genau das ist [`Self::cancel_if_current`] (Spec 0068,
    /// Teil 5b); die Host-Key-Registry nutzt nur diese Variante.
    pub fn cancel(&self, key: &K) {
        lock_tolerating_poison(&self.pending).remove(key);
    }

    /// Spec 0068, Teil 5b: entfernt `key` nur, wenn der Eintrag noch aus
    /// der Registrierung `generation` stammt. Ein inzwischen (z. B. durch
    /// einen `connect()`-Retry) neu registrierter Eintrag bleibt unberührt.
    /// Liefert, ob etwas entfernt wurde.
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

    /// Nur für Tests: ob für `key` noch ein wartender Eintrag existiert —
    /// unterscheidet "aktiv abgeräumt" (`cancel`) von "der `Receiver` wurde
    /// nur beiläufig gedroppt" (beides lässt ein späteres `resolve()`
    /// gleich fehlschlagen, s. Spec 0046 Fund 4, aber nur Ersteres räumt
    /// den Eintrag selbst aus der Map). Spec 0084, A5: auch von
    /// `app-shell`s Tests gebraucht (`commands::connect`), deshalb hinter
    /// `test-support` statt reinem `#[cfg(test)]`.
    ///
    /// Issue #1020: also used by production code (`get_chat_resync`), so no
    /// longer test-only.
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

    /// Spec 0088, T6c (A2.2, gegen `33d0501` rot): Ist die interne Sperre
    /// vergiftet, verhält sich die Registry wie ohne Vergiftung.
    ///
    /// Heute panickte vor allem `cancel` — und genau das läuft seit Spec
    /// 0088 im `Drop` des Wartenden. Ein Panic dort, während bereits ein
    /// anderer Panic abgewickelt wird, bräche den Prozess ab.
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
