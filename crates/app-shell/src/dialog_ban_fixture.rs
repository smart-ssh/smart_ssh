//! Never compiled in a normal build: the feature `dialog-ban-fixture` exists
//! only for `tests/dialog_ban.rs`, which runs clippy over this file and
//! expects every construction below to be reported (issue #2271). There is
//! deliberately no `allow` here.

use tauri::{AppHandle, Runtime};
use tauri_plugin_dialog::DialogExt;

pub(crate) fn via_plugin<R: Runtime>(app: &AppHandle<R>) {
    let _ = app.dialog().message("plugin");
}

pub(crate) fn via_plugin_builder<R: Runtime>(app: &AppHandle<R>) {
    let _ = tauri_plugin_dialog::MessageDialogBuilder::new(app.dialog().clone(), "t", "m");
}

pub(crate) fn via_rfd_new() {
    let _ = rfd::MessageDialog::new();
    let _ = rfd::AsyncMessageDialog::new();
}

pub(crate) fn via_rfd_default() {
    let _ = rfd::MessageDialog::default();
    let _ = <rfd::AsyncMessageDialog as Default>::default();
}
