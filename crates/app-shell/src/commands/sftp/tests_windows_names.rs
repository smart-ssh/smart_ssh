//! Issue #2256: a name Windows would change or read as a device creates no
//! local file, in any caller of `safe_local_segment`. The Windows rules are
//! forced on, so these tests run on every system.

use std::path::{Path, PathBuf};

use super::local_path_tests::{setup, Setup};
use super::*;
use crate::commands::elevation::ForceWindowsNameRules;
use crate::file_clipboard::FileClipboard;

const CODE: Option<&str> = Some("SFTP_UNSAFE_FILE_NAME");

fn channel(s: &Setup) -> BrowserChannel {
    BrowserChannel::for_tests(&s.registry, s.session_id, None)
}

/// Every file (not folder) below `dir`.
fn files_below(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(files_below(&path));
        } else {
            files.push(path);
        }
    }
    files
}

async fn assert_download_refused(s: &Setup, remote_path: &str) {
    let target = tempfile::tempdir().unwrap();
    let err = download_entry_to(
        &s.emitter,
        &s.session,
        &channel(s),
        s.session_id,
        remote_path,
        target.path(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, CODE, "{}", err.message);
    assert_eq!(files_below(target.path()), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn test_download_of_a_refused_name_creates_no_file() {
    let _windows = ForceWindowsNameRules::new();
    let s = setup().await;
    let _ = s.remote.clone().with_file("/srv/nul.txt", b"x".to_vec());

    assert_download_refused(&s, "/srv/nul.txt").await;
}

#[tokio::test]
async fn test_folder_download_with_a_refused_entry_creates_no_file_for_it() {
    let _windows = ForceWindowsNameRules::new();
    let s = setup().await;
    let _ = s
        .remote
        .clone()
        .with_dir("/srv/data")
        .with_file("/srv/data/report.", b"x".to_vec());

    assert_download_refused(&s, "/srv/data").await;
}

#[tokio::test]
async fn test_folder_download_creates_no_folder_for_a_refused_nested_folder() {
    let _windows = ForceWindowsNameRules::new();
    let s = setup().await;
    let _ = s
        .remote
        .clone()
        .with_dir("/srv/data")
        .with_listed_dir("/srv/data/com1")
        .with_file("/srv/data/com1/a.txt", b"x".to_vec());
    let target = tempfile::tempdir().unwrap();

    let err = download_entry_to(
        &s.emitter,
        &s.session,
        &channel(&s),
        s.session_id,
        "/srv/data",
        target.path(),
    )
    .await
    .unwrap_err();

    assert_eq!(err.code, CODE, "{}", err.message);
    // The accepted root was created, the refused folder inside it was not.
    assert!(target.path().join("data").is_dir());
    assert!(!target.path().join("data").join("com1").exists());
}

#[tokio::test]
async fn test_folder_download_of_a_refused_folder_creates_nothing() {
    let _windows = ForceWindowsNameRules::new();
    let s = setup().await;
    let _ = s
        .remote
        .clone()
        .with_dir("/srv/aux")
        .with_file("/srv/aux/a.txt", b"x".to_vec());
    let target = tempfile::tempdir().unwrap();

    let err = download_entry_to(
        &s.emitter,
        &s.session,
        &channel(&s),
        s.session_id,
        "/srv/aux",
        target.path(),
    )
    .await
    .unwrap_err();

    assert_eq!(err.code, CODE, "{}", err.message);
    assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn test_open_locally_of_a_refused_name_creates_no_file() {
    let _windows = ForceWindowsNameRules::new();
    let s = setup().await;
    let _ = s.remote.clone().with_file("/srv/CON", b"x".to_vec());

    let err = open_for_editing_impl(
        &s.session,
        &channel(&s),
        s.edit_root(),
        s.session_id,
        "/srv/CON",
        1024,
    )
    .await
    .unwrap_err();

    assert_eq!(err.code, CODE, "{}", err.message);
    assert_eq!(files_below(s.edit_root.path()), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn test_copy_file_of_a_refused_name_stages_no_file() {
    let _windows = ForceWindowsNameRules::new();
    let s = setup().await;
    let _ = s.remote.clone().with_file("/srv/com¹.log", b"x".to_vec());
    let cache = tempfile::tempdir().unwrap();
    let root = cache.path().join("clipboard");

    let err = copy_file_impl(
        CopyFileContext {
            sessions: &s.sessions,
            registry: &s.registry,
            jobs: &CopyContentJobs::default(),
            clipboard: &FileClipboard::default(),
            root: Some(root.clone()),
        },
        s.session_id,
        "/srv/com¹.log".to_string(),
        None,
        "request",
        |_| {},
    )
    .await
    .unwrap_err();

    assert_eq!(err.code, CODE, "{}", err.message);
    // Staging creates the root first, so it would exist after any attempt.
    assert!(!root.exists());
}
