//! Issue #464 (Spec 0038): the last step before text leaves for the server.
//!
//! [`prepare_for_send`] runs the edition's [`OutgoingTransform`] on the final
//! approved text, bound to what the decision evaluated. It is called only from
//! the two execution functions of AI and MCP actions
//! (`run_suggested_command`, `execute_write_remote_file`),
//! never on user terminal input. The prepared text is returned to the caller
//! as a [`SecretString`] and must go to the transport call only: not into an
//! event, the history, the ledger or a log line.

use secrecy::SecretString;

use ssh_manager_core::ai::OutputRedactor;
use ssh_manager_core::filter::{matches_hard_blacklist, split_top_level_segments};
use ssh_manager_core::outgoing::{join_secret_ids, OutgoingKind, SecretIds, ServerScope};
use ssh_manager_core::profiles::ProfileStore;

use crate::dto::is_local;
use crate::session::Session;
use crate::session_extension::scope_for_id;

/// Shown to the AI when the prepared command hits the hard blacklist. Does
/// not quote the prepared text.
pub(crate) const PREPARED_BLOCKED_MESSAGE: &str =
    "The command was not sent: after preparation it matched the hard blacklist.";

/// Scope handed to the transform. Same lookup as the session extension
/// (`scope_for_id`), built at call time so a server moved to another group
/// gets its current chain. A failing group lookup leaves the chain empty
/// (logged there); a server that no longer exists falls back to the
/// session's own data.
pub(crate) async fn outgoing_scope(
    session: &Session,
    profile_store: &dyn ProfileStore,
) -> ServerScope {
    let local_tags = is_local(session.server_id).then(|| session.tags.clone());
    scope_for_id(profile_store, session.server_id, local_tags)
        .await
        .unwrap_or_else(|| ServerScope {
            server_id: session.server_id,
            group_chain: Vec::new(),
            tags: session.tags.clone(),
        })
}

/// Shown to the AI when the preparation would insert a stored secret that the
/// decision's confirmation did not cover. Quotes no text.
pub(crate) const SECRET_NOT_CONFIRMED_MESSAGE: &str =
    "The text was not sent: it would insert a stored secret that the confirmation did not cover. Propose it again.";

/// Shown to the AI when the server's outgoing scope or preview changed after
/// the decision. Does not quote either text. Neutral on purpose: it is shown
/// for a refused command and for a refused file write alike.
pub(crate) const PREVIEW_CHANGED_MESSAGE: &str =
    "The action was not carried out: the server's settings changed after it was checked, so the text to send no longer matches the checked one. Propose it again.";

/// The binding query (issue #1855): asks the registered transform (pure
/// query) whether it would insert a stored secret into `text`. `false`
/// without a transform or scope.
pub(crate) fn marks_text(
    session: &Session,
    scope: Option<&ServerScope>,
    kind: OutgoingKind,
    text: &str,
) -> bool {
    let (Some(transform), Some(scope)) = (session.safety.outgoing_transform.as_ref(), scope) else {
        return false;
    };
    transform.requires_confirmation(scope, kind, text)
}

/// The stored secrets a transform named at a decision (issue #2260).
/// `Debug` shows only the counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct NamedSecrets {
    /// Named for the text or, for a command, its preview: what the send is
    /// checked against.
    pub(crate) with_preview: SecretIds,
    /// Named for the text itself: the most an edit of it can take over.
    pub(crate) of_text: SecretIds,
}

impl NamedSecrets {
    /// What the confirmation of `self` covers for an edited command that names
    /// `edited`: only secrets named for the original text itself, not ones
    /// named only for its preview.
    pub(crate) fn for_edit(&self, edited: Option<&NamedSecrets>) -> NamedSecrets {
        let edited = edited.cloned().unwrap_or_default();
        NamedSecrets {
            with_preview: self.of_text.intersection(&edited.with_preview),
            of_text: self.of_text.intersection(&edited.of_text),
        }
    }
}

/// The stored secrets the transform names for `text` and, for a command, its
/// preview; the decision records them next to the yes/no mark. `None` without
/// a transform or scope, or when the transform names none.
pub(crate) fn named_secrets(
    session: &Session,
    scope: Option<&ServerScope>,
    kind: OutgoingKind,
    text: &str,
    preview: Option<&str>,
) -> Option<NamedSecrets> {
    let (Some(transform), Some(scope)) = (session.safety.outgoing_transform.as_ref(), scope) else {
        return None;
    };
    let of_text = transform.secret_ids(scope, kind, text);
    let of_preview = preview
        .filter(|_| kind == OutgoingKind::Command)
        .and_then(|p| transform.secret_ids(scope, OutgoingKind::Command, p));
    let with_preview = join_secret_ids(of_text.clone(), of_preview)?;
    Some(NamedSecrets {
        with_preview,
        of_text: of_text.unwrap_or_default(),
    })
}

