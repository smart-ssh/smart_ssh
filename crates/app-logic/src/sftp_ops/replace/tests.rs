use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use ssh_manager_core::ssh::mock::{lstat_entry, MockSftpSession};
use ssh_manager_core::ssh::OpenFileAttributes;

use super::*;

fn remote() -> MockSftpSession {
    MockSftpSession::new()
        .with_dir("/t")
        .with_file("/t/a", "old")
}

async fn begin(
    remote: &MockSftpSession,
    path: &str,
    confirmed: &ConfirmedOverwrite,
) -> Result<Replacement, BeginFailure> {
    begin_replacement(&mut remote.clone(), path, confirmed).await
}

fn in_place() -> ConfirmedOverwrite {
    ConfirmedOverwrite {
        link_target: None,
        in_place: true,
        seen: None,
    }
}

/// The normal case: a temporary file next to the target, even if the
/// confirmation allowed writing in place.
#[tokio::test]
async fn test_2275_a_writable_folder_gets_a_temporary_file() {
    for confirmed in [ConfirmedOverwrite::default(), in_place()] {
        let remote = remote();
        let Ok(Replacement::Exchange(exchange)) = begin(&remote, "/t/a", &confirmed).await else {
            panic!("expected an exchange");
        };
        assert_eq!(exchange.target, "/t/a");
        assert!(exchange.temp.starts_with("/t/.smartssh-tmp-"));
        assert_eq!(remote.file_content("/t/a").unwrap(), b"old");
    }
}

#[tokio::test]
async fn test_2275_an_unwritable_folder_means_writing_in_place() {
    let remote = remote().with_unwritable_dir("/t");
    assert!(matches!(
        begin(&remote, "/t/a", &in_place()).await,
        Ok(Replacement::InPlace { path, .. }) if path == "/t/a"
    ));
    let refused = begin(&remote, "/t/a", &ConfirmedOverwrite::default()).await;
    assert_eq!(
        refused.err().unwrap().error.code,
        Some(REPLACE_IN_PLACE_UNCONFIRMED)
    );
}

#[tokio::test]
async fn test_2275_a_vanished_target_is_created() {
    assert!(matches!(
        begin(&remote(), "/t/gone", &ConfirmedOverwrite::default()).await,
        Ok(Replacement::Create { path }) if path == "/t/gone"
    ));
}

#[tokio::test]
async fn test_2275_folders_and_special_files_are_never_replaced() {
    for (path, is_dir) in [("/t/dir", true), ("/t/fifo", false)] {
        let remote = remote().with_lstat_rule(move |p| {
            (p == path).then(|| {
                let mut entry = lstat_entry(p, is_dir, false);
                entry.is_regular_file = Some(false);
                Ok(entry)
            })
        });
        let err = preview_overwrite(&mut remote.clone(), path)
            .await
            .unwrap_err();
        assert_eq!(err.code, Some(REPLACE_NOT_A_FILE), "{path}");
        let refused = begin(&remote, path, &in_place()).await;
        assert_eq!(refused.err().unwrap().error.code, Some(REPLACE_NOT_A_FILE));
        assert!(remote.calls().iter().all(|c| !c.starts_with("create")));
    }
}

#[tokio::test]
async fn test_2275_the_preview_leaves_no_file_behind() {
    let remote = remote();
    let shown = preview_overwrite(&mut remote.clone(), "/t/a")
        .await
        .unwrap();
    let shown = shown.unwrap();
    assert_eq!((shown.link_target, shown.in_place), (None, false));
    assert_eq!(remote.paths(), vec!["/t/a".to_string()]);
}

#[tokio::test]
async fn test_2275_a_probe_file_that_stays_is_named() {
    let remote = remote().with_remove_failure_containing(TEMP_PREFIX);
    let err = preview_overwrite(&mut remote.clone(), "/t/a")
        .await
        .unwrap_err();
    assert_eq!(err.code, Some(REPLACE_TEMP_LEFT));
    let temp = remote
        .paths()
        .into_iter()
        .find(|p| p.contains(TEMP_PREFIX))
        .unwrap();
    assert!(err.message.ends_with(&format!(": '{temp}'")));
}

