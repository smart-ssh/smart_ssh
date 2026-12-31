use ssh_manager_core::ssh::mock::{lstat_entry, MockSftpSession};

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
        Ok(Replacement::InPlace { path }) if path == "/t/a"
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
    assert_eq!(shown, Some(ConfirmedOverwrite::default()));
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

#[test]
fn test_2275_the_temporary_file_lies_in_the_folder_of_the_target() {
    assert_eq!(sibling("/a/b", "x"), "/a/x");
    assert_eq!(sibling("/b", "x"), "/x");
    assert_eq!(sibling("./b", "x"), "./x");
    assert_eq!(sibling("b", "x"), "x");
}