/// The mark rule of the decision (issue #1855): a text counts as marked when
/// the transform marked the text itself (`text_marked`) or, for a command, its
/// preview. Every place that combines the two goes through here: the
/// escalation facts, the edit path and the test binding.
pub(crate) fn or_preview_mark(
    session: &Session,
    scope: Option<&ServerScope>,
    text_marked: bool,
    preview: Option<&str>,
) -> bool {
    text_marked || preview.is_some_and(|p| marks_text(session, scope, OutgoingKind::Command, p))
}

/// [`or_preview_mark`] for a text that is not yet queried.
pub(crate) fn marks_text_or_preview(
    session: &Session,
    scope: Option<&ServerScope>,
    kind: OutgoingKind,
    text: &str,
    preview: Option<&str>,
) -> bool {
    or_preview_mark(
        session,
        scope,
        marks_text(session, scope, kind, text),
        preview,
    )
}

/// The transform's filter preview of `command` under `scope` if it differs
/// from the original. Pure query; `None` without a transform.
pub(crate) fn preview_text(
    session: &Session,
    scope: Option<&ServerScope>,
    command: &str,
) -> Option<String> {
    let (transform, scope) = (session.safety.outgoing_transform.as_ref()?, scope?);
    transform
        .filter_preview(scope, OutgoingKind::Command, command)
        .filter(|preview| preview != command)
}

/// Shown to the AI when the prepared command has another number of top-level
/// segments than the approved one. Does not quote the prepared text.
pub(crate) const PREPARED_STRUCTURE_MESSAGE: &str =
    "The command was not sent: after preparation its structure differed from the approved command.";

/// Defence in depth: a prepared command must keep the top-level structure of
/// the approved one. Uses the filter engine's own parser. Command
/// substitutions are deliberately not counted (the scanner ignores quotes).
pub(crate) fn same_segment_structure(original: &str, prepared: &str) -> bool {
    if original == prepared {
        return true;
    }
    match (
        split_top_level_segments(original),
        split_top_level_segments(prepared),
    ) {
        (Some(a), Some(b)) => a.len() == b.len(),
        _ => false,
    }
}

/// What the decision of an action evaluated about the outgoing transform
/// (issue #1855): the server scope its confirmation facts (inserted secret
/// values) and its filter preview were read under, and the preview text. The
/// send step is bound to it, see [`prepare_for_send`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EvaluatedOutgoing {
    /// `None` when no transform was registered at the decision.
    pub(crate) scope: Option<ServerScope>,
    /// The transform's filter preview of a command that was evaluated
    /// (`None`: no differing preview).
    pub(crate) preview: Option<String>,
    /// Whether the decision's escalation chain saw the transform mark the
    /// text or its preview (`requires_confirmation`, i.e. it would insert a
    /// stored secret); carried out of that chain, not asked again. Checked
    /// against what the preparation actually inserts, see [`prepare_for_send`].
    pub(crate) confirm_asked: bool,
    /// The stored secrets the transform named when the decision was made
    /// (issue #2260). The confirmation covers exactly
    /// [`NamedSecrets::with_preview`]: a preparation that inserts another one,
    /// or inserts secrets without naming them, is refused. Fewer is fine.
    /// `None`: no set was named; `confirm_asked` applies, and a preparation
    /// that names a secret anyway is refused.
    pub(crate) confirmed_secrets: Option<NamedSecrets>,
    /// The session's login-shell kind the decision (and its confirmation
    /// notice about the stored sudo password) was made under. The send is
    /// bound to it: if the shell was probed differently since, or this is
    /// `None` (a binding built without a decision), the command is not run
    /// (and so no password is fed).
    pub(crate) shell: Option<ssh_manager_core::ssh::CommandShell>,
    /// Whether a stored sudo password was present at the decision (Spec 0018,
    /// section 7; for a proposal it is the value of the confirmation notice). The
    /// send is bound to it: a password stored only after the decision is not
    /// fed, see [`PreparedCommand::new`]. It can only keep the password back,
    /// never add one; the default `false` feeds nothing.
    pub(crate) sudo_password_decided: bool,
}

/// `Ok(None)`: no transform registered, send the original text unchanged.
/// `Ok(Some(text))`: send this text instead. `Err(message)`: send nothing;
/// the message goes to the AI as the action result.
///
/// The send is bound to `evaluated` (issue #1855): the scope is built once,
/// and if it differs from the one the decision read (the server moved to
/// another group, was deleted, its tags changed) or, for a command, the
/// transform's preview under it is not the evaluated one, nothing is sent.
/// The decision then judged another text and another inserted-secret
/// confirmation than the ones that would go out. Independently of that, a
/// preparation that actually inserted secrets is refused when the decision
/// did not ask for the inserted-secret confirmation (a secret saved while a
/// card was open or an auto-run waited). So is one that names a secret outside
/// `evaluated.confirmed_secrets`, or, once a set was decided, inserts values
/// without naming them. Fails closed for commands and file
/// writes alike.
pub(crate) async fn prepare_for_send(
    session: &Session,
    profile_store: &dyn ProfileStore,
    kind: OutgoingKind,
    text: &str,
    evaluated: &EvaluatedOutgoing,
) -> Result<Option<SecretString>, String> {
    if session.safety.outgoing_transform.is_none() {
        // A transform that was registered at the decision cannot vanish
        // (the session's safety state is fixed); `None` here means none was.
        return Ok(None);
    }
    let scope = outgoing_scope(session, profile_store).await;
    if evaluated.scope.as_ref() != Some(&scope) {
        return Err(PREVIEW_CHANGED_MESSAGE.to_string());
    }
    if kind == OutgoingKind::Command
        && preview_text(session, Some(&scope), text) != evaluated.preview
    {
        return Err(PREVIEW_CHANGED_MESSAGE.to_string());
    }
    prepare_in_scope(session, &scope, kind, text, evaluated).await
}