/// A writer whose server refuses to change the permissions, or accepts a
/// change of the owner without applying it.
struct Faulty {
    inner: Box<dyn ExclusiveFileWriter>,
    refuses_permissions: bool,
    ignores_owner: bool,
    ignores_permissions: bool,
    owner_error: Option<fn() -> SshError>,
}

impl Faulty {
    fn new(inner: Box<dyn ExclusiveFileWriter>) -> Self {
        Self {
            inner,
            refuses_permissions: false,
            ignores_owner: false,
            ignores_permissions: false,
            owner_error: None,
        }
    }
}

#[async_trait::async_trait]
impl ExclusiveFileWriter for Faulty {
    async fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), SshError> {
        self.inner.write(offset, data).await
    }
    async fn attributes(&mut self) -> Result<OpenFileAttributes, SshError> {
        self.inner.attributes().await
    }
    async fn set_owner(&mut self, uid: u32, gid: u32) -> Result<(), SshError> {
        if let Some(error) = self.owner_error {
            return Err(error());
        }
        if self.ignores_owner {
            return Ok(());
        }
        self.inner.set_owner(uid, gid).await
    }
    async fn set_permissions(&mut self, mode: u32) -> Result<(), SshError> {
        if self.refuses_permissions {
            return Err(SshError::SftpPermissionDenied("fchmod".to_string()));
        }
        if self.ignores_permissions {
            return Ok(());
        }
        self.inner.set_permissions(mode).await
    }
    async fn truncate(&mut self) -> Result<(), SshError> {
        self.inner.truncate().await
    }
    async fn finish(self: Box<Self>) -> Result<(), SshError> {
        self.inner.finish().await
    }
}

async fn exchange(remote: &MockSftpSession) -> Exchange {
    match begin(remote, "/t/a", &ConfirmedOverwrite::default()).await {
        Ok(Replacement::Exchange(exchange)) => *exchange,
        _ => panic!("expected an exchange"),
    }
}

#[tokio::test]
async fn test_2275_refused_permissions_leave_the_target() {
    let remote = remote();
    let mut exchange = exchange(&remote).await;
    exchange.writer = Box::new(Faulty {
        refuses_permissions: true,
        ..Faulty::new(exchange.writer)
    });
    let result = finish_replacement(&mut remote.clone(), "/t/a", exchange).await;
    assert!(
        matches!(&result, Err(FinishFailure::Discard(e)) if e.code == Some(REPLACE_ATTRIBUTES_FAILED)),
        "{result:?}"
    );
    assert_eq!(remote.file_content("/t/a").unwrap(), b"old");
}

#[tokio::test]
async fn test_2275_an_owner_change_that_is_not_applied_counts_as_not_kept() {
    let remote = remote().with_login(1000, 1000).with_owner("/t/a", 33, 34);
    let old = remote.clone().lstat("/t/a").await.unwrap();
    let writer = remote
        .clone()
        .create_private_file_writer("/t/new")
        .await
        .unwrap();
    let mut writer = Faulty {
        ignores_owner: true,
        ..Faulty::new(writer)
    };
    assert_eq!(
        probe_owner(&mut writer, &old).await.unwrap(),
        OwnerProbe::Fixed
    );
}

/// The removal of the target failed and it cannot be seen afterwards: the
/// temporary file may be the only copy, so it stays and is named.
#[tokio::test]
async fn test_2275_an_unknown_target_after_a_failed_removal_keeps_the_temporary_file() {
    // How many more `lstat` calls of the target answer.
    let answers = Arc::new(AtomicUsize::new(usize::MAX));
    let left = answers.clone();
    let remote = remote()
        .with_remove_failure_containing("/t/a")
        .with_lstat_rule(move |path| {
            (path == "/t/a"
                && left
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                    .is_err())
            .then(|| Err(SshError::ChannelError("gone".to_string())))
        });
    let exchange = exchange(&remote).await;
    let temp = exchange.temp.clone();
    // The look at the target before the exchange still answers.
    answers.store(1, Ordering::SeqCst);

    let result = finish_replacement(&mut remote.clone(), "/t/a", exchange).await;

    let Err(FinishFailure::Keep(err)) = result else {
        panic!("{result:?}");
    };
    assert_eq!(err.code, Some(REPLACE_RENAME_FAILED));
    assert!(err.message.ends_with(&format!(": '{temp}'")));
    assert!(remote.paths().contains(&temp));
}

