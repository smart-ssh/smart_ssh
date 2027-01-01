//! The host key decision of a connect (Spec 0007 §4/§6, Spec 0017, Spec 0069
//! A4, issues #37 and #546, ADR 0007): an unknown or changed key is shown to
//! the user, who trusts or rejects it. Only an explicit `Trust` for exactly
//! the registration (generation) this flow made stores the key, and only if
//! the stored keys still give the finding that was shown; timeout, cancel,
//! abandon and reject never do.

use std::future::Future;

use ssh_manager_core::shared::ServerId;
use ssh_manager_core::ssh::{
    ConnectLog, ConnectStepSnapshot, HostKeyDecision, HostKeyStore, TrustOutcome,
};

use crate::confirmation::{ConfirmationRegistry, RegistrationGeneration, ResolveRefusal};
use crate::dto::HostKeyUserDecision;
use crate::error::{CommandError, CommandResult};
use crate::events::{
    emit_host_key_verification_ended, emit_host_key_verification_needed, EventEmitter, HostKeyKind,
    HostKeyPromptEndReason,
};
use crate::pending_request_notifier::{
    begin_request, PendingRequestKind, PendingRequestNotifier, RequestSource,
};
use crate::session::SessionManager;
use crate::state::SessionId;

/// Error of a connect that was cancelled by the user (`cancel_connect`).
pub fn connect_cancelled_error() -> CommandError {
    CommandError::with_code("Verbindungsaufbau abgebrochen", "SSH_CONNECT_CANCELLED")
}

/// Name of the saved server whose own host key is being checked (display
/// only). `chain` lists `(host, port, saved name)` per hop, jump hosts and
/// target. The prompt only knows `host:port`; the name is returned only when
/// every hop with that address carries the same name, otherwise `None` — a
/// wrong name is worse than none.
pub fn hop_server_name(chain: &[(String, u16, String)], host: &str, port: u16) -> Option<String> {
    let mut names = chain
        .iter()
        .filter(|(h, p, _)| *p == port && h.eq_ignore_ascii_case(host))
        .map(|(_, _, n)| n);
    let first = names.next()?;
    names.all(|n| n == first).then(|| first.clone())
}

/// Code of an answer to a host key prompt that was replaced by a newer one.
pub const HOST_KEY_PROMPT_SUPERSEDED: &str = "HOST_KEY_PROMPT_SUPERSEDED";

/// Applies the user's answer to the prompt `prompt_id` (the id the dialog
/// was opened with). An answer trusts only the prompt it was given for: if a
/// newer connect under the same session id registered another key since, the
/// answer is refused with [`HOST_KEY_PROMPT_SUPERSEDED`], nothing is trusted
/// and the newer prompt stays pending for its own dialog.
pub fn answer_host_key_prompt(
    confirmations: &ConfirmationRegistry<SessionId, HostKeyUserDecision>,
    session_id: SessionId,
    prompt_id: u64,
    decision: HostKeyUserDecision,
) -> CommandResult<()> {
    confirmations
        .resolve_if_current(
            &session_id,
            RegistrationGeneration::from_u64(prompt_id),
            decision,
        )
        .map_err(|refusal| match refusal {
            ResolveRefusal::NotPending(msg) => {
                CommandError::with_code(msg, "CONFIRMATION_NOT_PENDING")
            }
            ResolveRefusal::Superseded => CommandError::with_code(
                "Die Host-Key-Abfrage wurde durch eine neuere ersetzt; bitte die aktuelle beantworten",
                HOST_KEY_PROMPT_SUPERSEDED,
            ),
        })
}

/// Error code of a connect refused while the host key store needs a restart.
pub const HOST_KEYS_RESTART_REQUIRED: &str = "HOST_KEYS_RESTART_REQUIRED";

/// What the flow needs from its surroundings.
pub struct HostKeyFlowContext<'a> {
    pub session_id: SessionId,
    pub server_id: ServerId,
    /// Name of the saved server, shown in the dialog (display-only).
    pub server_name: Option<String>,
    pub host_key_store: &'a dyn HostKeyStore,
    pub confirmations: &'a ConfirmationRegistry<SessionId, HostKeyUserDecision>,
    pub sessions: &'a SessionManager,
    pub emitter: &'a dyn EventEmitter,
    /// The step log of the running attempt.
    pub attempt_log: &'a ConnectLog,
    /// Reports a `connect-progress` snapshot (a no-op without a progress
    /// handle).
    pub progress: &'a (dyn Fn(Vec<ConnectStepSnapshot>) + Sync),
    /// An automatic reconnect never prompts and never trusts (issue #356).
    pub interactive: bool,
    /// How long to wait for the user.
    pub timeout: std::time::Duration,
    /// Issue #1709: where the waiting prompt is reported; `None` = nobody.
    pub pending_requests: Option<&'a std::sync::Arc<dyn PendingRequestNotifier>>,
}

