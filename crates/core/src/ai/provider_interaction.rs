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
/// Maximum length (characters) of ids and option labels.
pub const PROVIDER_ID_MAX_CHARS: usize = 128;
pub const PROVIDER_OPTION_LABEL_MAX_CHARS: usize = 120;
/// Options beyond this count are dropped.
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

fn limit(text: &str, max: usize) -> String {
    let stripped: String = text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    if stripped.chars().count() <= max {
        stripped
    } else {
        let mut cut: String = stripped.chars().take(max.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

/// Redacts first, then truncates, so a secret cut in half by the limit is
/// never left partly visible.
fn redact_limit(text: &str, max: usize, redactor: &dyn OutputRedactor) -> String {
    limit(&redactor.redact_text(text), max)
}

impl ProviderActivity {
    /// Redacts and length-limits every text field (untrusted, Spec 0039).
    pub fn sanitized(self, redactor: &dyn OutputRedactor) -> Self {
        Self {
            id: limit(&self.id, PROVIDER_ID_MAX_CHARS),
            kind: self.kind,
            title: redact_limit(&self.title, PROVIDER_TITLE_MAX_CHARS, redactor),
            detail: self
                .detail
                .map(|d| redact_limit(&d, PROVIDER_DETAIL_MAX_CHARS, redactor)),
            status: self.status,
        }
    }
}

impl ProviderConfirmation {
    /// `true` when the ids can be shown and answered verbatim: ids are never
    /// truncated (the provider matches the answer by them), so an over-long or
    /// empty id, a duplicate option id or an empty option list makes the
    /// request unusable and it is resolved as cancelled instead.
    pub fn is_well_formed(&self) -> bool {
        let id_ok = |id: &str| !id.is_empty() && id.chars().count() <= PROVIDER_ID_MAX_CHARS;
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
        Self {
            request_id: self.request_id,
            title: redact_limit(&self.title, PROVIDER_TITLE_MAX_CHARS, redactor),
            detail: self
                .detail
                .map(|d| redact_limit(&d, PROVIDER_DETAIL_MAX_CHARS, redactor)),
            options: self
                .options
                .into_iter()
                .take(PROVIDER_MAX_OPTIONS)
                .map(|o| ConfirmationOption {
                    id: o.id,
                    label: redact_limit(&o.label, PROVIDER_OPTION_LABEL_MAX_CHARS, redactor),
                    kind: o.kind,
                })
                .collect(),
        }
    }
}