/// The binding a decision made now would have; for tests that approve right away.
#[cfg(test)]
pub(crate) async fn current_binding(
    session: &Session,
    profile_store: &dyn ProfileStore,
    command: &str,
) -> EvaluatedOutgoing {
    if session.safety.outgoing_transform.is_none() {
        return EvaluatedOutgoing {
            shell: Some(session.safety.command_shell()),
            sudo_password_decided: session.safety.sudo_password.is_some(),
            ..EvaluatedOutgoing::default()
        };
    }
    let scope = outgoing_scope(session, profile_store).await;
    let preview = preview_text(session, Some(&scope), command);
    let confirm_asked = marks_text_or_preview(
        session,
        Some(&scope),
        OutgoingKind::Command,
        command,
        preview.as_deref(),
    );
    let confirmed_secrets = named_secrets(
        session,
        Some(&scope),
        OutgoingKind::Command,
        command,
        preview.as_deref(),
    );
    EvaluatedOutgoing {
        scope: Some(scope),
        preview,
        confirm_asked,
        confirmed_secrets,
        shell: Some(session.safety.command_shell()),
        sudo_password_decided: session.safety.sudo_password.is_some(),
    }
}

async fn prepare_in_scope(
    session: &Session,
    scope: &ServerScope,
    kind: OutgoingKind,
    text: &str,
    evaluated: &EvaluatedOutgoing,
) -> Result<Option<SecretString>, String> {
    let Some(transform) = session.safety.outgoing_transform.as_ref() else {
        return Ok(None);
    };
    let prepared = match transform.prepare_outgoing(scope, kind, text).await {
        Ok(prepared) => prepared,
        // The extension is trusted, but its message still goes through the
        // session redactor before it reaches the UI and the AI.
        Err(rejection) => return Err(session.redactor.redact_text(&rejection.message)),
    };
    // Defence in depth (hard blacklist only, never a user rule): the core
    // re-checks a transformed command so a faulty transform cannot produce a
    // blacklisted command from an approved one. A hit rejects; the message is
    // generic and the prepared text appears nowhere.
    //
    // Issue #697: an original that itself matches the hard blacklist reached
    // this point only because the user explicitly confirmed it (the filter
    // turns a hit into `Confirm`). Rejecting its prepared form would make that
    // confirmation lead nowhere, so the re-check applies only when the
    // original did NOT match. Decision: a confirmed blacklisted command that
    // the (trusted, edition) transform turns into another blacklisted command
    // is sent as well.
    if kind == OutgoingKind::Command {
        use secrecy::ExposeSecret;
        if matches_hard_blacklist(prepared.text().expose_secret()).await
            && !matches_hard_blacklist(text).await
        {
            return Err(PREPARED_BLOCKED_MESSAGE.to_string());
        }
        if !same_segment_structure(text, prepared.text().expose_secret()) {
            return Err(PREPARED_STRUCTURE_MESSAGE.to_string());
        }
    }
    // The decision's confirmation covered no inserted secret, but the
    // preparation inserted one: the transform's stored-secret state changed
    // since. Nothing is sent; the message quotes no text.
    if !prepared.secrets().is_empty() && !evaluated.confirm_asked {
        return Err(SECRET_NOT_CONFIRMED_MESSAGE.to_string());
    }
    // Issue #2260: the confirmation covers the secrets the decision named.
    // Fail closed: a non-empty set of named identifiers must lie within the
    // decided set (no decided set counts as empty, so a transform whose query
    // answered `None` cannot name one), and values inserted without
    // identifiers are refused whenever a set was decided (without one, the
    // yes/no confirmation stands).
    let decided = evaluated
        .confirmed_secrets
        .as_ref()
        .map(|named| &named.with_preview);
    if let Some(inserted) = prepared.secret_ids() {
        let covered = decided.is_some_and(|d| inserted.is_subset(d));
        if !inserted.is_empty() && !covered {
            return Err(SECRET_NOT_CONFIRMED_MESSAGE.to_string());
        }
    }
    if decided.is_some() && prepared.unattributed() {
        return Err(SECRET_NOT_CONFIRMED_MESSAGE.to_string());
    }
    // Before the command starts, so its own output is already masked.
    session.redactor.add_secret_values(prepared.secrets());
    Ok(Some(prepared.text().clone()))
}