/// Handles `ConnectOutcome::PendingHostKeyConfirmation`. `Ok(())` means the
/// user trusted the key, it is stored, and the caller retries with the same
/// target. If the stored keys changed while the question was open, nothing is
/// stored and the user is asked again with the current finding (a new prompt
/// with its own id and time limit). Every other end is an error that already carries the step log:
/// `SSH_HOST_KEY_NOT_TRUSTED` (automatic reconnect or reject),
/// `SSH_HOST_KEY_CONFIRM_TIMEOUT`, `SSH_CONNECTION_ABANDONED`,
/// `SSH_CONNECT_CANCELLED` (`cancel` resolved while waiting),
/// `HOST_KEYS_RESTART_REQUIRED` (the store could not reload its keys after an
/// import; no further prompt is shown) and the store's own error when the
/// trusted key cannot be written.
pub async fn resolve_pending_host_key(
    ctx: HostKeyFlowContext<'_>,
    host: String,
    port: u16,
    raw_key: Vec<u8>,
    decision: HostKeyDecision,
    cancel: impl Future<Output = ()>,
) -> CommandResult<()> {
    if ctx.host_key_store.restart_required() {
        return Err(restart_required_error(&ctx, &host, port));
    }
    if !ctx.interactive {
        // Issue #356, Spec 0107 §8: an automatic attempt
        // never opens the host key dialog and never trusts
        // a key; the user decides with the Reconnect button.
        tracing::info!(
            session_id = %ctx.session_id,
            host = %host,
            port,
            "automatic reconnect stops: host key needs confirmation",
        );
        return Err(CommandError::with_code(
            format!("Verbindung zu {host}:{port} nicht möglich (Host-Key nicht vertraut)"),
            "SSH_HOST_KEY_NOT_TRUSTED",
        )
        .with_connect_log(ctx.attempt_log.snapshot()));
    }
    tokio::pin!(cancel);
    let mut decision = decision;
    loop {
        let prompt = prompt_for(decision.clone());
        let (generation, rx) = register_and_emit_prompt(&ctx, &host, port, &raw_key, prompt);
        // Issue #1709: reported from the prompt until it is answered and
        // handled, on every path; the name falls back to the host if the key
        // belongs to no saved entry.
        let _notice = ctx.pending_requests.map(|notifier| {
            begin_request(
                notifier,
                ctx.server_name.clone().unwrap_or_else(|| host.clone()),
                PendingRequestKind::HostKey,
                RequestSource::App,
                Some(ctx.session_id),
            )
        });
        match await_decision(&ctx, generation, rx, &host, port, cancel.as_mut()).await? {
            HostKeyUserDecision::Trust => {
                let stored = ctx
                    .host_key_store
                    .trust_if_unchanged(&host, port, &raw_key, &decision);
                // A failed import reload can end the wait as well: neither
                // storing nor asking again would be right then.
                if ctx.host_key_store.restart_required() {
                    return Err(restart_required_error(&ctx, &host, port));
                }
                match stored? {
                    TrustOutcome::Stored => {
                        tracing::info!(session_id = %ctx.session_id, host = %host, port, "host key trusted");
                        // Erneuter Versuch mit demselben `target` — s. ADR 0007.
                        return Ok(());
                    }
                    TrustOutcome::Changed(current) => {
                        tracing::warn!(
                            session_id = %ctx.session_id,
                            host = %host,
                            port,
                            "stored host keys changed while the question was open, asking again",
                        );
                        decision = current;
                    }
                }
            }
            HostKeyUserDecision::Reject => {
                tracing::warn!(
                    session_id = %ctx.session_id,
                    host = %host,
                    port,
                    "host key rejected, connection aborted",
                );
                (ctx.progress)(ctx.attempt_log.progress_snapshot());
                // Spec 0069, Teil A4: Code zusätzlich zur
                // bisherigen, host:port-tragenden Meldung
                // (Text unverändert).
                return Err(CommandError::with_code(
                    format!("Verbindung zu {host}:{port} abgelehnt (Host-Key nicht vertraut)"),
                    "SSH_HOST_KEY_NOT_TRUSTED",
                )
                .with_connect_log(ctx.attempt_log.snapshot()));
            }
        }
    }
}

/// The stored keys could not be reloaded after an import: the check refuses
/// every host without knowing what is stored, so neither a "changed key"
/// warning nor a trust prompt would be true.
fn restart_required_error(ctx: &HostKeyFlowContext<'_>, host: &str, port: u16) -> CommandError {
    CommandError::with_code(
        format!("Verbindung zu {host}:{port} nicht möglich (gespeicherte Host-Keys nicht ladbar, Neustart nötig)"),
        HOST_KEYS_RESTART_REQUIRED,
    )
    .with_connect_log(ctx.attempt_log.snapshot())
}

