//! The notification text: kind, server name and source — never content.

use app_logic::pending_request_notifier::{
    ActionCategory, PendingRequest, PendingRequestKind, RequestSource,
};
use app_logic::system_prompt::PromptLanguage;

/// Languages the notification text exists in; every other UI language gets
/// English.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoticeLanguage {
    En,
    De,
}

impl From<PromptLanguage> for NoticeLanguage {
    fn from(language: PromptLanguage) -> Self {
        match language {
            PromptLanguage::De => Self::De,
            PromptLanguage::En | PromptLanguage::Other(_) => Self::En,
        }
    }
}

/// Longest name (server, MCP client) that goes into the text.
const MAX_NAME_CHARS: usize = 64;

/// Names come from outside (the MCP client chooses its own): control
/// characters and newlines are dropped, the length is capped.
pub(crate) fn sanitize_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

fn category(language: NoticeLanguage, category: ActionCategory) -> &'static str {
    match (language, category) {
        (NoticeLanguage::En, ActionCategory::Command) => "command",
        (NoticeLanguage::En, ActionCategory::FileRead) => "file read",
        (NoticeLanguage::En, ActionCategory::FileWrite) => "file write",
        (NoticeLanguage::En, ActionCategory::NoteUpdate) => "note update",
        (NoticeLanguage::En, ActionCategory::Document) => "document",
        (NoticeLanguage::En, ActionCategory::Provider) => "action",
        (NoticeLanguage::De, ActionCategory::Command) => "Befehl",
        (NoticeLanguage::De, ActionCategory::FileRead) => "Datei lesen",
        (NoticeLanguage::De, ActionCategory::FileWrite) => "Datei schreiben",
        (NoticeLanguage::De, ActionCategory::NoteUpdate) => "Notiz ändern",
        (NoticeLanguage::De, ActionCategory::Document) => "Dokument",
        (NoticeLanguage::De, ActionCategory::Provider) => "Aktion",
    }
}

fn source_suffix(language: NoticeLanguage, source: &RequestSource) -> String {
    match (language, source) {
        (_, RequestSource::App | RequestSource::AiChat) => String::new(),
        (NoticeLanguage::En, RequestSource::Mcp { client_name }) => match client_name {
            Some(name) => format!(" (via MCP client '{}')", sanitize_name(name)),
            None => " (via MCP client)".to_string(),
        },
        (NoticeLanguage::De, RequestSource::Mcp { client_name }) => match client_name {
            Some(name) => format!(" (über MCP-Client '{}')", sanitize_name(name)),
            None => " (über MCP-Client)".to_string(),
        },
    }
}

/// The body of the notification. Only the kind, the server name and the
/// source go in.
pub(crate) fn notification_body(language: NoticeLanguage, request: &PendingRequest) -> String {
    let server = sanitize_name(&request.server_name);
    let source = source_suffix(language, &request.source);
    let head = match (language, request.kind) {
        (NoticeLanguage::En, PendingRequestKind::ActionConfirmation(c)) => {
            format!("Approval needed: {} on {server}", category(language, c))
        }
        (NoticeLanguage::En, PendingRequestKind::Escalation(c)) => format!(
            "Approval needed after a safety re-check: {} on {server}",
            category(language, c)
        ),
        (NoticeLanguage::En, PendingRequestKind::Question) => {
            format!("Question from the AI on {server}")
        }
        (NoticeLanguage::En, PendingRequestKind::NoteSuggestion) => {
            format!("Note suggestion for {server}")
        }
        (NoticeLanguage::En, PendingRequestKind::HostKey) => {
            format!("Host key confirmation needed for {server}")
        }
        (NoticeLanguage::En, PendingRequestKind::AuthPrompt) => {
            format!("Login prompt for {server}")
        }
        (NoticeLanguage::De, PendingRequestKind::ActionConfirmation(c)) => {
            format!("Freigabe nötig: {} auf {server}", category(language, c))
        }
        (NoticeLanguage::De, PendingRequestKind::Escalation(c)) => format!(
            "Freigabe nach erneuter Sicherheitsprüfung nötig: {} auf {server}",
            category(language, c)
        ),
        (NoticeLanguage::De, PendingRequestKind::Question) => {
            format!("Frage der KI auf {server}")
        }
        (NoticeLanguage::De, PendingRequestKind::NoteSuggestion) => {
            format!("Notiz-Vorschlag für {server}")
        }
        (NoticeLanguage::De, PendingRequestKind::HostKey) => {
            format!("Host-Key-Bestätigung nötig für {server}")
        }
        (NoticeLanguage::De, PendingRequestKind::AuthPrompt) => {
            format!("Anmeldeabfrage für {server}")
        }
    };
    format!("{head}{source}")
}
