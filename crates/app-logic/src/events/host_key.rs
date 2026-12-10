//! `host-key-verification-needed` event (Spec 0100).

use serde::Serialize;

use super::{emit, EventEmitter};
use crate::dto::StoredHostKeyDto;
use crate::event_names as names;
use crate::ids::SessionId;

/// Why the host key needs a decision: first contact or a changed key.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum HostKeyKind {
    Unknown,
    Mismatch,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct HostKeyVerificationNeededPayload {
    session_id: SessionId,
    /// Issue #37: Kennung genau dieser Abfrage (Generation der
    /// Registrierung in `pending_host_key_confirmations`). Ein
    /// `connect()`-Retry kann unter derselben `session_id` eine neue Abfrage
    /// anlegen; `host-key-verification-ended` trägt dieselbe Kennung, damit
    /// das Frontend nur die passende Abfrage schließt.
    prompt_id: u64,
    host: String,
    port: u16,
    kind: HostKeyKind,
    fingerprint: String,
    /// Nur bei `kind: Mismatch` gesetzt. Für den Mismatch-Fall (Spec 0005
    /// Abschnitt 6.3, Warnung „Bekannt"/„Jetzt angeboten") reicht ein
    /// einzelnes `fingerprint`-Feld nicht, um dem Frontend alten und neuen
    /// Fingerprint nebeneinander zeigen zu lassen.
    expected_fingerprint: Option<String>,
    /// Algorithm name of the key the server offers now (e.g.
    /// `ssh-ed25519`); `null` when it cannot be determined. Display-only.
    key_type: Option<String>,
    /// Only for `kind: Mismatch` when the host has no stored key of the
    /// offered algorithm: the keys stored for it (algorithm and
    /// fingerprint), shown as "known". Empty otherwise. Display-only.
    known_keys: Vec<StoredHostKeyDto>,
    /// Name the user gave the saved server this connection belongs to;
    /// `None` when there is none. Display-only: never used for the trust
    /// decision or the known-hosts entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts-export", ts(optional))]
    server_name: Option<String>,
}

/// Asks the UI to let the user verify the host key of `session_id`'s
/// connection. `prompt_id` identifies this prompt; see the payload field.
#[expect(clippy::too_many_arguments, reason = "one argument per input")]
pub fn emit_host_key_verification_needed(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    prompt_id: u64,
    host: String,
    port: u16,
    kind: HostKeyKind,
    fingerprint: String,
    expected_fingerprint: Option<String>,
    key_type: Option<String>,
    known_keys: Vec<StoredHostKeyDto>,
    server_name: Option<String>,
) {
    emit(
        emitter,
        names::HOST_KEY_VERIFICATION_NEEDED,
        &HostKeyVerificationNeededPayload {
            session_id,
            prompt_id,
            host,
            port,
            kind,
            fingerprint,
            expected_fingerprint,
            key_type,
            known_keys,
            server_name,
        },
    );
}

/// Issue #37: warum eine Host-Key-Abfrage im Backend geendet hat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum HostKeyPromptEndReason {
    /// Der Nutzer hat über `confirm_host_key` entschieden.
    Decided,
    /// Frist abgelaufen — gilt als Ablehnung (Spec 0068, Teil 5b).
    TimedOut,
    /// Wartender aufgegeben (Neu-Registrierung, App-Ende) — Abbruch.
    Abandoned,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub(crate) struct HostKeyVerificationEndedPayload {
    session_id: SessionId,
    prompt_id: u64,
    reason: HostKeyPromptEndReason,
}

/// Issue #37: das Backend wartet nicht mehr auf die Abfrage `prompt_id`
/// (jeder Ausgang des Wartens, auch `Decided`). Rein informativ fürs
/// Frontend — schließt dort die passende Abfrage; an der Vertrauens-
/// entscheidung ändert das Ereignis nichts.
pub fn emit_host_key_verification_ended(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    prompt_id: u64,
    reason: HostKeyPromptEndReason,
) {
    emit(
        emitter,
        names::HOST_KEY_VERIFICATION_ENDED,
        &HostKeyVerificationEndedPayload {
            session_id,
            prompt_id,
            reason,
        },
    );
}