/// What the prompt shows: the kind of finding and its fingerprints.
struct PromptContent {
    kind: HostKeyKind,
    /// The fingerprint of the key the server offered.
    fingerprint: String,
    /// The stored fingerprint, only for a changed key.
    expected_fingerprint: Option<String>,
}

/// Decides the kind and fingerprints of the prompt from the check result.
fn prompt_for(decision: HostKeyDecision) -> PromptContent {
    match decision {
        HostKeyDecision::Unknown { fingerprint } => PromptContent {
            kind: HostKeyKind::Unknown,
            fingerprint,
            expected_fingerprint: None,
        },
        HostKeyDecision::Mismatch {
            expected_fingerprint,
            actual_fingerprint,
        } => PromptContent {
            kind: HostKeyKind::Mismatch,
            fingerprint: actual_fingerprint,
            expected_fingerprint: Some(expected_fingerprint),
        },
        HostKeyDecision::Trusted => {
            unreachable!("PendingHostKeyConfirmation wird nur für Unknown/Mismatch gebaut")
        }
    }
}

/// Registers the pending decision, marks the connection as pending and emits
/// the prompt — in this order, so a decision that arrives right after the
/// event always finds its registration.
fn register_and_emit_prompt(
    ctx: &HostKeyFlowContext<'_>,
    host: &str,
    port: u16,
    raw_key: &[u8],
    prompt: PromptContent,
) -> (
    RegistrationGeneration,
    tokio::sync::oneshot::Receiver<HostKeyUserDecision>,
) {
    let key_type = crate::host_key_store::offered_key_type(raw_key);
    // A changed key: the keys stored for the host under other algorithms are
    // shown as "known" (display-only).
    let known_keys = if matches!(prompt.kind, HostKeyKind::Mismatch) {
        crate::host_key_store::trusted_keys_of_other_types(ctx.host_key_store, host, port, raw_key)
            .into_iter()
            .map(crate::dto::StoredHostKeyDto::from)
            .collect()
    } else {
        Vec::new()
    };
    tracing::info!(
        session_id = %ctx.session_id,
        host = %host,
        port,
        kind = ?prompt.kind,
        "host key verification needed",
    );

    let (generation, rx) = ctx.confirmations.register_tracked(ctx.session_id);
    // Spec 0017, Abschnitt 2: solange `connect()` hier auf die
    // Nutzerentscheidung wartet, existiert `session_id` noch in
    // keiner `Session` (die wird erst nach erfolgreichem
    // Aufbau eingefügt) — ohne diesen Eintrag würde ein
    // Frontend-Reload während eines offenen Host-Key-Dialogs den
    // zugehörigen Tab in der wiederhergestellten Tab-Leiste
    // verlieren.
    ctx.sessions
        .register_pending_connection(ctx.session_id, ctx.server_id);
    // Issue #546: the host key step waits for the decision.
    (ctx.progress)(ConnectStepSnapshot::from_records(
        &ctx.attempt_log.snapshot(),
        true,
    ));
    emit_host_key_verification_needed(
        ctx.emitter,
        ctx.session_id,
        generation.as_u64(),
        host.to_string(),
        port,
        prompt.kind,
        prompt.fingerprint,
        prompt.expected_fingerprint,
        key_type,
        known_keys,
        ctx.server_name.clone(),
    );
    (generation, rx)
}

/// Waits for the user's decision, a cancel, the timeout or an abandoned
/// registration. Only an explicit decision is `Ok`; cancel, timeout and
/// abandon are errors carrying the step log, and the pending entry of this
/// registration is gone in every case.
async fn await_decision(
    ctx: &HostKeyFlowContext<'_>,
    generation: RegistrationGeneration,
    rx: tokio::sync::oneshot::Receiver<HostKeyUserDecision>,
    host: &str,
    port: u16,
    cancel: impl Future<Output = ()>,
) -> CommandResult<HostKeyUserDecision> {
    let session_id = ctx.session_id;
    let wait = tokio::select! {
        out = wait_for_host_key_decision(ctx.confirmations, session_id, generation, rx, ctx.timeout) => {
            Some(out)
        }
        () = cancel => None,
    };
    ctx.sessions.clear_pending_connection(session_id);
    let Some(wait) = wait else {
        // Issue #546: cancelled while the dialog is open.
        // Release the registration and tell the frontend the
        // prompt is over; the key is not trusted.
        ctx.confirmations.cancel_if_current(&session_id, generation);
        let _ = finish_host_key_wait(
            ctx.emitter,
            session_id,
            generation,
            HostKeyWait::Abandoned,
            host,
            port,
        );
        ctx.attempt_log.fail_running("SSH_CONNECT_CANCELLED");
        (ctx.progress)(ctx.attempt_log.progress_snapshot());
        return Err(connect_cancelled_error().with_connect_log(ctx.attempt_log.snapshot()));
    };
    // Issue #37: jeder Ausgang des Wartens meldet dem
    // Frontend das Ende genau dieser Abfrage (`generation`),
    // damit ein offener Dialog nach Timeout/Abbruch von
    // selbst schließt. Timeout/Abbruch bleiben Ablehnung.
    finish_host_key_wait(ctx.emitter, session_id, generation, wait, host, port).map_err(|err| {
        // Issue #546: the dialog ended without a decision to trust
        // the key — send a final, plain snapshot (the host key step
        // shows its real result).
        let err = err.with_connect_log(ctx.attempt_log.snapshot());
        (ctx.progress)(ctx.attempt_log.progress_snapshot());
        err
    })
}

