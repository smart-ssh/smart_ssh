//! Issue #2047 (Spec 0064, Part 8): the history entries that carry note text
//! (`<note_change>`, `<note_update_result>`): the text of a note change and
//! the neutralising of entries that are out of date.

use ssh_manager_core::ai::{ChatMessage, MessageContent, Role};

use crate::system_prompt::PromptLanguage;

/// Issue #2047 (Spec 0064, Part 8): text of the history entry that tells the
/// model the effective notes changed during the session. `fenced` is the
/// redacted and fenced note text (Spec 0039, ADR 0034).
pub(crate) fn note_change_text(fenced: &str, language: PromptLanguage) -> String {
    let (intro, empty) = match language {
        PromptLanguage::De => (
            "Die Notizen zu diesem Server haben sich während der Sitzung geändert und \
             ersetzen die Notizen im System-Prompt. Aktuell:",
            "(keine Notizen mehr)",
        ),
        _ => (
            "The notes for this server changed during the session and replace the notes \
             in the system prompt. They now read:",
            "(no notes any more)",
        ),
    };
    let body = if fenced.is_empty() { empty } else { fenced };
    format!("<note_change>\n{intro}\n{body}\n</note_change>")
}

/// Issue #2047 (Spec 0064, Part 8): replaces the text of every note entry
/// (`<note_change>`, `<note_update_result>`) in `history` by a notice without
/// note text. Used on the outgoing copy where the system text gets the
/// current notes although older entries are read again: such an entry says it replaces the
/// system prompt and would override the newer note. Entries are kept, so the
/// model still sees that something happened and the order does not change.
pub(crate) fn neutralize_note_entries(history: &mut [ChatMessage], language: PromptLanguage) {
    let notice = match language {
        PromptLanguage::De => {
            "(Ein früherer Stand der Notizen. Der Text ist hier ausgelassen; es gelten die \
             Notizen im System-Prompt und spätere Änderungen.)"
        }
        _ => {
            "(An earlier state of the notes. Its text is left out here; the notes in the \
             system prompt and later changes apply.)"
        }
    };
    for message in history {
        if message.role != Role::ActionResult {
            continue;
        }
        let MessageContent::Text(text) = &mut message.content else {
            continue;
        };
        let tag = if text.starts_with("<note_change>") {
            "note_change"
        } else if text.starts_with("<note_update_result ") {
            "note_update_result"
        } else {
            continue;
        };
        *text = format!("<{tag}>\n{notice}\n</{tag}>");
    }
}
