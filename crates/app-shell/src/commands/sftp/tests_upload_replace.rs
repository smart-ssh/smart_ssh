//! Issue #2275: an existing file is replaced only once the new content is
//! complete.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use app_logic::folder_upload::OverwriteTarget;
use app_logic::sftp_ops::replace::{
    preview_overwrite, ConfirmedOverwrite, REPLACE_ATTRIBUTES_FAILED,
    REPLACE_ELEVATED_NOT_POSSIBLE, REPLACE_IN_PLACE_UNCONFIRMED, REPLACE_LINK_CHANGED,
    REPLACE_LINK_UNRESOLVED, REPLACE_NOT_A_FILE, REPLACE_RENAME_FAILED, REPLACE_TARGET_CHANGED,
};
use ssh_manager_core::ssh::mock::{lstat_entry, MockSftpSession};

use super::local_path_tests::{setup, Setup};
use super::*;
use crate::commands::elevation::{lock_browser_sftp, BrowserChannel};
use crate::elevated_sftp::ElevatedSftp;
use crate::file_ops::{OpKind, TRANSFER_CHUNK_BYTES};

const TARGET: &str = "/t/a.txt";

fn remote_with_target() -> MockSftpSession {
    MockSftpSession::new()
        .with_dir("/t")
        .with_file(TARGET, "old")
        .with_posix_rename()
}

fn source(s: &Setup, content: &[u8]) -> std::path::PathBuf {
    let dir = edit_session_dir_in(s.edit_root(), s.session_id).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.txt");
    std::fs::write(&path, content).unwrap();
    path
}

/// Three parts.
fn large() -> Vec<u8> {
    vec![b'n'; TRANSFER_CHUNK_BYTES * 2 + 5]
}

async fn connect(s: &Setup, remote: &MockSftpSession) {
    s.session.set_sftp_for_tests(Box::new(remote.clone())).await;
}

/// An elevated (root) channel over `remote`.
fn elevated(s: &Setup, remote: &MockSftpSession) -> BrowserChannel {
    s.registry.insert_for_tests(
        s.session_id,
        ElevatedSftp::new("root".to_string(), Box::new(remote.clone())),
    );
    BrowserChannel::for_tests(&s.registry, s.session_id, Some("root".to_string()))
}

async fn upload(
    s: &Setup,
    channel: &BrowserChannel,
    content: &[u8],
    path: &str,
    confirmed: &ConfirmedOverwrite,
) -> CommandResult<()> {
    let local = source(s, content);
    let granted = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        local.to_str().unwrap(),
    )?;
    upload_impl(
        &s.emitter,
        &s.session,
        channel,
        s.session_id,
        &granted,
        path,
        Some(confirmed),
    )
    .await
}

fn normal(s: &Setup) -> BrowserChannel {
    BrowserChannel::for_tests(&s.registry, s.session_id, None)
}

async fn preview(
    s: &Setup,
    channel: &BrowserChannel,
    path: &str,
) -> CommandResult<Option<ConfirmedOverwrite>> {
    let mut guard = lock_browser_sftp(&s.session, channel).await;
    let mut sftp = guard.sftp().await?;
    preview_overwrite(&mut sftp, path).await
}

fn end(s: &Setup) -> serde_json::Value {
    let events = s.emitter.events.lock().unwrap();
    events
        .iter()
        .rfind(|(name, _)| name == "sftp-transfer-finished")
        .map(|(_, payload)| payload["end"].clone())
        .expect("a finished event")
}

fn temp_files(remote: &MockSftpSession) -> Vec<String> {
    remote
        .paths()
        .into_iter()
        .filter(|p| p.contains(".smartssh-tmp-"))
        .collect()
}

fn assert_untouched(remote: &MockSftpSession) {
    assert_eq!(remote.file_content(TARGET).unwrap(), b"old");
    assert_eq!(temp_files(remote), Vec::<String>::new());
}

/// Nothing was created or written.
fn assert_nothing_sent(remote: &MockSftpSession) {
    let calls = remote.calls();
    assert!(
        calls.iter().all(|c| !c.starts_with("create_file")
            && !c.starts_with("exclusive_write")
            && !c.starts_with("remove")),
        "{calls:?}"
    );
}