/// Ausgang des Wartens auf die Host-Key-Entscheidung (Spec 0068, Teil 5b).
#[derive(Debug, PartialEq, Eq)]
pub enum HostKeyWait {
    Decided(HostKeyUserDecision),
    /// Sender gedroppt (Neu-Registrierung, App-Ende) — Abbruch.
    Abandoned,
    /// Frist abgelaufen — gilt als Ablehnung, der Host-Key wird **nie**
    /// durch Zeitablauf vertraut.
    TimedOut,
}

/// Spec 0068, Teil 5b: wartet höchstens `timeout` auf `confirm_host_key`
/// (analog zum Confirm-Timeout aus Spec 0046, Fund 4). Geht ein Frontend
/// verloren, hängt `connect()` damit nicht mehr ewig. Beim Zeitablauf wird
/// nur der Eintrag DIESER Registrierung abgeräumt (`generation`), nie einer,
/// den ein `connect()`-Retry unter derselben `SessionId` neu angelegt hat.
pub async fn wait_for_host_key_decision(
    registry: &ConfirmationRegistry<SessionId, HostKeyUserDecision>,
    session_id: SessionId,
    generation: RegistrationGeneration,
    rx: tokio::sync::oneshot::Receiver<HostKeyUserDecision>,
    timeout: std::time::Duration,
) -> HostKeyWait {
    match tokio::time::timeout(timeout, rx).await {
        Ok(Ok(decision)) => HostKeyWait::Decided(decision),
        Ok(Err(_)) => HostKeyWait::Abandoned,
        Err(_elapsed) => {
            registry.cancel_if_current(&session_id, generation);
            HostKeyWait::TimedOut
        }
    }
}

/// Issue #37: schließt ein Warten auf die Host-Key-Entscheidung ab. Meldet
/// `host-key-verification-ended` für genau diese Registrierung
/// (`generation`) — bei jedem Ausgang, damit das Frontend die passende
/// Abfrage schließen kann — und bildet den Ausgang auf das Ergebnis von
/// `connect()` ab. Timeout und Abbruch bleiben Fehler (nie Vertrauen,
/// Spec 0068, Teil 5b); das Ereignis selbst entscheidet nichts.
pub fn finish_host_key_wait(
    emitter: &dyn EventEmitter,
    session_id: SessionId,
    generation: RegistrationGeneration,
    wait: HostKeyWait,
    host: &str,
    port: u16,
) -> CommandResult<HostKeyUserDecision> {
    let reason = match wait {
        HostKeyWait::Decided(_) => HostKeyPromptEndReason::Decided,
        HostKeyWait::Abandoned => HostKeyPromptEndReason::Abandoned,
        HostKeyWait::TimedOut => HostKeyPromptEndReason::TimedOut,
    };
    emit_host_key_verification_ended(emitter, session_id, generation.as_u64(), reason);
    match wait {
        HostKeyWait::Decided(decision) => Ok(decision),
        HostKeyWait::Abandoned => {
            // Spec 0069, Teil A5: der dritte Ausgang derselben Host-Key-
            // Wartestelle (neben Reject/TimedOut) trägt wie diese einen
            // stabilen Code, damit die englische UI keinen rohen deutschen
            // Text zeigt (E3).
            Err(CommandError::with_code(
                "Verbindungsaufbau abgebrochen",
                "SSH_CONNECTION_ABANDONED",
            ))
        }
        HostKeyWait::TimedOut => {
            tracing::warn!(
                session_id = %session_id,
                host = %host,
                port,
                "host key confirmation timed out, treating as rejected",
            );
            // Spec 0069, Teil A4: Code zusätzlich zur bisherigen,
            // host:port-tragenden Meldung (Text unverändert).
            Err(CommandError::with_code(
                format!(
                    "Verbindung zu {host}:{port} abgebrochen: Host-Key-Bestätigung \
                     nicht rechtzeitig beantwortet (nicht vertraut)"
                ),
                "SSH_HOST_KEY_CONFIRM_TIMEOUT",
            ))
        }
    }
}

#[cfg(test)]
mod tests;
