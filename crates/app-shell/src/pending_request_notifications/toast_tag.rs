//! Windows toast identity: every pending-request toast carries a tag derived
//! from its request id and one fixed group, so one toast or all of them can
//! be removed from the Action Center.

use app_logic::pending_request_notifier::PendingRequestId;

/// The group of all pending-request toasts.
pub(super) const TOAST_GROUP: &str = "pending-requests";

/// Tags are limited to 64 characters; a hyphenated UUID has 36.
pub(super) fn toast_tag(id: PendingRequestId) -> String {
    id.to_string()
}

/// Escapes text for an XML text node of the toast template.
pub(super) fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tag_is_unique_per_id_and_short_enough() {
        let (a, b) = (PendingRequestId::new_v4(), PendingRequestId::new_v4());
        assert_ne!(toast_tag(a), toast_tag(b));
        assert_eq!(toast_tag(a), toast_tag(a));
        assert!(toast_tag(a).len() <= 64);
    }

    #[test]
    fn xml_text_escapes_markup() {
        assert_eq!(xml_text("a<b>&c"), "a&lt;b&gt;&amp;c");
        assert_eq!(xml_text("plain"), "plain");
    }
}