/// AC 1: cancelled after the first of three parts.
#[tokio::test]
async fn test_2275_a_stopped_overwrite_keeps_the_old_file_and_leaves_nothing() {
    let s = setup().await;
    let transfer_id = uuid::Uuid::new_v4();
    let ops = s.registry.ops().clone();
    let session_id = s.session_id;
    let remote = remote_with_target().with_on_write(move |_, _| {
        ops.cancel(session_id, transfer_id);
    });
    connect(&s, &remote).await;
    let channel = normal(&s);
    let local = source(&s, &large());
    let guard = channel.register_op(transfer_id, OpKind::Upload, TARGET);
    let run = FileRun {
        emitter: &s.emitter,
        session: &s.session,
        channel: &channel,
        session_id,
        op: guard.handle(),
        folder: false,
    };

    transfer::upload_file(
        &run,
        transfer_id,
        &local,
        TARGET,
        0,
        Some(&ConfirmedOverwrite::default()),
    )
    .await
    .expect_err("cancelled");

    assert_untouched(&remote);
    assert_eq!(end(&s)["state"], "cancelled", "{}", end(&s));
    assert!(end(&s)["incompleteRemotePath"].is_null(), "{}", end(&s));
}

/// AC 1: an error in the middle, at the close and at the exchange.
#[tokio::test]
async fn test_2275_a_failed_overwrite_keeps_the_old_file_and_leaves_nothing() {
    for remote in [
        remote_with_target().with_write_failure_containing(".smartssh-tmp-"),
        remote_with_target().with_finish_failure_containing(".smartssh-tmp-"),
        MockSftpSession::new()
            .with_dir("/t")
            .with_file(TARGET, "old")
            .with_remove_failure_containing(TARGET),
    ] {
        let s = setup().await;
        connect(&s, &remote).await;
        upload(
            &s,
            &normal(&s),
            &large(),
            TARGET,
            &ConfirmedOverwrite::default(),
        )
        .await
        .expect_err("fails");
        assert_untouched(&remote);
        assert_eq!(end(&s)["state"], "failed");
    }
}

/// A temporary file that cannot be removed is named.
#[tokio::test]
async fn test_2275_a_temporary_file_that_stays_is_named() {
    let s = setup().await;
    let remote = remote_with_target()
        .with_write_failure_containing(".smartssh-tmp-")
        .with_remove_failure_containing(".smartssh-tmp-");
    connect(&s, &remote).await;
    upload(
        &s,
        &normal(&s),
        b"new",
        TARGET,
        &ConfirmedOverwrite::default(),
    )
    .await
    .expect_err("fails");
    let temp = temp_files(&remote);
    assert_eq!(temp.len(), 1);
    assert_eq!(end(&s)["incompleteRemotePath"], temp[0].as_str());
    assert_eq!(remote.file_content(TARGET).unwrap(), b"old");
}

/// The command error names it too: the edit upload shows no transfer row.
#[tokio::test]
async fn test_2275_the_command_error_names_a_temporary_file_that_stays() {
    for stop in [false, true] {
        let s = setup().await;
        let transfer_id = uuid::Uuid::new_v4();
        let ops = s.registry.ops().clone();
        let session_id = s.session_id;
        let mut remote = remote_with_target().with_remove_failure_containing(".smartssh-tmp-");
        remote = if stop {
            remote.with_on_write(move |_, _| {
                ops.cancel(session_id, transfer_id);
            })
        } else {
            remote.with_write_failure_containing(".smartssh-tmp-")
        };
        connect(&s, &remote).await;
        let channel = normal(&s);
        let local = source(&s, &large());
        let guard = channel.register_op(transfer_id, OpKind::Upload, TARGET);
        let run = FileRun {
            emitter: &s.emitter,
            session: &s.session,
            channel: &channel,
            session_id,
            op: guard.handle(),
            folder: false,
        };

        let err = transfer::upload_file(
            &run,
            transfer_id,
            &local,
            TARGET,
            0,
            Some(&ConfirmedOverwrite::default()),
        )
        .await
        .expect_err("stopped or failed");

        let temp = temp_files(&remote);
        assert_eq!(temp.len(), 1);
        assert_eq!(
            err.leftover_path.map(|p| p.0),
            Some(temp[0].clone()),
            "stop: {stop}"
        );
    }
}

