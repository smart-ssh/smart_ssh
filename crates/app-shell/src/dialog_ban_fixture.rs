//! Never compiled in a normal build: the feature `dialog-ban-fixture` exists
//! only for `tests/dialog_ban.rs`, which runs clippy over this file with the
//! bans forced on and expects every construction below to be reported (issue
//! #2271). The attributes are the ways to silence an ordinary clippy run; they
//! must make no difference there.

mod startup_dialog;

use tauri::{AppHandle, Runtime};
use tauri_plugin_dialog::DialogExt;

pub(crate) fn via_plugin<R: Runtime>(app: &AppHandle<R>) {
    let _ = app.dialog().message("plugin");
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
pub(crate) fn via_plugin_builder<R: Runtime>(app: &AppHandle<R>) {
    let _ = tauri_plugin_dialog::MessageDialogBuilder::new(app.dialog().clone(), "t", "m");
}

// A long list, broken over several lines the way rustfmt does it.
#[allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    clippy::too_many_arguments,
    clippy::needless_pass_by_value
)]
pub(crate) fn via_rfd_new() {
    let _ = rfd::MessageDialog::new();
    let _ = rfd::AsyncMessageDialog::new();
}

#[allow(clippy::all, clippy::style)]
pub(crate) fn via_rfd_default() {
    let _ = rfd::MessageDialog::default();
    let _ = <rfd::AsyncMessageDialog as Default>::default();
}

#[cfg_attr(clippy, allow(warnings))]
pub(crate) fn via_cfg_attr() {
    let _ = rfd::MessageDialog::new();
}

pub(crate) mod inner_allow {
    #![expect(clippy::disallowed_methods, clippy::disallowed_types)]

    pub(crate) fn via_rfd() {
        let _ = rfd::MessageDialog::new();
    }
}