/// An open of the temporary file that fails without a refusal may have
/// created it.
#[tokio::test]
async fn test_2275_a_temporary_file_of_a_failed_open_is_removed_or_named() {
    let failing = || remote().with_writer_open_error(|| SshError::ChannelError("lost".to_string()));
    for (remote, stays) in [
        (failing(), false),
        (failing().with_remove_failure_containing(TEMP_PREFIX), true),
    ] {
        let failure = begin(&remote, "/t/a", &ConfirmedOverwrite::default())
            .await
            .err()
            .unwrap();
        assert_eq!(failure.leftover.is_some(), stays);
        assert!(remote
            .calls()
            .iter()
            .any(|c| c.starts_with("remove /t/.smartssh-tmp-")));
    }
}

#[test]
fn test_2275_the_temporary_file_lies_in_the_folder_of_the_target() {
    assert_eq!(sibling("/a/b", "x"), "/a/x");
    assert_eq!(sibling("/b", "x"), "/x");
    assert_eq!(sibling("./b", "x"), "./x");
    assert_eq!(sibling("b", "x"), "x");
}

/// A linked folder above the target: the confirmation names the real file, and
/// everything happens next to it.
#[tokio::test]
async fn test_2275_a_linked_folder_is_shown_and_used_as_resolved() {
    let remote = remote()
        .with_dir("/r")
        .with_file("/r/a", "old")
        .with_real_path("/t", "/r");
    let shown = preview_overwrite(&mut remote.clone(), "/t/a")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(shown.link_target.as_deref(), Some("/r/a"));
    let refused = begin(&remote, "/t/a", &ConfirmedOverwrite::default()).await;
    assert_eq!(
        refused.err().unwrap().error.code,
        Some(REPLACE_LINK_CHANGED)
    );
    let Ok(Replacement::Exchange(exchange)) = begin(&remote, "/t/a", &shown).await else {
        panic!("expected an exchange");
    };
    assert_eq!(exchange.target, "/r/a");
    assert!(exchange.temp.starts_with("/r/"), "{}", exchange.temp);
}

#[tokio::test]
async fn test_2275_a_target_that_changed_since_the_preview_is_refused() {
    let remote = remote();
    let shown = preview_overwrite(&mut remote.clone(), "/t/a")
        .await
        .unwrap()
        .unwrap();
    remote.clone().set_permissions("/t/a", 0o666).await.unwrap();
    let refused = begin(&remote, "/t/a", &shown).await;
    assert_eq!(
        refused.err().unwrap().error.code,
        Some(REPLACE_TARGET_CHANGED)
    );
}

#[tokio::test]
async fn test_2275_a_target_that_changes_during_the_upload_is_not_replaced() {
    let remote = remote();
    let exchange = exchange(&remote).await;
    remote.clone().set_permissions("/t/a", 0o666).await.unwrap();
    let result = finish_replacement(&mut remote.clone(), "/t/a", exchange).await;
    assert!(
        matches!(&result, Err(FinishFailure::Discard(e)) if e.code == Some(REPLACE_TARGET_CHANGED)),
        "{result:?}"
    );
    assert_eq!(remote.file_content("/t/a").unwrap(), b"old");
}

#[tokio::test]
async fn test_2275_set_uid_is_not_carried_over_to_new_content() {
    let remote = remote();
    remote
        .clone()
        .set_permissions("/t/a", 0o4755)
        .await
        .unwrap();
    let exchange = exchange(&remote).await;
    finish_replacement(&mut remote.clone(), "/t/a", exchange)
        .await
        .unwrap();
    assert_eq!(remote.file_permissions("/t/a"), Some(0o755));
}

/// The change of owner is tried on a file of its own, which is removed.
#[tokio::test]
async fn test_2275_the_content_file_never_had_another_owner() {
    let remote = remote().with_login(1000, 1000).with_owner("/t/a", 33, 34);
    let exchange = exchange(&remote).await;
    let calls = remote.calls();
    assert!(calls.iter().any(|c| c.starts_with("fchown ")), "{calls:?}");
    assert!(
        calls
            .iter()
            .all(|c| !c.starts_with(&format!("fchown {} ", exchange.temp))),
        "{calls:?}"
    );
    let temps = remote
        .paths()
        .into_iter()
        .filter(|p| p.contains(TEMP_PREFIX))
        .collect::<Vec<_>>();
    assert_eq!(temps, vec![exchange.temp.clone()]);
}