/// With elevated rights a folder that cannot be shown to lie where it seems to
/// refuses the overwrite, also the folder a linked path leads to.
#[tokio::test]
async fn test_2275_elevated_a_target_in_an_unpinned_folder_is_refused() {
    let s = setup().await;
    let remote = MockSftpSession::new()
        .with_dir("/r")
        .with_file("/r/a.txt", "old")
        .with_file(TARGET, "old")
        .with_posix_rename()
        .with_real_path("/t", "/r")
        .with_real_path("/r", "/elsewhere");
    let channel = elevated(&s, &remote);

    let err = preview(&s, &channel, TARGET)
        .await
        .expect_err("preview refused");
    assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{err:?}");
    let confirmed = ConfirmedOverwrite {
        link_target: Some("/r/a.txt".to_string()),
        ..Default::default()
    };
    let err = upload(&s, &channel, b"new", TARGET, &confirmed)
        .await
        .expect_err("upload refused");
    assert_eq!(err.code, Some("SSH_SFTP_TREE_CHANGED"), "{err:?}");
    assert_nothing_sent(&remote);
    assert_eq!(remote.file_content("/r/a.txt").unwrap(), b"old");
}

/// Writing in place empties the file only if the opened handle is the checked
/// file.
#[tokio::test]
async fn test_2275_in_place_an_opened_file_with_another_owner_is_not_emptied() {
    let s = setup().await;
    // The name shows another owner than the file the open then leads to.
    let remote = remote_with_target()
        .with_unwritable_dir("/t")
        .with_lstat_rule(|p| {
            (p == TARGET).then(|| {
                let mut entry = lstat_entry(p, false, false);
                entry.uid = Some(4711);
                Ok(entry)
            })
        });
    connect(&s, &remote).await;
    let channel = normal(&s);
    let shown = preview(&s, &channel, TARGET).await.unwrap().unwrap();
    assert!(shown.in_place);

    let err = upload(&s, &channel, b"new", TARGET, &shown)
        .await
        .expect_err("refused");

    assert_eq!(err.code, Some(REPLACE_TARGET_CHANGED), "{err:?}");
    assert_eq!(remote.file_content(TARGET).unwrap(), b"old");
    let calls = remote.calls();
    assert!(
        calls.iter().any(|c| c == "open_file_writer /t/a.txt"),
        "{calls:?}"
    );
    assert!(
        calls.iter().all(|c| !c.starts_with("ftruncate")),
        "{calls:?}"
    );
}

/// A folder upload names the temporary file of a failed entry.
#[tokio::test]
async fn test_2275_a_folder_upload_summary_names_the_temporary_file() {
    let s = setup().await;
    let src = tempfile::tempdir().unwrap();
    let folder = src.path().join("proj");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), b"new").unwrap();
    s.grants.grant(s.session_id, vec![folder.clone()]);
    let root = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        folder.to_str().unwrap(),
    )
    .unwrap();
    let snapshot = s.grants.snapshot(s.session_id, None);
    let remote = MockSftpSession::new()
        .with_dir("/t/proj")
        .with_file("/t/proj/a.txt", "old")
        .with_rename_failure_containing(".smartssh-tmp-");
    connect(&s, &remote).await;
    let confirmed = HashMap::from([("/t/proj/a.txt".to_string(), Default::default())]);

    let summary = folder_upload::upload_folder_impl(
        &s.emitter,
        &s.session,
        &normal(&s),
        s.session_id,
        &snapshot,
        &root,
        "/t",
        &confirmed,
    )
    .await
    .unwrap();

    let temp = temp_files(&remote);
    assert_eq!(temp.len(), 1);
    assert_eq!(summary.failed.len(), 1, "{summary:?}");
    assert_eq!(summary.failed[0].leftover_path.as_ref(), Some(&temp[0]));
}

/// AC 2: owner, group and permissions stay, also where the uploading user is
/// another one; while the content arrives, only that user can read it.
#[tokio::test]
async fn test_2275_permissions_owner_and_group_are_kept() {
    // (login, owner of the old file): same user with another group; root
    // replacing another user's file.
    for (login, owner) in [((1000, 1000), (1000, 50)), ((0, 0), (33, 34))] {
        let s = setup().await;
        let base = remote_with_target()
            .with_login(login.0, login.1)
            .with_owner(TARGET, owner.0, owner.1);
        let during = Arc::new(Mutex::new(Vec::new()));
        let (seen, probe) = (during.clone(), base.clone());
        let remote = base.with_on_write(move |temp, _| {
            seen.lock()
                .unwrap()
                .push((probe.file_owner(temp), probe.file_permissions(temp)));
        });
        {
            let mut handle = remote.clone();
            ssh_manager_core::ssh::SftpSession::set_permissions(&mut handle, TARGET, 0o2750)
                .await
                .unwrap();
        }
        connect(&s, &remote).await;

        upload(
            &s,
            &normal(&s),
            &large(),
            TARGET,
            &ConfirmedOverwrite::default(),
        )
        .await
        .unwrap();

        assert_eq!(remote.file_content(TARGET).unwrap(), large());
        // New content does not inherit set-gid.
        assert_eq!(remote.file_permissions(TARGET), Some(0o750));
        assert_eq!(remote.file_owner(TARGET), (Some(owner.0), Some(owner.1)));
        let private = ((Some(login.0), Some(login.1)), Some(0o600));
        let during = during.lock().unwrap();
        assert_eq!(during.len(), 3);
        assert!(during.iter().all(|seen| *seen == private), "{during:?}");
    }
}

