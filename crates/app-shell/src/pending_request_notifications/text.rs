//! The notification text: kind, server name and source — never content.
//! Every UI language has its own wording (`translations`).

#[cfg(any(not(target_os = "android"), test))]
use std::borrow::Cow;

use app_logic::pending_request_notifier::{
    ActionCategory, PendingRequest, PendingRequestKind, RequestSource,
};
use app_logic::system_prompt::PromptLanguage;
use ssh_manager_core::filter::is_deceptive_unicode;
use unicode_normalization::char::is_combining_mark;

mod translations;
use translations::{english, Texts, TEXTS};

/// Longest name (server, MCP client) that goes into the text.
const MAX_NAME_CHARS: usize = 64;

/// Characters a name may keep: letters and digits of any script, the plain
/// space and a few ASCII marks that real host names use. Everything else is
/// dropped: quotation marks, brackets, control, invisible and bidi
/// characters, and Unicode noncharacters (which break the toast on Windows).
/// Combining marks (general category Mark, including the alphabetic ones such
/// as Indic vowel signs) are dropped too, so nothing can be stacked on a
/// neighbouring character. The cleaning is basic: lookalikes that are letters
/// can survive, which is why the text never puts anything of the app after
/// the client name (see `source_suffix`).
fn is_name_char(c: char) -> bool {
    // The spacing modifier letters (U+02B0..U+02FF) count as letters but include
    // apostrophe and quote lookalikes.
    (c.is_alphanumeric() && !matches!(c, '\u{02B0}'..='\u{02FF}') && !is_combining_mark(c))
        || matches!(c, ' ' | '-' | '_' | '.' | ':' | '@' | '#' | '+' | ',' | '/')
}

/// Names come from outside (the MCP client chooses its own): only the
/// characters of [`is_name_char`] stay, runs of spaces collapse to one (so a
/// name cannot pad its tail onto what looks like a separate line), and the
/// length is capped. The name can still read like a short sentence of its own
/// (`.`, `,` and `:` stay); it cannot continue or close text of the app.
pub(crate) fn sanitize_name(raw: &str) -> String {
    let mut out = String::new();
    let mut count = 0;
    for c in raw
        .chars()
        .filter(|c| is_name_char(*c) && !is_deceptive_unicode(*c))
    {
        if c == ' ' && out.ends_with(' ') {
            continue;
        }
        if count == MAX_NAME_CHARS {
            break;
        }
        out.push(c);
        count += 1;
    }
    out.trim().to_string()
}

/// The text table of the UI language; English for a language without one.
fn texts(language: PromptLanguage) -> &'static Texts {
    let code = match language {
        PromptLanguage::De => "de",
        PromptLanguage::En => "en",
        PromptLanguage::Other(l) => l.code,
    };
    TEXTS
        .iter()
        .find(|t| t.code == code)
        .unwrap_or_else(|| english())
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

/// The source of the request. The untrusted MCP client name is the very last
/// thing of the body: the `via_named` templates end with `{n}`, so no text of
/// the app follows it and a name cannot imitate the end of its own quote.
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
    // The server name is expanded before the source suffix is appended, so the
    // suffix (with the client name last) is never expanded again.
    format!(
        "{}{}",
        head.replace("{s}", &server),
        source_suffix(texts, &request.source)
    )
}

/// The name of the Android notification channel, in the UI language.
#[cfg(any(target_os = "android", test))]
pub(crate) fn channel_name(language: PromptLanguage) -> &'static str {
    texts(language).channel_name
}

/// The body for the freedesktop notification service, which renders a
/// small markup language (`<b>`, `<a href>`, …) in the body. A server or
/// client name is untrusted text, so markup characters are escaped there;
/// other platforms show the body as it is.
#[cfg(any(not(target_os = "android"), test))]
pub(crate) fn body_for_platform(body: &str) -> Cow<'_, str> {
    escape_markup_if(cfg!(target_os = "linux"), body)
}

#[cfg(any(not(target_os = "android"), test))]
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
    fn runs_of_spaces_in_a_name_collapse_before_the_length_cap() {
        assert_eq!(sanitize_name("a      b"), "a b");
        assert_eq!(sanitize_name("  a  b  "), "a b");
        let padded = format!("x{}tail", " ".repeat(200));
        assert_eq!(sanitize_name(&padded), "x tail");
    }

    /// `is_name_char` combines the mark data of `unicode-normalization` with
    /// `char::is_alphanumeric` of the toolchain. A crate older than the
    /// toolchain does not know marks that std already counts as letters, so
    /// they would slip through; a newer crate only drops more.
    #[test]
    fn mark_data_is_not_older_than_the_unicode_version_of_the_toolchain() {
        assert!(
            unicode_normalization::UNICODE_VERSION >= char::UNICODE_VERSION,
            "update unicode-normalization to the Unicode version of rust-toolchain.toml: {:?} < {:?}",
            unicode_normalization::UNICODE_VERSION,
            char::UNICODE_VERSION
        );
    }

    /// Combining marks added in Unicode 18, some of which count as letters
    /// (U+05C8, U+05C9, U+10ECB..U+10ECD) once the toolchain knows them, are
    /// dropped from a name.
    #[test]
    fn unicode_18_combining_marks_are_dropped_from_a_name() {
        for mark in [
            '\u{05C8}',
            '\u{05C9}',
            '\u{10ECB}',
            '\u{10ECC}',
            '\u{10ECD}',
            '\u{0B53}',
            '\u{10EF3}',
            '\u{10EF5}',
            '\u{10EF7}',
            '\u{10EF8}',
            '\u{11DF0}',
        ] {
            // Direct check of the crate's mark data: red with a crate older than Unicode 18,
            // even when the toolchain does not know the character yet.
            assert!(is_combining_mark(mark), "{mark:?}");
            assert!(!is_name_char(mark), "{mark:?}");
            assert_eq!(sanitize_name(&format!("clie{mark}nt")), "client");
        }
    }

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
            assert!(!t.channel_name.is_empty(), "{code}");
            assert!(t.via_named.ends_with("{n}"), "{code}");
            assert_eq!(t.via_named.matches("{n}").count(), 1, "{code}");
            assert!(!t.via_anonymous.contains("{n}"), "{code}");
            assert!(t.categories.iter().all(|c| !c.is_empty()), "{code}");
        }
    }
}
