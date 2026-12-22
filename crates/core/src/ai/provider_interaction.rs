//! Issue #1639 (Spec 0006): what a provider can show in the chat while it
//! streams (activity notices) and what it can ask the user (confirmations).
//!
//! Both are informational / question-only. Nothing here executes anything,
//! reaches the filter engine or is ever sent back to a provider as model
//! input. All texts are untrusted display content (Spec 0039): they are
//! length-limited and redacted before they are shown or stored.

use serde::{Deserialize, Serialize};

use super::redactor::OutputRedactor;

/// Maximum length (characters) of an activity or confirmation title.
pub const PROVIDER_TITLE_MAX_CHARS: usize = 200;
/// Maximum length (characters) of an activity or confirmation detail text.
pub const PROVIDER_DETAIL_MAX_CHARS: usize = 4_000;
/// Maximum length (characters) of activity and confirmation ids.
pub const PROVIDER_ID_MAX_CHARS: usize = 128;
/// Maximum length (characters) of a confirmation option label.
pub const PROVIDER_OPTION_LABEL_MAX_CHARS: usize = 120;
/// A confirmation with more options is malformed and refused (never cut).
pub const PROVIDER_MAX_OPTIONS: usize = 8;

/// Closed list of activity kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderActivityKind {
    Tool,
    Plan,
    Thought,
    Notice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderActivityStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

/// A notice a provider shows in the chat ("reading file X", "plan updated").
/// A later event with the same `id` replaces the earlier one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderActivity {
    pub id: String,
    pub kind: ProviderActivityKind,
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    pub status: ProviderActivityStatus,
}

/// Closed list of answer kinds of a provider confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfirmationOptionKind {
    AllowOnce,
    AllowForChat,
    Reject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmationOption {
    pub id: String,
    pub label: String,
    pub kind: ConfirmationOptionKind,
}

/// A yes/no-style question of the provider to the user, asked while its
/// answer is streaming. Not an `ActionProposed`: it never passes or affects
/// the filter engine. The answer goes back through
/// [`super::AiProvider::resolve_confirmation`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConfirmation {
    pub request_id: String,
    pub title: String,
    pub detail: Option<String>,
    pub options: Vec<ConfirmationOption>,
}

/// How a provider confirmation ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmationOutcome {
    /// The id of the option the user chose.
    Chosen(String),
    /// Turn stopped, session closed, stream ended or request unknown.
    /// Unanswered means rejected.
    Cancelled,
}

/// Redacts, then strips control characters, then truncates; truncating before
/// redaction would leave half a secret that no pattern matches.
///
/// Control characters can split a secret in two ways, so both views count:
/// the raw text goes through the redactor first (it understands whole escape
/// sequences and masks what every view of them shows, see
/// [`super::terminal_escapes::redact_escaped`]), and the result is stripped
/// and redacted once more (a plain control character such as NUL inside a
/// secret joins it only after stripping). A text without control characters
/// takes a single pass.
/// The flag is `true` when redaction or the length limit changed the text, or
/// when a removed escape sequence was more than a plain styling or cursor code
/// (an OSC title, a CSI with a punctuation final, an unterminated sequence):
/// the user then does not see everything the provider sent. Removing colour
/// codes and control characters alone does not set it.
fn redact_limit_checked(text: &str, max: usize, redactor: &dyn OutputRedactor) -> (String, bool) {
    let keep = super::terminal_escapes::keeps_in_provider_text;
    let (redacted, redaction_changed) = if text.chars().all(keep) {
        let redacted = redactor.redact_text(text);
        let changed = redacted != text;
        (redacted, changed)
    } else {
        let (stripped, hides) = super::terminal_escapes::strip_checked(text);
        let clean: String = stripped.chars().filter(|&c| keep(c)).collect();
        let first: String = redactor
            .redact_text(text)
            .chars()
            .filter(|&c| keep(c))
            .collect();
        let redacted = redactor.redact_text(&first);
        let changed = redacted != clean || hides;
        (redacted, changed)
    };
    if redacted.chars().count() <= max {
        (redacted, redaction_changed)
    } else {
        let mut cut: String = redacted.chars().take(max.saturating_sub(1)).collect();
        cut.push('…');
        (cut, true)
    }
}