/// AC 3: without `posix-rename@openssh.com` the old file is removed, then the
/// new one renamed.
#[tokio::test]
async fn test_2275_without_the_atomic_exchange_the_overwrite_works() {
    let s = setup().await;
    let remote = MockSftpSession::new()
        .with_dir("/t")
        .with_file(TARGET, "old");
    connect(&s, &remote).await;
    upload(
        &s,
        &normal(&s),
        b"new",
        TARGET,
        &ConfirmedOverwrite::default(),
    )
    .await
    .unwrap();
    assert_eq!(remote.file_content(TARGET).unwrap(), b"new");
    assert_eq!(temp_files(&remote), Vec::<String>::new());
    let calls = remote.calls();
    let removed = calls.iter().position(|c| c == "remove /t/a.txt").unwrap();
    assert!(calls[removed + 1].starts_with("rename /t/.smartssh-tmp-"));
}

/// AC 3: a failed rename keeps the new content and names the temporary file.
#[tokio::test]
async fn test_2275_a_failed_rename_names_the_temporary_file() {
    let s = setup().await;
    let remote = MockSftpSession::new()
        .with_dir("/t")
        .with_file(TARGET, "old")
        .with_rename_failure_containing(".smartssh-tmp-");
    connect(&s, &remote).await;
    let err = upload(
        &s,
        &normal(&s),
        b"new",
        TARGET,
        &ConfirmedOverwrite::default(),
    )
    .await
    .expect_err("rename fails");
    let temp = temp_files(&remote);
    assert_eq!(temp.len(), 1);
    assert_eq!(err.code, Some(REPLACE_RENAME_FAILED));
    assert!(
        err.message.ends_with(&format!(": '{}'", temp[0])),
        "{err:?}"
    );
    assert_eq!(remote.file_content(&temp[0]).unwrap(), b"new");
    assert_eq!(end(&s)["errorCode"], REPLACE_RENAME_FAILED);
    assert_eq!(end(&s)["incompleteRemotePath"], temp[0], "{}", end(&s));
    assert_eq!(
        serde_json::to_value(&err).unwrap()["leftover_path"],
        temp[0]
    );
}

/// The two servers on which the file cannot be replaced as a whole.
fn not_replaceable() -> [MockSftpSession; 2] {
    [
        remote_with_target().with_unwritable_dir("/t"),
        remote_with_target()
            .with_login(1000, 1000)
            .with_owner(TARGET, 33, 33)
            .with_chown_refused(),
    ]
}

/// AC 4: the preview says so and the content is written into the file.
#[tokio::test]
async fn test_2275_an_unreplaceable_file_is_written_in_place_after_the_notice() {
    for remote in not_replaceable() {
        let s = setup().await;
        connect(&s, &remote).await;
        let channel = normal(&s);
        let shown = preview(&s, &channel, TARGET).await.unwrap().unwrap();
        assert!(shown.in_place);
        assert_untouched(&remote);

        upload(&s, &channel, b"new", TARGET, &shown).await.unwrap();

        assert_eq!(remote.file_content(TARGET).unwrap(), b"new");
        assert_eq!(temp_files(&remote), Vec::<String>::new());
        assert!(remote
            .calls()
            .iter()
            .any(|c| c == "open_file_writer /t/a.txt"));
    }
}

/// Without the notice in the confirmation nothing is written.
#[tokio::test]
async fn test_2275_writing_in_place_needs_the_notice() {
    for remote in not_replaceable() {
        let s = setup().await;
        connect(&s, &remote).await;
        let err = upload(
            &s,
            &normal(&s),
            b"new",
            TARGET,
            &ConfirmedOverwrite::default(),
        )
        .await
        .expect_err("not confirmed");
        assert_eq!(err.code, Some(REPLACE_IN_PLACE_UNCONFIRMED));
        assert_untouched(&remote);
    }
}

