//! Named like an allowed module, at another path: still reported.

#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

pub(crate) fn via_same_file_name() {
    let _ = rfd::MessageDialog::new();
    let _ = rfd::AsyncMessageDialog::default();
}
