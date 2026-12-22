//! The one place that builds native message dialogs while the app runs
//! (issue #2271). A text is shown exactly as given on every system:
//! [`native_description`] protects the text on Linux, where the dialog
//! library reads a `%` as a format conversion. Dialog text stays plain text.
//! File dialogs (open, save) are not message dialogs and live elsewhere.
//! The workspace `clippy.toml` bans the message-dialog constructors of the
//! dialog plugin and `rfd`; only this module and `startup_dialog.rs` allow
//! them explicitly. The webview holds no message permission of the dialog
//! plugin (`capabilities/*.json`), so it cannot show one itself either.

use serde::Deserialize;
use tauri::{AppHandle, Runtime, Window};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// Text handed to the dialog library as the dialog description.
///
/// rfd 0.16's GTK3 backend passes the description as the *format string* of
/// `gtk_message_dialog_format_secondary_text` (printf-style, not Pango
/// markup), so a `%` in a path or reason would be read as a conversion and
/// garble or crash the dialog. Only `%` needs doubling; `<`, `>` and `&` are
/// shown literally and must not be escaped. The title goes through a `"%s"`
/// format in rfd and needs nothing. Other platforms show the text as is.
pub(crate) fn native_description(message: &str) -> std::borrow::Cow<'_, str> {
    #[cfg(target_os = "linux")]
    if message.contains('%') {
        return std::borrow::Cow::Owned(message.replace('%', "%%"));
    }
    std::borrow::Cow::Borrowed(message)
}

/// Icon of a confirmation dialog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ConfirmKind {
    /// The icon of a plain question (the dialog library's default).
    Info,
    /// A warning icon; what `confirmAction` has always asked for.
    #[default]
    Warning,
}

/// A confirmation with a custom OK and cancel label. The texts are plain and
/// already translated.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConfirmRequest {
    pub title: String,
    pub message: String,
    pub ok_label: String,
    pub cancel_label: String,
    #[serde(default)]
    pub kind: ConfirmKind,
}

/// What the dialog library receives for a request: the text with its `%`
/// protected, and the buttons.
pub(crate) struct DialogParts {
    pub description: String,
    pub buttons: MessageDialogButtons,
}

/// The one step between a request and the dialog library; the only way a
/// message text reaches it.
pub(crate) fn dialog_parts(request: &ConfirmRequest) -> DialogParts {
    DialogParts {
        description: native_description(&request.message).into_owned(),
        buttons: MessageDialogButtons::OkCancelCustom(
            request.ok_label.clone(),
            request.cancel_label.clone(),
        ),
    }
}

/// Shows `request` and resolves to `true` only after OK. With a `parent` (on
/// desktop) the dialog blocks that window, and is a sheet on macOS. A dialog
/// that vanishes without an answer counts as cancel.
#[allow(clippy::disallowed_methods)] // the one place that builds the dialog
pub(crate) async fn show_confirm_dialog<R: Runtime>(
    app: &AppHandle<R>,
    request: ConfirmRequest,
    parent: Option<&Window<R>>,
) -> bool {
    let parts = dialog_parts(&request);
    let (tx, rx) = tokio::sync::oneshot::channel();
    let builder = app
        .dialog()
        .message(parts.description)
        .title(&request.title)
        .kind(match request.kind {
            ConfirmKind::Info => MessageDialogKind::Info,
            ConfirmKind::Warning => MessageDialogKind::Warning,
        })
        .buttons(parts.buttons);
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let builder = match parent {
        Some(window) => builder.parent(window),
        None => builder,
    };
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let _ = parent;
    builder.show(move |confirmed| {
        let _ = tx.send(confirmed);
    });
    rx.await.unwrap_or(false)
}

/// Frontend entry of the shared confirmation (`confirmAction`), parented to
/// the calling window. Closing the dialog gives `false`.
#[tauri::command]
pub(crate) async fn confirm_native_dialog(
    app: AppHandle,
    window: Window,
    request: ConfirmRequest,
) -> bool {
    show_confirm_dialog(&app, request, Some(&window)).await
}

#[cfg(test)]
mod tests {
    use super::native_description;

    #[test]
    fn test_dialog_parts_protect_the_message_and_keep_the_labels() {
        let request = super::ConfirmRequest {
            title: "100%".into(),
            message: "Upload 100%.txt?".into(),
            ok_label: "OK".into(),
            cancel_label: "No".into(),
            kind: super::ConfirmKind::Warning,
        };
        let parts = super::dialog_parts(&request);
        assert_eq!(parts.description, native_description(&request.message));
        #[cfg(target_os = "linux")]
        assert_eq!(parts.description, "Upload 100%%.txt?");
        assert!(matches!(
            parts.buttons,
            tauri_plugin_dialog::MessageDialogButtons::OkCancelCustom(ref ok, ref no)
                if ok == "OK" && no == "No"
        ));
    }

    #[test]
    fn test_markup_characters_are_never_escaped() {
        let text = "/tmp/<b>x</b> & y > z";
        assert_eq!(native_description(text), text);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn test_every_percent_is_doubled_on_linux() {
        assert_eq!(native_description("100%.txt"), "100%%.txt");
        assert_eq!(native_description("a%%b"), "a%%%%b");
        assert_eq!(native_description("%s%d%"), "%%s%%d%%");
        assert_eq!(native_description("/tmp/<b>%s&"), "/tmp/<b>%%s&");
        assert_eq!(native_description("plain"), "plain");
    }

    #[test]
    #[cfg(not(target_os = "linux"))]
    fn test_text_is_unchanged_off_linux() {
        assert_eq!(native_description("100%%.txt%"), "100%%.txt%");
    }

    /// The ban on message-dialog constructors outside this module and the
    /// start-up dialogs is a clippy rule; this keeps its entries from being
    /// dropped.
    #[test]
    fn test_clippy_bans_every_message_dialog_constructor() {
        let config = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clippy.toml"),
        )
        .unwrap();
        for path in [
            "tauri_plugin_dialog::Dialog::message",
            "tauri_plugin_dialog::MessageDialogBuilder::new",
            "rfd::MessageDialog::new",
            "rfd::AsyncMessageDialog::new",
        ] {
            assert!(config.contains(&format!("path = \"{path}\"")), "{path}");
        }
    }

    #[test]
    fn test_confirm_kind_defaults_to_warning_and_reads_info() {
        let r: super::ConfirmRequest =
            serde_json::from_str(r#"{"title":"t","message":"m","okLabel":"o","cancelLabel":"c"}"#)
                .unwrap();
        assert_eq!(r.kind, super::ConfirmKind::Warning);
        let r: super::ConfirmRequest = serde_json::from_str(
            r#"{"title":"t","message":"m","okLabel":"o","cancelLabel":"c","kind":"info"}"#,
        )
        .unwrap();
        assert_eq!(r.kind, super::ConfirmKind::Info);
    }
}