/// AC 5: elevated there is no writing into the file, even if the request says
/// so.
#[tokio::test]
async fn test_2275_elevated_an_unreplaceable_file_ends_with_an_error() {
    for remote in not_replaceable() {
        let s = setup().await;
        let channel = elevated(&s, &remote);
        let shown = preview(&s, &channel, TARGET).await.unwrap().unwrap();
        assert!(!shown.in_place);
        let in_place = ConfirmedOverwrite {
            link_target: None,
            in_place: true,
            ..Default::default()
        };
        let err = upload(&s, &channel, b"new", TARGET, &in_place)
            .await
            .expect_err("refused");
        assert_eq!(err.code, Some(REPLACE_ELEVATED_NOT_POSSIBLE));
        assert_untouched(&remote);
    }
}

/// `/t/link` leading to whatever `real_path` says.
fn linked(remote: MockSftpSession) -> MockSftpSession {
    remote.with_lstat_rule(|p| (p == "/t/link").then(|| Ok(lstat_entry(p, false, true))))
}

/// AC 6.
#[tokio::test]
async fn test_2275_a_link_keeps_being_a_link_and_its_target_is_replaced() {
    let s = setup().await;
    let remote = linked(remote_with_target().with_real_path("/t/link", TARGET));
    connect(&s, &remote).await;
    let channel = normal(&s);
    let shown = preview(&s, &channel, "/t/link").await.unwrap().unwrap();
    assert_eq!(shown.link_target.as_deref(), Some(TARGET));

    upload(&s, &channel, b"new", "/t/link", &shown)
        .await
        .unwrap();

    assert_eq!(remote.file_content(TARGET).unwrap(), b"new");
    // The link itself was never renamed over, removed or written.
    let calls = remote.calls();
    assert!(
        calls.iter().all(|c| !c.ends_with("-> /t/link")
            && c != "remove /t/link"
            && c != "open_file_writer /t/link"),
        "{calls:?}"
    );
}

/// AC 7: changed, without a target, not resolvable.
#[tokio::test]
async fn test_2275_a_changed_or_unresolvable_link_writes_nothing() {
    let confirmed = ConfirmedOverwrite {
        link_target: Some(TARGET.to_string()),
        in_place: false,
        ..Default::default()
    };
    let cases = [
        (
            linked(
                remote_with_target()
                    .with_file("/t/b.txt", "b")
                    .with_real_path("/t/link", "/t/b.txt"),
            ),
            REPLACE_LINK_CHANGED,
        ),
        (
            linked(remote_with_target().with_real_path("/t/link", "/t/nowhere")),
            REPLACE_LINK_UNRESOLVED,
        ),
        (linked(remote_with_target()), REPLACE_LINK_UNRESOLVED),
        (
            linked(
                remote_with_target()
                    .with_file("/d/x", "x")
                    .with_real_path("/t/link", "/d"),
            ),
            REPLACE_NOT_A_FILE,
        ),
    ];
    for (remote, code) in cases {
        let s = setup().await;
        connect(&s, &remote).await;
        let err = upload(&s, &normal(&s), b"new", "/t/link", &confirmed)
            .await
            .expect_err(code);
        assert_eq!(err.code, Some(code));
        assert_nothing_sent(&remote);
        assert_eq!(end(&s)["errorCode"], code);
    }
}

/// AC 7: the link changes while the content is on its way.
#[tokio::test]
async fn test_2275_a_link_that_changes_during_the_upload_replaces_nothing() {
    let s = setup().await;
    let base = remote_with_target()
        .with_file("/t/b.txt", "b")
        .with_real_path("/t/link", TARGET);
    let relink = base.clone();
    let remote = linked(base).with_on_write(move |_, _| {
        let _ = relink.clone().with_real_path("/t/link", "/t/b.txt");
    });
    connect(&s, &remote).await;
    let confirmed = ConfirmedOverwrite {
        link_target: Some(TARGET.to_string()),
        in_place: false,
        ..Default::default()
    };
    let err = upload(&s, &normal(&s), b"new", "/t/link", &confirmed)
        .await
        .expect_err("changed");
    assert_eq!(err.code, Some(REPLACE_LINK_CHANGED));
    assert_untouched(&remote);
    assert_eq!(remote.file_content("/t/b.txt").unwrap(), b"b");
}

