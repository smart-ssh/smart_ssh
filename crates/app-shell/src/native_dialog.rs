//! The one place that builds native message dialogs while the app runs
//! (issue #2271). A text is shown exactly as given on every system:
//! [`native_description`] protects the text on Linux, where the dialog
//! library reads a `%` as a format conversion. Dialog text stays plain text.
//! File dialogs (open, save) are not message dialogs and live elsewhere.
//! `test_native_dialog_guard_no_message_dialog_outside_this_module` fails when a message dialog is built
//! anywhere else in the Rust code.

use serde::Deserialize;
use tauri::{AppHandle, Runtime};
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

/// A confirmation with a custom OK and cancel label. The texts are plain and
/// already translated.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConfirmRequest {
    pub title: String,
    pub message: String,
    pub ok_label: String,
    pub cancel_label: String,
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

/// Shows `request` as a warning dialog and resolves to `true` only after OK.
/// A dialog that vanishes without an answer counts as cancel.
pub(crate) async fn show_confirm_dialog<R: Runtime>(
    app: &AppHandle<R>,
    request: ConfirmRequest,
) -> bool {
    let parts = dialog_parts(&request);
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .message(parts.description)
        .title(&request.title)
        .kind(MessageDialogKind::Warning)
        .buttons(parts.buttons)
        .show(move |confirmed| {
            let _ = tx.send(confirmed);
        });
    rx.await.unwrap_or(false)
}

/// Frontend entry of the shared confirmation (`confirmAction`). Closing the
/// dialog gives `false`.
#[tauri::command]
pub(crate) async fn confirm_native_dialog(app: AppHandle, request: ConfirmRequest) -> bool {
    show_confirm_dialog(&app, request).await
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

    /// Message dialogs are built only in this module (issue #2271): a
    /// `.dialog().message(` / `MessageDialog::new` anywhere else (the typical
    /// direct forms, also when mentioned in a comment) would bypass
    /// `native_description`. The start-up dialogs before the Tauri
    /// runtime are the one allowed second place (they use `rfd`).
    #[test]
    fn test_native_dialog_guard_no_message_dialog_outside_this_module() {
        fn rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    rs_files(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        rs_files(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let offenders = offending_files(
            files
                .iter()
                .map(|p| (p.display().to_string(), std::fs::read_to_string(p).unwrap())),
        );
        assert!(
            offenders.is_empty(),
            "message dialog outside native_dialog: {offenders:?}"
        );
    }

    /// Files whose text builds a message dialog, except this module and the
    /// start-up dialogs.
    fn offending_files(files: impl Iterator<Item = (String, String)>) -> Vec<String> {
        files
            .filter(|(name, _)| {
                !name.ends_with("native_dialog.rs") && !name.ends_with("startup_dialog.rs")
            })
            .filter(|(_, text)| {
                let squashed: String = text.split_whitespace().collect();
                squashed.contains(".dialog().message(") || squashed.contains("MessageDialog::new")
            })
            .map(|(name, _)| name)
            .collect()
    }

    #[test]
    fn test_guard_finds_a_direct_message_dialog() {
        let bad = "app.dialog()\n    .message(text)\n    .show(f);".to_string();
        let good = "app.dialog().file().pick_file(f);".to_string();
        let hits =
            offending_files([("a.rs".to_string(), bad), ("b.rs".to_string(), good)].into_iter());
        assert_eq!(hits, ["a.rs"]);
    }
}