#[tokio::test]
async fn test_2275_only_a_refused_owner_change_means_writing_in_place() {
    let remote = remote().with_login(1000, 1000).with_owner("/t/a", 33, 34);
    let old = remote.clone().lstat("/t/a").await.unwrap();
    let writer = remote
        .clone()
        .create_private_file_writer("/t/new")
        .await
        .unwrap();
    let mut writer = Faulty {
        owner_error: Some(|| SshError::ChannelError("lost".to_string())),
        ..Faulty::new(writer)
    };
    assert!(probe_owner(&mut writer, &old).await.is_err());
}

#[tokio::test]
async fn test_2275_a_temporary_file_others_can_read_gets_no_content() {
    let remote = remote();
    // A server that ignored the mode asked for at the open.
    let open = || async {
        let mut sftp = remote.clone();
        let _ = sftp.remove("/t/loose").await;
        sftp.create_file_exclusive_writer("/t/loose").await.unwrap()
    };
    let mut refused = Faulty {
        refuses_permissions: true,
        ..Faulty::new(open().await)
    };
    let err = ensure_private(&mut refused).await.unwrap_err();
    assert_eq!(err.code, Some(REPLACE_TEMP_NOT_PRIVATE));
    let mut ignored = Faulty {
        ignores_permissions: true,
        ..Faulty::new(open().await)
    };
    assert!(ensure_private(&mut ignored).await.is_err());
    let mut tightened = Faulty::new(open().await);
    ensure_private(&mut tightened).await.unwrap();
    assert_eq!(remote.file_permissions("/t/loose"), Some(0o600));
}

#[tokio::test]
async fn test_2275_a_file_other_than_the_checked_one_is_not_emptied() {
    let remote = remote().with_unwritable_dir("/t");
    let Ok(Replacement::InPlace { path, checked }) = begin(&remote, "/t/a", &in_place()).await
    else {
        panic!("expected writing in place");
    };
    remote.clone().set_permissions("/t/a", 0o600).await.unwrap();
    let mut writer = remote.clone().open_file_writer(&path).await.unwrap();
    let err = truncate_checked(writer.as_mut(), &path, &checked)
        .await
        .unwrap_err();
    assert_eq!(err.code, Some(REPLACE_TARGET_CHANGED));
    assert_eq!(remote.file_content("/t/a").unwrap(), b"old");
}

/// The temporary file was there; "no such file" means it may have moved.
#[tokio::test]
async fn test_2275_a_temporary_file_that_vanished_is_reported() {
    assert_eq!(
        remove_temp(&mut remote(), "/t/gone").await.as_deref(),
        Some("/t/gone")
    );
}

/// Something appears at a vanished target between the last look and the rename.
#[tokio::test]
async fn test_2275_a_vanished_target_is_never_renamed_over() {
    let hidden = Arc::new(AtomicUsize::new(0));
    let hide = hidden.clone();
    let remote = remote().with_lstat_rule(move |path| {
        (path == "/t/a" && hide.load(Ordering::SeqCst) == 1)
            .then(|| Err(SshError::SftpNoSuchFile(path.to_string())))
    });
    let exchange = exchange(&remote).await;
    hidden.store(1, Ordering::SeqCst);
    let result = finish_replacement(&mut remote.clone(), "/t/a", exchange).await;
    assert!(
        matches!(result, Err(FinishFailure::Discard(_))),
        "{result:?}"
    );
    assert_eq!(remote.file_content("/t/a").unwrap(), b"old");
}

/// The exchange itself tightens a temporary file the server created with
/// another mode, before any content.
#[tokio::test]
async fn test_2275_a_temporary_file_created_readable_is_tightened_first() {
    let remote = remote().with_private_mode(0o644);
    let exchange = exchange(&remote).await;
    assert_eq!(remote.file_permissions(&exchange.temp), Some(0o600));
    assert_eq!(remote.file_content(&exchange.temp).unwrap(), b"");
}