/// AC 8: confirmed files of a folder upload go the same way, a link is listed
/// with its target, and one without a target is failed, not overwritten.
#[tokio::test]
async fn test_2275_a_folder_upload_follows_the_same_rules() {
    let s = setup().await;
    let src = tempfile::tempdir().unwrap();
    let folder = src.path().join("proj");
    std::fs::create_dir(&folder).unwrap();
    for name in ["a.txt", "link", "dead"] {
        std::fs::write(folder.join(name), b"new").unwrap();
    }
    s.grants.grant(s.session_id, vec![folder.clone()]);
    let root = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        folder.to_str().unwrap(),
    )
    .unwrap();
    let snapshot = s.grants.snapshot(s.session_id, None);
    let remote = MockSftpSession::new()
        .with_dir("/t/proj")
        .with_file("/t/proj/a.txt", "old")
        .with_file("/t/real", "old")
        .with_posix_rename()
        .with_real_path("/t/proj/link", "/t/real")
        .with_lstat_rule(|p| {
            (p == "/t/proj/link" || p == "/t/proj/dead").then(|| Ok(lstat_entry(p, false, true)))
        });
    connect(&s, &remote).await;
    let channel = normal(&s);

    let preview = folder_upload::preview_impl(&s.session, &channel, &snapshot, &root, "/t")
        .await
        .unwrap();
    let mut listed: Vec<_> = preview.overwrites.clone();
    listed.sort_by(|a, b| a.path.cmp(&b.path));
    // The attributes seen go along with each entry.
    assert!(listed.iter().all(|o| o.shown.seen.is_some()));
    listed.iter_mut().for_each(|o| o.shown.seen = None);
    let target = |path: &str, link: Option<&str>| OverwriteTarget {
        path: path.to_string(),
        shown: ConfirmedOverwrite {
            link_target: link.map(str::to_string),
            in_place: false,
            ..Default::default()
        },
    };
    assert_eq!(
        listed,
        vec![
            target("/t/proj/a.txt", None),
            target("/t/proj/link", Some("/t/real")),
        ]
    );

    let confirmed: HashMap<_, _> = preview
        .overwrites
        .into_iter()
        .map(|o| (o.path, o.shown))
        .collect();
    let summary = folder_upload::upload_folder_impl(
        &s.emitter,
        &s.session,
        &channel,
        s.session_id,
        &snapshot,
        &root,
        "/t",
        &confirmed,
    )
    .await
    .unwrap();

    assert_eq!(remote.file_content("/t/proj/a.txt").unwrap(), b"new");
    assert_eq!(remote.file_content("/t/real").unwrap(), b"new");
    assert_eq!(temp_files(&remote), Vec::<String>::new());
    assert_eq!(summary.failed.len(), 1, "{summary:?}");
    assert_eq!(summary.failed[0].path, "dead");
    assert_eq!(
        summary.failed[0].error_code.as_deref(),
        Some(REPLACE_LINK_UNRESOLVED)
    );
    assert!(
        remote
            .calls()
            .iter()
            .all(|c| !c.starts_with("open_file_writer")),
        "no file is emptied first"
    );
}

/// AC 8: a failure in a folder upload keeps the old file.
#[tokio::test]
async fn test_2275_a_failed_file_of_a_folder_upload_keeps_the_old_one() {
    let s = setup().await;
    let src = tempfile::tempdir().unwrap();
    let folder = src.path().join("proj");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("a.txt"), b"new").unwrap();
    s.grants.grant(s.session_id, vec![folder.clone()]);
    let root = authorize_local_path(
        &s.sessions,
        &s.grants,
        s.edit_root(),
        s.session_id,
        folder.to_str().unwrap(),
    )
    .unwrap();
    let snapshot = s.grants.snapshot(s.session_id, None);
    let remote = MockSftpSession::new()
        .with_dir("/t/proj")
        .with_file("/t/proj/a.txt", "old")
        .with_posix_rename()
        .with_write_failure_containing(".smartssh-tmp-");
    connect(&s, &remote).await;
    let confirmed = HashMap::from([("/t/proj/a.txt".to_string(), Default::default())]);

    let summary = folder_upload::upload_folder_impl(
        &s.emitter,
        &s.session,
        &normal(&s),
        s.session_id,
        &snapshot,
        &root,
        "/t",
        &confirmed,
    )
    .await
    .unwrap();

    assert_eq!(summary.failed.len(), 1);
    assert_eq!(remote.file_content("/t/proj/a.txt").unwrap(), b"old");
    assert_eq!(temp_files(&remote), Vec::<String>::new());
}