fn redact_limit(text: &str, max: usize, redactor: &dyn OutputRedactor) -> String {
    redact_limit_checked(text, max, redactor).0
}

/// `true` when `id` can be used verbatim as a match key: not empty, not
/// over-long, free of control characters and untouched by the redactor.
/// Ids are never truncated or rewritten (a provider matches by them).
fn id_usable(id: &str, redactor: &dyn OutputRedactor) -> bool {
    !id.is_empty()
        && id.chars().count() <= PROVIDER_ID_MAX_CHARS
        && !id.chars().any(char::is_control)
        && redactor.redact_text(id) == id
}

impl ProviderActivity {
    /// Redacts and length-limits the text fields (untrusted, Spec 0039).
    /// `None` when the id is empty, over-long, contains a control character
    /// or is changed by the redactor: the id stays verbatim or the activity
    /// is dropped.
    pub fn sanitized(self, redactor: &dyn OutputRedactor) -> Option<Self> {
        if !id_usable(&self.id, redactor) {
            return None;
        }
        Some(Self {
            id: self.id,
            kind: self.kind,
            title: redact_limit(&self.title, PROVIDER_TITLE_MAX_CHARS, redactor),
            detail: self
                .detail
                .map(|d| redact_limit(&d, PROVIDER_DETAIL_MAX_CHARS, redactor)),
            status: self.status,
        })
    }
}

impl ProviderConfirmation {
    /// `true` when the request can be shown and answered verbatim: ids are
    /// never truncated (the provider matches the answer by them) and options
    /// are never cut, so a request or option id that is empty, over-long,
    /// holds a control character or is changed by the redactor (same rule as
    /// an activity id), a duplicate option id, an empty option list or more
    /// than [`PROVIDER_MAX_OPTIONS`] options makes the request unusable.
    /// Check this on the raw request, before [`Self::sanitized`].
    pub fn is_well_formed(&self, redactor: &dyn OutputRedactor) -> bool {
        let id_ok = |id: &str| id_usable(id, redactor);
        id_ok(&self.request_id)
            && !self.options.is_empty()
            && self.options.len() <= PROVIDER_MAX_OPTIONS
            && self.options.iter().all(|o| id_ok(&o.id))
            && self
                .options
                .iter()
                .enumerate()
                .all(|(i, o)| self.options[..i].iter().all(|p| p.id != o.id))
    }

    /// Redacts and length-limits every text field. Ids stay verbatim, see
    /// [`Self::is_well_formed`].
    pub fn sanitized(self, redactor: &dyn OutputRedactor) -> Self {
        self.sanitized_checked(redactor).0
    }

    /// Same result as [`Self::sanitized`], plus a flag that is `true` when
    /// redaction changed or a length limit cut the title, the detail or an
    /// option label, or a removed escape sequence was more than a plain styling or
    /// cursor code, i.e. the user does not see everything the provider sent.
    /// Stripping control characters and colour codes alone does not set it. An integration can
    /// use it to refuse an "allow" choice for a request that is not fully
    /// visible.
    pub fn sanitized_checked(self, redactor: &dyn OutputRedactor) -> (Self, bool) {
        let mut hidden = false;
        let mut field = |text: &str, max: usize| {
            let (out, changed) = redact_limit_checked(text, max, redactor);
            hidden |= changed;
            out
        };
        let title = field(&self.title, PROVIDER_TITLE_MAX_CHARS);
        let detail = self.detail.map(|d| field(&d, PROVIDER_DETAIL_MAX_CHARS));
        let options = self
            .options
            .into_iter()
            .map(|o| ConfirmationOption {
                id: o.id,
                label: field(&o.label, PROVIDER_OPTION_LABEL_MAX_CHARS),
                kind: o.kind,
            })
            .collect();
        (
            Self {
                request_id: self.request_id,
                title,
                detail,
                options,
            },
            hidden,
        )
    }
}
