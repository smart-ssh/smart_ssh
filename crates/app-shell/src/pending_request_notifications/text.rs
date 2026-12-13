//! The notification text: kind, server name and source — never content.
//! Every UI language has its own wording (`translations`).

use std::borrow::Cow;

use app_logic::pending_request_notifier::{
    ActionCategory, PendingRequest, PendingRequestKind, RequestSource,
};
use app_logic::system_prompt::PromptLanguage;
use ssh_manager_core::filter::is_deceptive_unicode;

mod translations;
use translations::{Texts, ENGLISH, TEXTS};

/// Longest name (server, MCP client) that goes into the text.
const MAX_NAME_CHARS: usize = 64;

/// Quotation marks of any script. The text puts the client name between
/// quotes of its own; a name containing one could close them early.
fn is_quote(c: char) -> bool {
    matches!(
        c,
        '\'' | '"'
            | '`'
            | '\u{00B4}'
            | '\u{00AB}'
            | '\u{00BB}'
            | '\u{2018}'..='\u{201F}'
            | '\u{2039}'
            | '\u{203A}'
            | '\u{300C}'..='\u{300F}'
            | '\u{301D}'..='\u{301F}'
            | '\u{FF02}'
            | '\u{FF07}'
    )
}

/// Names come from outside (the MCP client chooses its own). Dropped:
/// control characters and newlines, non-ASCII whitespace and separators,
/// bidi and other invisible format characters (the same set the filter
/// engine treats as deceptive) and quotation marks. The length is capped.
pub(crate) fn sanitize_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() && !is_deceptive_unicode(*c) && !is_quote(*c))
        .take(MAX_NAME_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

/// The text table of the UI language; English for a language without one.
fn texts(language: PromptLanguage) -> &'static Texts {
    let code = match language {
        PromptLanguage::De => "de",
        PromptLanguage::En => "en",
        PromptLanguage::Other(l) => l.code,
    };
    TEXTS.iter().find(|t| t.code == code).unwrap_or(ENGLISH)
}

fn category_index(category: ActionCategory) -> usize {
    match category {
        ActionCategory::Command => 0,
        ActionCategory::FileRead => 1,
        ActionCategory::FileWrite => 2,
        ActionCategory::NoteUpdate => 3,
        ActionCategory::Document => 4,
        ActionCategory::Provider => 5,
    }
}

fn source_suffix(texts: &Texts, source: &RequestSource) -> String {
    match source {
        RequestSource::App | RequestSource::AiChat => String::new(),
        RequestSource::Mcp { client_name } => {
            // A name that is empty after cleaning is no name.
            match client_name.as_deref().map(sanitize_name) {
                Some(name) if !name.is_empty() => texts.via_named.replace("{n}", &name),
                _ => texts.via_anonymous.to_string(),
            }
        }
    }
}

/// The body of the notification. Only the kind, the server name and the
/// source go in.
pub(crate) fn notification_body(language: PromptLanguage, request: &PendingRequest) -> String {
    let texts = texts(language);
    let server = sanitize_name(&request.server_name);
    let with_category = |template: &str, category: ActionCategory| {
        template.replace("{c}", texts.categories[category_index(category)])
    };
    let head = match request.kind {
        PendingRequestKind::ActionConfirmation(c) => with_category(texts.action, c),
        PendingRequestKind::Escalation(c) => with_category(texts.escalation, c),
        PendingRequestKind::Question => texts.question.to_string(),
        PendingRequestKind::NoteSuggestion => texts.note.to_string(),
        PendingRequestKind::HostKey => texts.host_key.to_string(),
        PendingRequestKind::AuthPrompt => texts.auth.to_string(),
    };
    // The server name goes in last: nothing after it is expanded again.
    format!(
        "{}{}",
        head.replace("{s}", &server),
        source_suffix(texts, &request.source)
    )
}

/// The body for the freedesktop notification service, which renders a
/// small markup language (`<b>`, `<a href>`, …) in the body. A server or
/// client name is untrusted text, so markup characters are escaped there;
/// other platforms show the body as it is.
pub(crate) fn body_for_platform(body: &str) -> Cow<'_, str> {
    escape_markup_if(cfg!(target_os = "linux"), body)
}

fn escape_markup_if(escape: bool, body: &str) -> Cow<'_, str> {
    if !escape || !body.contains(['&', '<', '>']) {
        return Cow::Borrowed(body);
    }
    Cow::Owned(
        body.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use app_logic::system_prompt::RESPONSE_LANGUAGES;

    #[test]
    fn markup_is_escaped_where_the_platform_renders_it() {
        let body = "Approval needed: command on <b>web</b> & <a href=x>y</a>";
        assert_eq!(
            escape_markup_if(true, body),
            "Approval needed: command on &lt;b&gt;web&lt;/b&gt; &amp; &lt;a href=x&gt;y&lt;/a&gt;"
        );
        assert_eq!(escape_markup_if(false, body), body);
    }

    #[test]
    fn every_ui_language_has_complete_texts() {
        let mut codes: Vec<&str> = vec!["en", "de"];
        codes.extend(RESPONSE_LANGUAGES.iter().map(|l| l.code));
        assert_eq!(TEXTS.len(), codes.len(), "one table entry per UI language");
        for code in codes {
            let t = TEXTS.iter().find(|t| t.code == code).expect(code);
            for template in [t.action, t.escalation] {
                assert!(
                    template.contains("{c}") && template.contains("{s}"),
                    "{code}"
                );
            }
            for template in [t.question, t.note, t.host_key, t.auth] {
                assert!(template.contains("{s}"), "{code}");
            }
            assert!(t.via_named.contains("{n}"), "{code}");
            assert!(!t.via_anonymous.contains("{n}"), "{code}");
            assert!(t.categories.iter().all(|c| !c.is_empty()), "{code}");
        }
    }
}