/// AC 4 and 8: over a folder that takes no new files the folder upload says
/// that a file is written in place, and does so; without that notice in the
/// confirmation the file fails and stays.
#[tokio::test]
async fn test_2275_a_folder_upload_writes_in_place_only_after_the_notice() {
    for noticed in [true, false] {
        let s = setup().await;
        let src = tempfile::tempdir().unwrap();
        let folder = src.path().join("proj");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), b"new").unwrap();
        s.grants.grant(s.session_id, vec![folder.clone()]);
        let root = authorize_local_path(
            &s.sessions,
            &s.grants,
            s.edit_root(),
            s.session_id,
            folder.to_str().unwrap(),
        )
        .unwrap();
        let snapshot = s.grants.snapshot(s.session_id, None);
        let remote = MockSftpSession::new()
            .with_dir("/t/proj")
            .with_file("/t/proj/a.txt", "old")
            .with_posix_rename()
            .with_unwritable_dir("/t/proj");
        connect(&s, &remote).await;
        let channel = normal(&s);

        let preview = folder_upload::preview_impl(&s.session, &channel, &snapshot, &root, "/t")
            .await
            .unwrap();
        assert_eq!(preview.overwrites.len(), 1);
        assert!(preview.overwrites[0].shown.in_place);
        let confirmed: HashMap<_, _> = preview
            .overwrites
            .into_iter()
            .map(|mut o| {
                o.shown.in_place = noticed;
                (o.path, o.shown)
            })
            .collect();

        let summary = folder_upload::upload_folder_impl(
            &s.emitter,
            &s.session,
            &channel,
            s.session_id,
            &snapshot,
            &root,
            "/t",
            &confirmed,
        )
        .await
        .unwrap();

        let calls = remote.calls();
        let opened = calls.iter().any(|c| c == "open_file_writer /t/proj/a.txt");
        assert_eq!(opened, noticed, "{calls:?}");
        assert_eq!(temp_files(&remote), Vec::<String>::new());
        let content = remote.file_content("/t/proj/a.txt").unwrap();
        if noticed {
            assert!(summary.failed.is_empty(), "{summary:?}");
            assert_eq!(content, b"new");
            assert!(
                calls.iter().any(|c| c.starts_with("ftruncate")),
                "{calls:?}"
            );
        } else {
            assert_eq!(summary.failed.len(), 1, "{summary:?}");
            assert_eq!(
                summary.failed[0].error_code.as_deref(),
                Some(REPLACE_IN_PLACE_UNCONFIRMED)
            );
            assert_eq!(content, b"old");
        }
    }
}

/// The local pseudo-server behaves the same, on a real file system: the link
/// stays, permissions stay, the target is a new file.
#[cfg(unix)]
#[tokio::test]
async fn test_2275_the_local_server_replaces_the_link_target() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let s = setup().await;
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let real = base.join("real.txt");
    std::fs::write(&real, b"old").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o750)).unwrap();
    let link = base.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let before = std::fs::metadata(&real).unwrap();
    s.session
        .set_sftp_for_tests(Box::new(ssh_transport::LocalFileSession::new()))
        .await;
    let channel = normal(&s);
    let link_path = link.to_str().unwrap();

    let shown = preview(&s, &channel, link_path).await.unwrap().unwrap();
    assert_eq!(shown.link_target.as_deref(), real.to_str());
    assert!(!shown.in_place);
    upload(&s, &channel, b"new", link_path, &shown)
        .await
        .unwrap();

    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(std::fs::read(&real).unwrap(), b"new");
    let after = std::fs::metadata(&real).unwrap();
    assert_eq!(after.permissions().mode() & 0o7777, 0o750);
    assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
    // Another file, not the old one rewritten.
    assert_ne!(after.ino(), before.ino());
    assert_eq!(std::fs::read_dir(&base).unwrap().count(), 2);
}

/// AC 1: a stop after the last part still leaves the target as it is. With an
/// empty source the only write is also the last one, so nothing but the check
/// before the exchange sees the stop.
#[tokio::test]
async fn test_2275_a_stop_after_the_last_part_does_not_replace() {
    let s = setup().await;
    let transfer_id = uuid::Uuid::new_v4();
    let ops = s.registry.ops().clone();
    let session_id = s.session_id;
    let remote = remote_with_target().with_on_write(move |_, _| {
        ops.cancel(session_id, transfer_id);
    });
    connect(&s, &remote).await;
    let channel = normal(&s);
    let local = source(&s, b"");
    let guard = channel.register_op(transfer_id, OpKind::Upload, TARGET);
    let run = FileRun {
        emitter: &s.emitter,
        session: &s.session,
        channel: &channel,
        session_id,
        op: guard.handle(),
        folder: false,
    };

    transfer::upload_file(
        &run,
        transfer_id,
        &local,
        TARGET,
        0,
        Some(&ConfirmedOverwrite::default()),
    )
    .await
    .expect_err("cancelled");

    assert_untouched(&remote);
    assert_eq!(end(&s)["state"], "cancelled", "{}", end(&s));
}

/// Elevated: the file is replaced as a whole.
#[tokio::test]
async fn test_2275_elevated_the_file_is_replaced() {
    let s = setup().await;
    let remote = remote_with_target()
        .with_login(0, 0)
        .with_owner(TARGET, 33, 34);
    let channel = elevated(&s, &remote);

    upload(
        &s,
        &channel,
        &large(),
        TARGET,
        &ConfirmedOverwrite::default(),
    )
    .await
    .unwrap();

    assert_eq!(remote.file_content(TARGET).unwrap(), large());
    assert_eq!(remote.file_owner(TARGET), (Some(33), Some(34)));
    assert_eq!(temp_files(&remote), Vec::<String>::new());
    assert!(remote
        .calls()
        .iter()
        .any(|c| c.starts_with("posix_rename /t/.smartssh-tmp-")));
}

/// Elevated: a failed or stopped overwrite removes its temporary file.
#[tokio::test]
async fn test_2275_elevated_an_unfinished_overwrite_leaves_nothing() {
    for stop in [false, true] {
        let s = setup().await;
        let transfer_id = uuid::Uuid::new_v4();
        let ops = s.registry.ops().clone();
        let session_id = s.session_id;
        let remote = if stop {
            remote_with_target().with_on_write(move |_, _| {
                ops.cancel(session_id, transfer_id);
            })
        } else {
            remote_with_target().with_write_failure_containing(".smartssh-tmp-")
        };
        let channel = elevated(&s, &remote);
        let local = source(&s, &large());
        let guard = channel.register_op(transfer_id, OpKind::Upload, TARGET);
        let run = FileRun {
            emitter: &s.emitter,
            session: &s.session,
            channel: &channel,
            session_id,
            op: guard.handle(),
            folder: false,
        };

        transfer::upload_file(
            &run,
            transfer_id,
            &local,
            TARGET,
            0,
            Some(&ConfirmedOverwrite::default()),
        )
        .await
        .expect_err("unfinished");

        assert_untouched(&remote);
        let state = if stop { "cancelled" } else { "failed" };
        assert_eq!(end(&s)["state"], state, "{}", end(&s));
        assert!(end(&s)["incompleteRemotePath"].is_null(), "{}", end(&s));
    }
}

/// The name of the temporary file survives a revocation: after a failed rename
/// it is the only copy of the new content.
#[tokio::test]
async fn test_2275_a_revocation_keeps_the_name_of_the_temporary_file() {
    let s = setup().await;
    let channel = elevated(&s, &remote_with_target());
    let mut guard = lock_browser_sftp(&s.session, &channel).await;
    let mut sftp = guard.sftp().await.unwrap();
    assert!(s.registry.revoke_session(s.session_id));
    // An operation after the revocation marks the command as revoked.
    ssh_manager_core::ssh::SftpSession::lstat(&mut sftp, TARGET)
        .await
        .expect_err("revoked");

    let named = CommandError::with_code("the new content is in: '/t/tmp'", REPLACE_RENAME_FAILED);
    assert_eq!(
        channel.transfer_error(&named),
        (named.message.clone(), Some(REPLACE_RENAME_FAILED))
    );
    let other = CommandError::with_code("could not", REPLACE_ATTRIBUTES_FAILED);
    let (message, code) = channel.transfer_error(&other);
    assert_ne!(message, other.message);
    assert_eq!(code, None);
}

/// After the elevated mode is revoked, the open writer sends nothing more:
/// neither a question for the attributes nor a change of them.
#[tokio::test]
async fn test_2275_a_revoked_writer_changes_no_attributes() {
    use ssh_manager_core::ssh::SftpSession;

    let s = setup().await;
    let remote = remote_with_target();
    let channel = elevated(&s, &remote);
    let mut guard = lock_browser_sftp(&s.session, &channel).await;
    let mut sftp = guard.sftp().await.unwrap();
    let mut writer = sftp.create_private_file_writer("/t/tmp").await.unwrap();
    writer.attributes().await.expect("before the revocation");

    assert!(s.registry.revoke_session(s.session_id));
    let before = remote.calls();

    writer.attributes().await.expect_err("attributes");
    writer.set_owner(1, 1).await.expect_err("owner");
    writer
        .set_permissions(0o777)
        .await
        .expect_err("permissions");
    writer.truncate().await.expect_err("truncate");
    assert_eq!(remote.calls(), before);
    assert_eq!(remote.file_permissions("/t/tmp"), Some(0o600));
}
