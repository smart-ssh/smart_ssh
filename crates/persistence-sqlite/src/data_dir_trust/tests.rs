#[cfg(unix)]
mod unix {
    use crate::data_dir_trust::*;
    use crate::paths::{resolve_with, DataDirSource};
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::Path;

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn test_pointer_file_verdict_owner_and_mode() {
        // Owned by the current user: 0644 and 0600 pass.
        assert!(pointer_file_verdict(1000, 0o100644, 1000).is_ok());
        assert!(pointer_file_verdict(1000, 0o100600, 1000).is_ok());
        // Owned by root passes even for another current user.
        assert!(pointer_file_verdict(0, 0o100644, 1000).is_ok());
        // Owned by another non-root user.
        assert!(pointer_file_verdict(1001, 0o100644, 1000).is_err());
        // Group- or world-writable, whoever owns it.
        assert!(pointer_file_verdict(1000, 0o100664, 1000).is_err());
        assert!(pointer_file_verdict(1000, 0o100646, 1000).is_err());
        assert!(pointer_file_verdict(0, 0o100666, 1000).is_err());
    }

    #[test]
    fn test_data_dir_verdict_owner_and_mode() {
        assert_eq!(
            data_dir_verdict(1000, 0o40700, 1000),
            Ok(DirTrust {
                group_writable: false
            })
        );
        assert_eq!(
            data_dir_verdict(1000, 0o40770, 1000),
            Ok(DirTrust {
                group_writable: true
            })
        );
        // Another user, and root, are not the current user.
        assert!(data_dir_verdict(1001, 0o40700, 1000).is_err());
        assert!(data_dir_verdict(0, 0o40700, 1000).is_err());
        // World-writable, also with the sticky bit.
        assert!(data_dir_verdict(1000, 0o40777, 1000).is_err());
        assert!(data_dir_verdict(1000, 0o41777, 1000).is_err());
    }

    #[test]
    fn test_ancestor_verdict() {
        let none: &[u32] = &[0];
        // Root-owned 0755 (/home) and own 0700 pass.
        assert!(ancestor_verdict(0, 0, 0o40755, 1000, none).is_ok());
        assert!(ancestor_verdict(1000, 100, 0o40700, 1000, none).is_ok());
        // Sticky world-writable root-owned (/tmp) passes.
        assert!(ancestor_verdict(0, 0, 0o41777, 1000, none).is_ok());
        // Writable by others without sticky bit.
        assert!(ancestor_verdict(0, 0, 0o40777, 1000, none).is_err());
        assert!(ancestor_verdict(1000, 100, 0o40775, 1000, none).is_err());
        assert!(ancestor_verdict(1000, 100, 0o40757, 1000, none).is_err());
        // Another non-root user, even with a safe mode or sticky bit.
        assert!(ancestor_verdict(1001, 100, 0o40755, 1000, none).is_err());
        assert!(ancestor_verdict(1001, 100, 0o41777, 1000, none).is_err());
    }

    #[test]
    fn test_ancestor_verdict_trusts_root_owned_admin_group_only() {
        let macos: &[u32] = &[0, 80];
        // /Applications on stock macOS: root:admin 0775.
        assert!(ancestor_verdict(0, 80, 0o40775, 501, macos).is_ok());
        // Same mode with an unrelated group, or on a platform without gid 80.
        assert!(ancestor_verdict(0, 20, 0o40775, 501, macos).is_err());
        assert!(ancestor_verdict(0, 80, 0o40775, 501, &[0]).is_err());
        // World-writable stays refused, and so does a user-owned admin-group dir.
        assert!(ancestor_verdict(0, 80, 0o40777, 501, macos).is_err());
        assert!(ancestor_verdict(501, 80, 0o40775, 501, macos).is_err());
    }

    #[test]
    fn test_writable_parent_without_sticky_is_refused_naming_it() {
        let tmp = tempfile::tempdir().unwrap();
        let open_parent = tmp.path().join("open");
        std::fs::create_dir(&open_parent).unwrap();
        set_mode(&open_parent, 0o777);
        let data = open_parent.join("data");
        let err = resolve_with(Some(data.to_str().unwrap()), None, None, None).unwrap_err();
        let canonical = std::fs::canonicalize(&open_parent).unwrap();
        assert!(
            err.reason.contains(canonical.to_str().unwrap())
                && err.reason.contains("modified by other users"),
            "{}",
            err.reason
        );
        // Group-writable parent too.
        set_mode(&open_parent, 0o770);
        assert!(resolve_with(Some(data.to_str().unwrap()), None, None, None).is_err());
    }

    /// Runs `body` in a child process (this test binary, same test) under
    /// the given umask: the umask is process-wide and would change the
    /// directories other tests create concurrently.
    fn with_umask(mask: libc::mode_t, test: &str, body: impl FnOnce(&dyn Fn())) {
        if std::env::var_os("DATA_DIR_UMASK_CHILD").is_some() {
            // The body applies the mask after it has made its temp directory.
            body(&|| {
                // SAFETY: umask(2) cannot fail; this process only runs this test.
                #[expect(unsafe_code, reason = "umask(2) is infallible")]
                unsafe {
                    libc::umask(mask)
                };
            });
            return;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--test-threads=1", "--nocapture"])
            .env("DATA_DIR_UMASK_CHILD", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn test_missing_parents_are_created_owner_only_under_umask_000() {
        with_umask(
            0,
            "data_dir_trust::tests::unix::test_missing_parents_are_created_owner_only_under_umask_000",
            |apply_umask| {
                let tmp = tempfile::tempdir().unwrap();
                apply_umask();
                let base = tmp.path().join("base");
                std::fs::create_dir(&base).unwrap();
                set_mode(&base, 0o755);
                let data = base.join("a").join("b").join("data");
                create_data_dir(&data).unwrap();
                for d in [base.join("a"), base.join("a").join("b"), data.clone()] {
                    assert_eq!(mode_of(&d), 0o700, "{}", d.display());
                }
                // The existing parent keeps its mode.
                assert_eq!(mode_of(&base), 0o755);
            },
        );
    }

    #[test]
    fn test_data_dir_with_created_parents_starts_under_umask_002() {
        with_umask(
            0o002,
            "data_dir_trust::tests::unix::test_data_dir_with_created_parents_starts_under_umask_002",
            |apply_umask| {
                let tmp = tempfile::tempdir().unwrap();
                apply_umask();
                let data = tmp.path().join("x").join("y").join("data");
                let resolved = resolve_with(Some(data.to_str().unwrap()), None, None, None);
                assert!(resolved.is_ok(), "{:?}", resolved.err().map(|e| e.reason));
            },
        );
    }

    #[test]
    fn test_failed_restrict_step_removes_the_new_leaf() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let err = create_owner_only_leaf(&data, |_| Err("restrict failed".to_owned())).unwrap_err();
        assert_eq!(err, "restrict failed");
        assert!(!data.exists());
    }

    #[test]
    fn test_failed_restrict_step_removes_the_leaf_at_a_relative_path() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("sub").join("..").join("data");
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        let err = create_owner_only_leaf(&data, |_| Err("restrict failed".to_owned())).unwrap_err();
        assert_eq!(err, "restrict failed");
        assert!(!tmp.path().join("data").exists());
    }

    #[test]
    fn test_failed_restrict_step_removes_the_leaf_of_a_path_ending_in_dot() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data").join(".");
        let err = create_owner_only_leaf(&data, |_| Err("restrict failed".to_owned())).unwrap_err();
        assert_eq!(err, "restrict failed");
        assert!(!tmp.path().join("data").exists());
    }

    #[test]
    fn test_failed_restrict_step_leaves_an_existing_leaf_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        set_mode(&data, 0o755);
        let created = create_owner_only_leaf(&data, |_| Err("must not run".to_owned()));
        assert_eq!(created, Ok(false));
        assert!(data.is_dir());
        assert_eq!(mode_of(&data), 0o755);
    }

    #[test]
    fn test_new_leaf_is_created_0700_under_umask_000_without_a_prior_exists_check() {
        with_umask(
            0,
            "data_dir_trust::tests::unix::test_new_leaf_is_created_0700_under_umask_000_without_a_prior_exists_check",
            |apply_umask| {
                let tmp = tempfile::tempdir().unwrap();
                apply_umask();
                let data = tmp.path().join("data");
                // A new leaf is created 0700 by mkdir itself; an existing one
                // is left alone.
                assert!(create_data_dir(&data).unwrap());
                assert_eq!(mode_of(&data), 0o700);
                assert!(!create_data_dir(&data).unwrap());
                assert_eq!(mode_of(&data), 0o700);
            },
        );
    }

    #[test]
    fn test_leaf_vanishing_after_the_scan_is_never_created_with_the_umask_mode() {
        with_umask(
            0,
            "data_dir_trust::tests::unix::test_leaf_vanishing_after_the_scan_is_never_created_with_the_umask_mode",
            |apply_umask| {
                let tmp = tempfile::tempdir().unwrap();
                apply_umask();
                let data = tmp.path().join("data");
                std::fs::create_dir(&data).unwrap();
                set_mode(&data, 0o755);
                let mut first = true;
                let created = create_missing_dirs_owner_only_with(&data, &mut || {
                    if std::mem::take(&mut first) {
                        std::fs::remove_dir(&data).unwrap();
                    }
                })
                .unwrap();
                // Rescanned: the leaf went through the exclusive 0700 mkdir.
                assert!(created.is_some());
                assert_eq!(mode_of(&data), 0o700);
            },
        );
    }

    #[test]
    fn test_leaf_appearing_after_the_scan_is_refused_and_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let err = create_missing_dirs_owner_only_with(&data, &mut || {
            std::fs::create_dir(&data).unwrap();
            set_mode(&data, 0o755);
        })
        .unwrap_err();
        assert!(err.contains("cannot create it"), "{err}");
        assert!(data.is_dir());
        assert_eq!(mode_of(&data), 0o755);
    }

    #[test]
    fn test_leaf_that_is_a_dangling_link_is_refused_without_rescan_or_creation() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        let data = tmp.path().join("data");
        std::os::unix::fs::symlink(&target, &data).unwrap();
        let mut scans = 0;
        let err = create_missing_dirs_owner_only_with(&data, &mut || scans += 1).unwrap_err();
        assert!(
            err.contains("link to a folder that does not exist"),
            "{err}"
        );
        assert_eq!(scans, 1);
        assert!(!target.exists());
    }

    #[test]
    fn test_dangling_link_leaf_with_unnormalised_forms_is_refused_as_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::os::unix::fs::symlink(tmp.path().join("target"), &data).unwrap();
        for raw in [
            tmp.path().join("data").join("."),
            tmp.path().join(".").join("data"),
            tmp.path().join("x").join("..").join("data"),
        ] {
            let mut scans = 0;
            let err = create_missing_dirs_owner_only_with(&raw, &mut || scans += 1).unwrap_err();
            assert!(!err.contains("keeps changing"), "{raw:?}: {err}");
            assert!(scans <= 1, "{raw:?}: {scans} scans");
        }
    }

    #[test]
    fn test_leaf_appearing_after_not_found_is_rescanned_not_reported_as_a_link() {
        // The window: `metadata` said "not found", then a real folder is there
        // when `symlink_metadata` runs. It is not a link: rescan.
        let tmp = tempfile::tempdir().unwrap();
        let folder = std::fs::symlink_metadata(tmp.path());
        assert!(matches!(
            classify_leaf_after_not_found(folder, || unreachable!(), |_| unreachable!()),
            Ok(ScanOutcome::Vanished)
        ));
        let gone = std::fs::symlink_metadata(tmp.path().join("gone"));
        assert!(matches!(
            classify_leaf_after_not_found(gone, || unreachable!(), |_| unreachable!()),
            Ok(ScanOutcome::Vanished)
        ));
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(tmp.path().join("target"), &link).unwrap();
        let err = match classify_leaf_after_not_found(
            std::fs::symlink_metadata(&link),
            || std::fs::read_link(&link),
            |t| std::fs::metadata(t),
        ) {
            Err(e) => e,
            Ok(_) => panic!("a dangling link must be refused"),
        };
        assert!(
            err.contains("link to a folder that does not exist"),
            "{err}"
        );
        // The target appeared between the two checks: the link is no longer
        // dangling, so the reason would be false: rescan.
        std::fs::create_dir(tmp.path().join("target")).unwrap();
        assert!(matches!(
            classify_leaf_after_not_found(
                std::fs::symlink_metadata(&link),
                || std::fs::read_link(&link),
                |t| std::fs::metadata(t),
            ),
            Ok(ScanOutcome::Vanished)
        ));
    }

    #[test]
    fn test_link_vanishing_before_the_second_check_is_rescanned_not_reported_as_a_link() {
        // lstat saw a link; before its target is read the link is removed or
        // replaced by a folder. The old second link-following lookup said
        // NotFound for the vanished link and gave the false link reason.
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(tmp.path().join("target"), &link).unwrap();
        let observed = std::fs::symlink_metadata(&link);
        std::fs::remove_file(&link).unwrap();
        assert!(matches!(
            classify_leaf_after_not_found(
                observed,
                || std::fs::read_link(&link),
                |t| std::fs::metadata(t),
            ),
            Ok(ScanOutcome::Vanished)
        ));
        // Replaced by a real folder: read_link fails with InvalidInput.
        std::os::unix::fs::symlink(tmp.path().join("target"), &link).unwrap();
        let observed = std::fs::symlink_metadata(&link);
        std::fs::remove_file(&link).unwrap();
        std::fs::create_dir(&link).unwrap();
        assert!(matches!(
            classify_leaf_after_not_found(
                observed,
                || std::fs::read_link(&link),
                |t| std::fs::metadata(t),
            ),
            Ok(ScanOutcome::Vanished)
        ));
    }

    #[test]
    fn test_dotdot_after_a_missing_folder_is_refused_but_rescanned_if_it_appeared() {
        let tmp = tempfile::tempdir().unwrap();
        // Still missing: the ".." reason is true, nothing is created.
        let raw = tmp.path().join("missing").join("..").join("data");
        let err = create_missing_dirs_owner_only_with(&raw, &mut || {}).unwrap_err();
        assert!(
            err.contains("\"..\" follows a folder that does not exist"),
            "{err}"
        );
        assert!(!tmp.path().join("data").exists());
        // The folder appears after the scan: the reason would be false, so the
        // scan is repeated and the call succeeds.
        let mut first = true;
        let created = create_missing_dirs_owner_only_with(&raw, &mut || {
            if std::mem::take(&mut first) {
                std::fs::create_dir(tmp.path().join("missing")).unwrap();
            }
        })
        .unwrap();
        assert!(created.is_some());
        assert!(tmp.path().join("data").is_dir());
    }

    #[test]
    fn test_existing_leaf_keeps_its_mode_and_is_not_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        set_mode(&data, 0o755);
        assert!(!create_data_dir(&data).unwrap());
        assert!(data.is_dir());
        assert_eq!(mode_of(&data), 0o755);
    }

    #[test]
    fn test_refused_existing_chain_creates_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let open_parent = tmp.path().join("open");
        std::fs::create_dir(&open_parent).unwrap();
        set_mode(&open_parent, 0o777);
        let data = open_parent.join("a").join("data");
        let err = create_data_dir(&data).unwrap_err();
        assert!(err.contains("modified by other users"), "{err}");
        assert!(!open_parent.join("a").exists());
    }

    #[test]
    fn test_refused_higher_ancestor_of_missing_chain_creates_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let open = tmp.path().join("open");
        let mid = open.join("mid");
        std::fs::create_dir(&open).unwrap();
        std::fs::create_dir(&mid).unwrap();
        set_mode(&mid, 0o755);
        set_mode(&open, 0o777);
        let data = mid.join("missing").join("data");
        let err = create_data_dir(&data).unwrap_err();
        assert!(
            err.contains("modified by other users") && err.contains("open"),
            "{err}"
        );
        assert!(!mid.join("missing").exists());
    }

    #[test]
    fn test_symlink_into_open_folder_in_existing_prefix_creates_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let open = tmp.path().join("open");
        std::fs::create_dir(&open).unwrap();
        let target = open.join("target");
        std::fs::create_dir(&target).unwrap();
        set_mode(&target, 0o755);
        set_mode(&open, 0o777);
        let link = tmp.path().join("link");
        symlink(&target, &link).unwrap();
        let data = link.join("missing").join("data");
        let err = create_data_dir(&data).unwrap_err();
        assert!(err.contains("modified by other users"), "{err}");
        assert!(!target.join("missing").exists());
    }

    #[test]
    fn test_dotdot_after_missing_folder_is_refused_creating_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("missing").join("..").join("data");
        let err = create_data_dir(&data).unwrap_err();
        assert!(err.contains("\"..\" follows a folder"), "{err}");
        assert!(!tmp.path().join("missing").exists());
        assert!(!tmp.path().join("data").exists());
    }

    #[test]
    fn test_sticky_parent_is_accepted() {
        // The temp dir itself lives under /tmp (sticky) and is accepted too.
        let tmp = tempfile::tempdir().unwrap();
        let sticky = tmp.path().join("sticky");
        std::fs::create_dir(&sticky).unwrap();
        set_mode(&sticky, 0o1777);
        let data = sticky.join("data");
        assert!(resolve_with(Some(data.to_str().unwrap()), None, None, None).is_ok());
    }

    #[test]
    fn test_writable_parent_of_pointer_file_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let open_parent = tmp.path().join("open");
        std::fs::create_dir(&open_parent).unwrap();
        let file = open_parent.join("App.data-dir");
        std::fs::write(&file, tmp.path().join("data").to_str().unwrap()).unwrap();
        set_mode(&file, 0o644);
        set_mode(&open_parent, 0o777);
        let err = resolve_with(None, None, Some(&file), None).unwrap_err();
        assert!(err.reason.contains("parent directory"), "{}", err.reason);
    }

    #[test]
    fn test_symlinked_ancestor_is_resolved_before_checking() {
        let tmp = tempfile::tempdir().unwrap();
        let open_parent = tmp.path().join("open");
        std::fs::create_dir(&open_parent).unwrap();
        set_mode(&open_parent, 0o777);
        let link = tmp.path().join("link");
        symlink(&open_parent, &link).unwrap();
        let data = link.join("data");
        assert!(resolve_with(Some(data.to_str().unwrap()), None, None, None).is_err());
    }

    #[test]
    fn test_symlink_to_safe_folder_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let safe = tmp.path().join("safe");
        std::fs::create_dir(&safe).unwrap();
        set_mode(&safe, 0o700);
        let link = tmp.path().join("link");
        symlink(&safe, &link).unwrap();
        let data = link.join("data");
        assert!(resolve_with(Some(data.to_str().unwrap()), None, None, None).is_ok());
    }

    #[test]
    fn test_writable_directory_holding_a_symlink_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let safe = tmp.path().join("safe");
        std::fs::create_dir(&safe).unwrap();
        set_mode(&safe, 0o700);
        let open_dir = tmp.path().join("open");
        std::fs::create_dir(&open_dir).unwrap();
        set_mode(&open_dir, 0o777);
        symlink(&safe, open_dir.join("data")).unwrap();
        let err = resolve_with(
            Some(open_dir.join("data").to_str().unwrap()),
            None,
            None,
            None,
        )
        .unwrap_err();
        let canonical = std::fs::canonicalize(&open_dir).unwrap();
        assert!(
            err.reason.contains(canonical.to_str().unwrap())
                && err.reason.contains("modified by other users"),
            "{}",
            err.reason
        );
    }

    #[test]
    fn test_link_owner_verdict() {
        assert!(link_owner_verdict(501, 501).is_ok());
        assert!(link_owner_verdict(0, 501).is_ok());
        assert!(link_owner_verdict(502, 501).is_err());
    }

    #[test]
    fn test_parent_dir_component_uses_the_resolved_path() {
        // `open/x/../../safe/data` never leads through `open` once resolved;
        // the returned path is the resolved one, so `open` cannot be used to
        // swap `x` afterwards.
        let tmp = tempfile::tempdir().unwrap();
        let open_dir = tmp.path().join("open");
        std::fs::create_dir_all(open_dir.join("x")).unwrap();
        set_mode(&open_dir, 0o777);
        let safe = tmp.path().join("safe");
        std::fs::create_dir(&safe).unwrap();
        set_mode(&safe, 0o700);
        let data = open_dir.join("x/../../safe/data");
        let resolved = resolve_with(Some(data.to_str().unwrap()), None, None, None).unwrap();
        assert_eq!(
            resolved.dir,
            std::fs::canonicalize(&safe).unwrap().join("data")
        );
    }

    #[test]
    fn test_parent_dir_component_behind_a_symlink_checks_the_real_chain() {
        // `link/..` backs out of the link's *target*, not of the holder.
        let tmp = tempfile::tempdir().unwrap();
        let open_dir = tmp.path().join("open");
        std::fs::create_dir_all(open_dir.join("inner")).unwrap();
        set_mode(&open_dir, 0o777);
        let link = tmp.path().join("link");
        symlink(open_dir.join("inner"), &link).unwrap();
        let data = link.join("../data");
        let err = resolve_with(Some(data.to_str().unwrap()), None, None, None).unwrap_err();
        assert!(
            err.reason.contains("modified by other users"),
            "{}",
            err.reason
        );
    }

    #[test]
    fn test_override_through_a_symlink_returns_the_target() {
        let tmp = tempfile::tempdir().unwrap();
        let safe = tmp.path().join("safe");
        std::fs::create_dir(&safe).unwrap();
        set_mode(&safe, 0o700);
        let link = tmp.path().join("link");
        symlink(&safe, &link).unwrap();
        let resolved = resolve_with(Some(link.to_str().unwrap()), None, None, None).unwrap();
        assert_eq!(resolved.dir, std::fs::canonicalize(&safe).unwrap());
    }

    fn pointer_error(mode: u32) -> Option<String> {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("data");
        let file = tmp.path().join("App.data-dir");
        std::fs::write(&file, target.to_str().unwrap()).unwrap();
        set_mode(&file, mode);
        resolve_with(None, None, Some(&file), None).err().map(|e| {
            assert_eq!(e.source, DataDirSource::PointerFile);
            assert_eq!(e.pointer_file.as_deref(), Some(file.as_path()));
            e.reason
        })
    }

    #[test]
    fn test_pointer_file_world_writable_is_refused() {
        let reason = pointer_error(0o666).expect("must be refused");
        assert!(reason.contains("modified by other users"), "{reason}");
    }

    #[test]
    fn test_pointer_file_group_writable_is_refused() {
        assert!(pointer_error(0o664).is_some());
    }

    #[test]
    fn test_pointer_file_0644_is_accepted() {
        assert!(pointer_error(0o644).is_none());
    }

    #[test]
    fn test_pointer_file_symlink_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::write(&real, tmp.path().join("data").to_str().unwrap()).unwrap();
        set_mode(&real, 0o644);
        let link = tmp.path().join("App.data-dir");
        symlink(&real, &link).unwrap();
        let err = resolve_with(None, None, Some(&link), None).unwrap_err();
        assert!(err.reason.contains("symbolic link"), "{}", err.reason);
        assert!(!tmp.path().join("data").exists());
    }

    #[test]
    fn test_pointer_file_fifo_is_refused_without_blocking() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("App.data-dir");
        let made = std::process::Command::new("mkfifo")
            .arg(&file)
            .status()
            .unwrap();
        assert!(made.success());
        let err = resolve_with(None, None, Some(&file), None).unwrap_err();
        assert_eq!(err.source, DataDirSource::PointerFile);
        assert!(err.reason.contains("not a regular file"), "{}", err.reason);
    }

    fn dir_with_mode(mode: u32) -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data");
        std::fs::create_dir(&dir).unwrap();
        set_mode(&dir, mode);
        (tmp, dir)
    }

    #[test]
    fn test_world_writable_dir_is_refused_for_flag_and_env() {
        let (_tmp, dir) = dir_with_mode(0o777);
        let s = dir.to_str().unwrap();
        let err = resolve_with(Some(s), None, None, None).unwrap_err();
        assert_eq!(err.source, DataDirSource::Flag);
        assert!(err.reason.contains("modified by other users"));
        let err = resolve_with(None, Some(s), None, None).unwrap_err();
        assert_eq!(err.source, DataDirSource::Env);
    }

    #[test]
    fn test_world_writable_dir_is_refused_for_pointer_file() {
        let (tmp, dir) = dir_with_mode(0o777);
        let file = tmp.path().join("App.data-dir");
        std::fs::write(&file, dir.to_str().unwrap()).unwrap();
        set_mode(&file, 0o644);
        let err = resolve_with(None, None, Some(&file), None).unwrap_err();
        assert_eq!(err.source, DataDirSource::PointerFile);
    }

    #[test]
    fn test_existing_owned_dir_0700_and_0770_is_accepted() {
        let (_tmp, dir) = dir_with_mode(0o700);
        let r = resolve_with(Some(dir.to_str().unwrap()), None, None, None).unwrap();
        assert!(!r.group_writable);
        set_mode(&dir, 0o770);
        let r = resolve_with(Some(dir.to_str().unwrap()), None, None, None).unwrap();
        assert!(r.group_writable);
    }

    #[test]
    fn test_created_dir_is_owner_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("fresh");
        resolve_with(Some(dir.to_str().unwrap()), None, None, None).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
    }

    #[test]
    fn test_no_override_runs_no_check() {
        let r = resolve_with(None, None, None, None).unwrap();
        assert_eq!(r.source, DataDirSource::Default);
        assert!(!r.group_writable);
    }

    /// `system.posix_acl_access` value: version 2, then (tag, perm, id) entries.
    #[cfg(target_os = "linux")]
    fn acl_value(entries: &[(u16, u16, u32)]) -> Vec<u8> {
        let mut v = 2u32.to_le_bytes().to_vec();
        // The kernel requires the entries sorted by tag.
        let mut sorted = entries.to_vec();
        sorted.sort_by_key(|e| e.0);
        for (tag, perm, id) in &sorted {
            v.extend_from_slice(&tag.to_le_bytes());
            v.extend_from_slice(&perm.to_le_bytes());
            v.extend_from_slice(&id.to_le_bytes());
        }
        v
    }

    #[cfg(target_os = "linux")]
    const BASE_ACL: [(u16, u16, u32); 3] = [
        (0x01, 7, u32::MAX),
        (0x04, 5, u32::MAX),
        (0x20, 0, u32::MAX),
    ];

    #[cfg(target_os = "linux")]
    #[test]
    fn test_acl_verdict_refuses_named_writer_only() {
        use crate::data_dir_trust::acl::acl_verdict;
        let with = |extra: &[(u16, u16, u32)]| {
            let mut e = BASE_ACL.to_vec();
            e.extend_from_slice(extra);
            acl_value(&e)
        };
        // Named user / group with write and a mask that allows it.
        assert!(acl_verdict(&with(&[(0x02, 7, 1234), (0x10, 7, u32::MAX)])).is_err());
        assert!(acl_verdict(&with(&[(0x08, 2, 1234), (0x10, 7, u32::MAX)])).is_err());
        // Named entry without a mask entry counts as effective.
        assert!(acl_verdict(&with(&[(0x02, 7, 1234)])).is_err());
        // Mask cuts the write permission back: accepted.
        assert!(acl_verdict(&with(&[(0x02, 7, 1234), (0x10, 5, u32::MAX)])).is_ok());
        // Read-only named entry: accepted.
        assert!(acl_verdict(&with(&[(0x02, 5, 1234), (0x10, 7, u32::MAX)])).is_ok());
        // No named entry: accepted.
        assert!(acl_verdict(&acl_value(&BASE_ACL)).is_ok());
        let msg = acl_verdict(&with(&[(0x02, 7, 1234)])).unwrap_err();
        assert!(msg.contains("ACL"), "{msg}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_read_acl_maps_errors_fail_closed() {
        use crate::data_dir_trust::acl::{read_acl, AclRead};
        let fail = |errno: i32| {
            move |_: *mut libc::c_void, _: usize| Err(std::io::Error::from_raw_os_error(errno))
        };
        // No ACL / no xattr support: judged by owner and mode alone.
        assert_eq!(read_acl("x", fail(libc::ENODATA)), Ok(AclRead::Absent));
        assert_eq!(read_acl("x", fail(libc::ENOTSUP)), Ok(AclRead::Unsupported));
        // Any other failure refuses and names the object.
        for errno in [libc::EIO, libc::EACCES] {
            let msg = read_acl("the data directory /d", fail(errno)).unwrap_err();
            assert!(msg.contains("the data directory /d"), "{msg}");
            assert!(msg.contains("cannot read the ACL"), "{msg}");
        }
        // A buffer that is too small grows until the value fits.
        let value = vec![7u8; 1000];
        let got = read_acl("x", |buf, len| {
            if len < value.len() {
                return Err(std::io::Error::from_raw_os_error(libc::ERANGE));
            }
            // SAFETY: `buf` points to `len >= value.len()` writable bytes.
            #[allow(unsafe_code)]
            unsafe {
                std::ptr::copy_nonoverlapping(value.as_ptr(), buf.cast::<u8>(), value.len());
            }
            Ok(value.len())
        });
        assert_eq!(got, Ok(AclRead::Value(value)));
        // A permanently too-small buffer does not grow without bound.
        assert!(read_acl("x", fail(libc::ERANGE)).is_err());
    }

    /// `system.nfs4_acl` value: count, then (type, flag, mask, who) per ACE.
    #[cfg(target_os = "linux")]
    fn nfs4_value(aces: &[(u32, u32, &str)]) -> Vec<u8> {
        let mut v = (aces.len() as u32).to_be_bytes().to_vec();
        for (ty, mask, who) in aces {
            v.extend(ty.to_be_bytes());
            v.extend(0u32.to_be_bytes());
            v.extend(mask.to_be_bytes());
            v.extend((who.len() as u32).to_be_bytes());
            v.extend(who.as_bytes());
            v.resize(v.len() + (4 - who.len() % 4) % 4, 0);
        }
        v
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_nfs4_acl_verdict_refuses_other_principal_writers() {
        use crate::data_dir_trust::acl::nfs4_acl_verdict as verdict;
        // WRITE_DATA, APPEND_DATA, DELETE_CHILD, DELETE, WRITE_ACL, WRITE_OWNER.
        for mask in [0x2, 0x4, 0x40, 0x1_0000, 0x4_0000, 0x8_0000, 0x7] {
            for who in ["alice@example.org", "GROUP@", "EVERYONE@", "1234"] {
                let msg = verdict(&nfs4_value(&[(0, mask, who)])).unwrap_err();
                assert!(msg.contains("ACL"), "{msg}");
            }
        }
        // A writer after harmless entries is still found.
        let v = nfs4_value(&[(0, 0x1, "EVERYONE@"), (1, 0x2, "bob@x"), (0, 0x2, "bob@x")]);
        assert!(verdict(&v).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_nfs4_acl_verdict_accepts_harmless_acls() {
        use crate::data_dir_trust::acl::nfs4_acl_verdict as verdict;
        assert!(verdict(&nfs4_value(&[])).is_ok());
        // OWNER@ writes (judged by the mode check); read-only entries.
        assert!(verdict(&nfs4_value(&[(0, 0x1f_01ff, "OWNER@")])).is_ok());
        assert!(verdict(&nfs4_value(&[
            (0, 0x1 | 0x20, "alice@x"),
            (0, 0x1, "EVERYONE@")
        ]))
        .is_ok());
        // DENY and audit ACEs grant nothing.
        assert!(verdict(&nfs4_value(&[(1, 0x2, "EVERYONE@"), (2, 0x2, "bob@x")])).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_nfs4_acl_verdict_refuses_malformed_value() {
        use crate::data_dir_trust::acl::nfs4_acl_verdict as verdict;
        let good = nfs4_value(&[(0, 0x1, "alice@x")]);
        assert!(verdict(&good).is_ok());
        assert!(verdict(&[]).is_err());
        assert!(verdict(&good[..3]).is_err());
        for cut in 4..good.len() {
            assert!(verdict(&good[..cut]).is_err(), "cut at {cut}");
        }
        let mut trailing = good.clone();
        trailing.push(0);
        assert!(verdict(&trailing).is_err());
        // More entries announced than present, or more than allowed.
        let mut lying = good.clone();
        lying[3] = 2;
        assert!(verdict(&lying).is_err());
        assert!(verdict(&u32::MAX.to_be_bytes()).is_err());
        // Oversized name length.
        let mut huge = good.clone();
        huge[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(
            verdict(&huge),
            Err("has an ACL that cannot be read (ACL not allowed)")
        );
        // Name length just above the cap is refused although all bytes are
        // present; exactly at the cap it is accepted.
        let long = "a".repeat(1025);
        assert_eq!(
            verdict(&nfs4_value(&[(0, 0x1, &long)])),
            Err("has an ACL that cannot be read (ACL not allowed)")
        );
        assert!(verdict(&nfs4_value(&[(0, 0x1, &long[..1024])])).is_ok());
        // Same for the entry count.
        let many = vec![(0, 0x1, "a@b"); 1025];
        assert_eq!(
            verdict(&nfs4_value(&many)),
            Err("has an ACL that cannot be read (ACL not allowed)")
        );
        assert!(verdict(&nfs4_value(&many[..1024])).is_ok());
        // Not UTF-8.
        let mut bad = nfs4_value(&[(0, 0x1, "abcd")]);
        bad[20] = 0xff;
        assert_eq!(
            verdict(&bad),
            Err("has an ACL that cannot be read (ACL not allowed)")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_nfs4_acl_is_read_only_without_posix_acl_support() {
        use std::cell::RefCell;
        let calls = RefCell::new(Vec::new());
        let run = |posix: i32, nfs4: Result<Vec<u8>, i32>| {
            calls.borrow_mut().clear();
            crate::data_dir_trust::acl::check_acl_with("the data directory /d", |name, buf, len| {
                calls.borrow_mut().push(name.to_str().unwrap().to_owned());
                let result = if name == c"system.posix_acl_access" {
                    Err(posix)
                } else {
                    nfs4.clone()
                };
                match result {
                    Err(errno) => Err(std::io::Error::from_raw_os_error(errno)),
                    Ok(v) => {
                        assert!(len >= v.len());
                        // SAFETY: `buf` has `len >= v.len()` writable bytes.
                        #[allow(unsafe_code)]
                        unsafe {
                            std::ptr::copy_nonoverlapping(v.as_ptr(), buf.cast::<u8>(), v.len());
                        }
                        Ok(v.len())
                    }
                }
            })
        };
        let writer = nfs4_value(&[(0, 0x2, "alice@x")]);
        // No POSIX ACL: the NFSv4 attribute is not consulted.
        assert!(run(libc::ENODATA, Ok(writer.clone())).is_ok());
        assert_eq!(*calls.borrow(), ["system.posix_acl_access"]);
        // No POSIX ACL support: the NFSv4 ACL decides.
        let msg = run(libc::ENOTSUP, Ok(writer)).unwrap_err();
        assert!(
            msg.contains("the data directory /d") && msg.contains("ACL"),
            "{msg}"
        );
        assert_eq!(
            *calls.borrow(),
            ["system.posix_acl_access", "system.nfs4_acl"]
        );
        assert!(run(libc::ENOTSUP, Ok(nfs4_value(&[(0, 0x1, "EVERYONE@")]))).is_ok());
        // No NFSv4 ACL either: mode only.
        assert!(run(libc::ENOTSUP, Err(libc::ENODATA)).is_ok());
        assert!(run(libc::ENOTSUP, Err(libc::ENOTSUP)).is_ok());
        // Other read errors refuse, naming the object.
        for errno in [libc::EIO, libc::EACCES] {
            let msg = run(libc::ENOTSUP, Err(errno)).unwrap_err();
            assert!(
                msg.contains("the data directory /d") && msg.contains("ACL"),
                "{msg}"
            );
        }
        assert!(run(libc::ENOTSUP, Ok(vec![1, 2])).is_err());
    }

    /// Every access-ACL entry point (path and open file) falls back to the
    /// NFSv4 ACL when the filesystem lacks POSIX ACLs; the default-ACL entry
    /// point does not.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_entry_points_fall_back_to_nfs4_only_for_the_access_list() {
        use crate::data_dir_trust::acl::{
            check_file_acl_via, check_path_acl_via, check_path_default_acl_via,
        };
        use std::sync::Mutex;
        static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
        #[allow(unsafe_code)]
        fn fake(name: &std::ffi::CStr, buf: *mut libc::c_void, len: usize) -> isize {
            SEEN.lock().unwrap().push(name.to_str().unwrap().to_owned());
            if name != c"system.nfs4_acl" {
                // SAFETY: errno is thread-local and read right after.
                unsafe { *libc::__errno_location() = libc::ENOTSUP };
                return -1;
            }
            let v = nfs4_value(&[(0, 0x2, "alice@x")]);
            assert!(len >= v.len());
            // SAFETY: `buf` has `len >= v.len()` writable bytes.
            unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), buf.cast::<u8>(), v.len()) };
            v.len() as isize
        }
        fn by_path(
            _: &std::ffi::CStr,
            n: &std::ffi::CStr,
            b: *mut libc::c_void,
            l: usize,
        ) -> isize {
            fake(n, b, l)
        }
        fn by_fd(
            _: std::os::fd::RawFd,
            n: &std::ffi::CStr,
            b: *mut libc::c_void,
            l: usize,
        ) -> isize {
            fake(n, b, l)
        }
        let dir = tempfile::tempdir().unwrap();
        let file = std::fs::File::open(dir.path()).unwrap();
        SEEN.lock().unwrap().clear();
        let msg = check_path_acl_via(dir.path(), "the data directory /d", by_path).unwrap_err();
        assert!(msg.contains("ACL"), "{msg}");
        assert_eq!(
            *SEEN.lock().unwrap(),
            ["system.posix_acl_access", "system.nfs4_acl"]
        );
        SEEN.lock().unwrap().clear();
        assert!(check_file_acl_via(&file, "the pointer file", by_fd).is_err());
        assert_eq!(
            *SEEN.lock().unwrap(),
            ["system.posix_acl_access", "system.nfs4_acl"]
        );
        SEEN.lock().unwrap().clear();
        assert!(check_path_default_acl_via(dir.path(), "the data directory /d", by_path).is_ok());
        assert_eq!(*SEEN.lock().unwrap(), ["system.posix_acl_default"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_acl_verdict_refuses_malformed_value() {
        use crate::data_dir_trust::acl::acl_verdict;
        assert!(acl_verdict(&[]).is_err());
        assert!(acl_verdict(&[2, 0, 0]).is_err());
        let mut wrong_version = acl_value(&BASE_ACL);
        wrong_version[0] = 9;
        assert!(acl_verdict(&wrong_version).is_err());
        let mut truncated = acl_value(&BASE_ACL);
        truncated.pop();
        assert!(acl_verdict(&truncated).is_err());
    }

    /// Sets an ACL on `dir`; `false` (with a visible reason) when the
    /// filesystem has no ACL support.
    #[cfg(target_os = "linux")]
    fn try_set_acl(dir: &Path, value: &[u8]) -> bool {
        try_set_xattr(dir, c"system.posix_acl_access", value)
    }

    #[cfg(target_os = "linux")]
    fn try_set_xattr(dir: &Path, name: &std::ffi::CStr, value: &[u8]) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).unwrap();
        // SAFETY: NUL-terminated strings and a live buffer for the call.
        #[expect(unsafe_code, reason = "setxattr(2) for the ACL test")]
        let rc = unsafe {
            libc::setxattr(
                c.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
            )
        };
        if rc == 0 {
            return true;
        }
        eprintln!(
            "SKIP: cannot set a POSIX ACL here ({}); the ACL integration check is not run",
            std::io::Error::last_os_error()
        );
        false
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_acl_widened_data_dir_is_refused_naming_it() {
        // /dev/shm supports ACLs where the default temp dir may not.
        let tmp = tempfile::tempdir_in("/dev/shm")
            .or_else(|_| tempfile::tempdir())
            .unwrap();
        let dir = tmp.path().join("data");
        std::fs::create_dir(&dir).unwrap();
        set_mode(&dir, 0o700);
        let mut e = BASE_ACL.to_vec();
        e.extend_from_slice(&[(0x02, 7, 12345), (0x10, 7, u32::MAX)]);
        if !try_set_acl(&dir, &acl_value(&e)) {
            return;
        }
        let err = resolve_with(Some(dir.to_str().unwrap()), None, None, None).unwrap_err();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        assert!(
            err.reason.contains(canonical.to_str().unwrap()) && err.reason.contains("ACL"),
            "{}",
            err.reason
        );
    }

    /// Data directory carrying `entries` as its default ACL (`None`: skipped).
    #[cfg(target_os = "linux")]
    fn resolve_with_default_acl(entries: &[(u16, u16, u32)]) -> Option<Result<bool, String>> {
        let tmp = tempfile::tempdir_in("/dev/shm")
            .or_else(|_| tempfile::tempdir())
            .unwrap();
        let dir = tmp.path().join("data");
        std::fs::create_dir(&dir).unwrap();
        set_mode(&dir, 0o700);
        if !try_set_xattr(&dir, c"system.posix_acl_default", &acl_value(entries)) {
            return None;
        }
        let r = resolve_with(Some(dir.to_str().unwrap()), None, None, None);
        Some(r.map(|d| d.group_writable).map_err(|e| {
            let canonical = std::fs::canonicalize(&dir).unwrap();
            assert!(
                e.reason.contains(canonical.to_str().unwrap()),
                "{}",
                e.reason
            );
            e.reason
        }))
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_default_acl_with_named_writer_is_refused_naming_it() {
        let mut e = BASE_ACL.to_vec();
        e.extend_from_slice(&[(0x02, 7, 12345), (0x10, 7, u32::MAX)]);
        if let Some(r) = resolve_with_default_acl(&e) {
            let reason = r.unwrap_err();
            assert!(reason.contains("default ACL"), "{reason}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_default_acl_read_only_or_masked_is_accepted() {
        let mut ro = BASE_ACL.to_vec();
        ro.extend_from_slice(&[(0x02, 5, 12345), (0x10, 7, u32::MAX)]);
        if let Some(r) = resolve_with_default_acl(&ro) {
            assert_eq!(r, Ok(false));
        }
        let mut masked = BASE_ACL.to_vec();
        masked.extend_from_slice(&[(0x02, 7, 12345), (0x10, 5, u32::MAX)]);
        if let Some(r) = resolve_with_default_acl(&masked) {
            assert_eq!(r, Ok(false));
        }
    }

    /// Base-only default ACL (no named entries) with the given group, mask
    /// (`None`: absent) and other permissions.
    #[cfg(target_os = "linux")]
    fn base_default_acl(group: u16, mask: Option<u16>, other: u16) -> Vec<(u16, u16, u32)> {
        let mut e = vec![
            (0x01, 7, u32::MAX),
            (0x04, group, u32::MAX),
            (0x20, other, u32::MAX),
        ];
        e.extend(mask.map(|m| (0x10, m, u32::MAX)));
        e
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_default_acl_other_write_is_refused() {
        for other in [2, 3, 7] {
            for mask in [None, Some(7), Some(5)] {
                if let Some(r) = resolve_with_default_acl(&base_default_acl(0, mask, other)) {
                    let reason = r.unwrap_err();
                    assert!(
                        reason.contains("default ACL") && reason.contains("other users"),
                        "{reason}"
                    );
                }
            }
        }
        // Read-only or empty `other::` is fine.
        for other in [0, 4, 5] {
            if let Some(r) = resolve_with_default_acl(&base_default_acl(0, None, other)) {
                assert_eq!(r, Ok(false));
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_default_acl_group_write_is_reported_unless_masked() {
        for mask in [None, Some(7), Some(3)] {
            if let Some(r) = resolve_with_default_acl(&base_default_acl(7, mask, 0)) {
                assert_eq!(r, Ok(true), "mask {mask:?}");
            }
        }
        for mask in [Some(5), Some(0)] {
            if let Some(r) = resolve_with_default_acl(&base_default_acl(7, mask, 0)) {
                assert_eq!(r, Ok(false), "mask {mask:?}");
            }
        }
        if let Some(r) = resolve_with_default_acl(&base_default_acl(5, None, 0)) {
            assert_eq!(r, Ok(false));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_default_acl_verdict_rejects_malformed_values() {
        use crate::data_dir_trust::acl::default_acl_verdict;
        assert!(default_acl_verdict(&[1, 2]).is_err());
        let mut v = acl_value(&base_default_acl(0, None, 0));
        v.push(0);
        assert!(default_acl_verdict(&v).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_default_acl_read_failure_is_refused_naming_it() {
        // The kernel validates the value on set, so a malformed value cannot be
        // planted; a path that cannot be read (ENOENT) drives the same
        // fail-closed branch through the default-ACL entry point.
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("gone");
        let msg =
            crate::data_dir_trust::acl::check_path_default_acl(&missing, "the data directory /d")
                .unwrap_err();
        assert!(msg.contains("the data directory /d (default ACL)"), "{msg}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_data_dir_without_acl_is_accepted() {
        let (_tmp, dir) = dir_with_mode(0o700);
        assert!(resolve_with(Some(dir.to_str().unwrap()), None, None, None).is_ok());
    }
}

/// The Windows ACE rule is pure, so it is tested on every host.
mod dacl_rule {
    use crate::data_dir_trust::rules::broad_allow_ace_refuses;
    use crate::data_dir_trust::DaclRule;

    const FILE_WRITE_DATA: u32 = 0x0002;
    const FILE_APPEND_DATA: u32 = 0x0004;
    const FILE_DELETE_CHILD: u32 = 0x0040;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const DELETE: u32 = 0x0001_0000;
    const WRITE_DAC: u32 = 0x0004_0000;
    const WRITE_OWNER: u32 = 0x0008_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const READ_AND_EXECUTE: u32 = 0x0012_00A9;
    const INHERIT_ONLY: u8 = 0x08;
    const OBJECT_AND_CONTAINER_INHERIT: u8 = 0x03;

    #[test]
    fn test_leaf_rule_counts_every_write_right() {
        for right in [
            FILE_WRITE_DATA,
            FILE_APPEND_DATA,
            FILE_WRITE_ATTRIBUTES,
            FILE_DELETE_CHILD,
            DELETE,
            WRITE_DAC,
            WRITE_OWNER,
            GENERIC_WRITE,
            GENERIC_ALL,
        ] {
            assert!(
                broad_allow_ace_refuses(DaclRule::Leaf, 0, right),
                "{right:#x}"
            );
        }
        assert!(!broad_allow_ace_refuses(
            DaclRule::Leaf,
            0,
            READ_AND_EXECUTE
        ));
        // Unchanged: the leaf rule does not look at the inherit-only flag.
        assert!(broad_allow_ace_refuses(
            DaclRule::Leaf,
            INHERIT_ONLY,
            FILE_WRITE_DATA
        ));
    }

    #[test]
    fn test_ancestor_rule_refuses_rights_that_replace_or_take_over() {
        for right in [
            FILE_DELETE_CHILD,
            DELETE,
            WRITE_DAC,
            WRITE_OWNER,
            GENERIC_WRITE,
            GENERIC_ALL,
            // "Modify" and "full control" as stored on disk.
            0x0013_01BF,
            0x001F_01FF,
        ] {
            assert!(
                broad_allow_ace_refuses(DaclRule::Ancestor, 0, right),
                "{right:#x}"
            );
            assert!(broad_allow_ace_refuses(
                DaclRule::Ancestor,
                OBJECT_AND_CONTAINER_INHERIT,
                right
            ));
        }
    }

    #[test]
    fn test_ancestor_rule_allows_creating_entries_and_reading() {
        // `C:\`: Users may create files and folders but not change existing ones.
        assert!(!broad_allow_ace_refuses(
            DaclRule::Ancestor,
            0,
            FILE_WRITE_DATA
        ));
        assert!(!broad_allow_ace_refuses(
            DaclRule::Ancestor,
            0,
            FILE_APPEND_DATA
        ));
        assert!(!broad_allow_ace_refuses(
            DaclRule::Ancestor,
            0,
            FILE_WRITE_DATA | FILE_APPEND_DATA | READ_AND_EXECUTE
        ));
        assert!(!broad_allow_ace_refuses(
            DaclRule::Ancestor,
            0,
            READ_AND_EXECUTE
        ));
    }

    #[test]
    fn test_ancestor_rule_ignores_inherit_only_entries() {
        // `C:\` carries `Authenticated Users (OI)(CI)(IO) Modify`: it applies to
        // children only, whose own DACL is checked in turn.
        assert!(!broad_allow_ace_refuses(
            DaclRule::Ancestor,
            INHERIT_ONLY | OBJECT_AND_CONTAINER_INHERIT,
            0x0013_01BF
        ));
    }
}

/// The chain-check decisions that need no Windows API (issue #2127).
mod chain_rules {
    use crate::data_dir_trust::rules::{
        allow_ace_refuses, classify_ace, device_namespace_prefix, drive_relative_target,
        drive_target_is_local_volume, prefix_dos_device_name, reserved_component, AceKind,
        PrincipalClass,
    };
    use crate::data_dir_trust::DaclRule;

    const DELETE: u32 = 0x0001_0000;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
    const GENERIC_ALL: u32 = 0x1000_0000;
    const READ_AND_EXECUTE: u32 = 0x0012_00A9;
    const CREATE_ONLY: u32 = 0x0006; // WRITE_DATA | APPEND_DATA (create files/folders)
    const INHERIT_ONLY: u8 = 0x08;

    #[test]
    fn test_classify_ace() {
        assert_eq!(classify_ace(0, 0), AceKind::Allow { sid_offset: 8 });
        assert_eq!(classify_ace(9, 0), AceKind::Allow { sid_offset: 8 });
        assert_eq!(classify_ace(5, 0), AceKind::Allow { sid_offset: 12 });
        assert_eq!(classify_ace(5, 1), AceKind::Allow { sid_offset: 28 });
        assert_eq!(classify_ace(11, 2), AceKind::Allow { sid_offset: 28 });
        assert_eq!(classify_ace(11, 3), AceKind::Allow { sid_offset: 44 });
        for known in [1, 2, 3, 6, 7, 8, 10, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21] {
            assert_eq!(classify_ace(known, 0), AceKind::NonGranting, "{known}");
        }
    }

    #[test]
    fn test_unknown_ace_type_is_unknown() {
        // The reserved compound allow type and every type above the known ones.
        for unknown in [4u8, 22, 23, 64, 128, 255] {
            assert_eq!(classify_ace(unknown, 0), AceKind::Unknown, "{unknown}");
        }
    }

    #[test]
    fn test_named_principal_on_chain_folder() {
        let a = DaclRule::Ancestor;
        // Same rights as the listed groups refuse for a named principal.
        assert!(allow_ace_refuses(a, PrincipalClass::Named, 0, DELETE));
        assert!(allow_ace_refuses(a, PrincipalClass::Named, 0, GENERIC_ALL));
        // The trusted principals never do.
        assert!(!allow_ace_refuses(
            a,
            PrincipalClass::Trusted,
            0,
            GENERIC_ALL
        ));
        // Stock entries stay accepted: read, create-only, inherit-only.
        assert!(!allow_ace_refuses(
            a,
            PrincipalClass::Named,
            0,
            READ_AND_EXECUTE
        ));
        assert!(!allow_ace_refuses(a, PrincipalClass::Named, 0, CREATE_ONLY));
        assert!(!allow_ace_refuses(
            a,
            PrincipalClass::Named,
            INHERIT_ONLY,
            GENERIC_ALL
        ));
        // The leaf rule is unchanged for named principals.
        assert!(!allow_ace_refuses(
            DaclRule::Leaf,
            PrincipalClass::Named,
            0,
            GENERIC_ALL
        ));
        assert!(allow_ace_refuses(
            DaclRule::Leaf,
            PrincipalClass::Broad,
            0,
            GENERIC_ALL
        ));
    }

    #[test]
    fn test_leaf_refuses_write_attributes_for_broad_principal() {
        assert!(allow_ace_refuses(
            DaclRule::Leaf,
            PrincipalClass::Broad,
            0,
            FILE_WRITE_ATTRIBUTES
        ));
        // On a chain folder it is not a replace right.
        assert!(!allow_ace_refuses(
            DaclRule::Ancestor,
            PrincipalClass::Broad,
            0,
            FILE_WRITE_ATTRIBUTES
        ));
    }

    #[test]
    fn test_reserved_component() {
        for bad in [
            "CON",
            "con",
            "NUL",
            "nul.txt",
            "Aux",
            "PRN",
            "COM1",
            "com9",
            "LPT1",
            "lpt9.x",
            "NUL ",
            "CONIN$",
            "CONOUT$",
            "COM\u{b9}",
            "LPT\u{b2}",
            "a::$INDEX_ALLOCATION",
            "x:$I30:$INDEX_ALLOCATION",
            "dir:stream",
        ] {
            assert!(reserved_component(bad), "{bad}");
        }
        for ok in [
            "data", "COM0", "COM10", "CONSOLE", "nulled", "LPT", "a.nul", "com",
        ] {
            assert!(!reserved_component(ok), "{ok}");
        }
    }

    #[test]
    fn test_device_namespace_and_drive_relative_target() {
        assert!(device_namespace_prefix("\\\\.\\C:"));
        assert!(!device_namespace_prefix("\\\\?\\C:"));
        for bad in ["C:foo", "c:", "D:..\\x", "C:foo\\bar"] {
            assert!(drive_relative_target(bad), "{bad}");
        }
        for ok in ["C:\\foo", "C:/foo", "foo", "\\\\srv\\share", "1:x"] {
            assert!(!drive_relative_target(ok), "{ok}");
        }
    }

    #[test]
    fn test_drive_alias_is_not_a_local_volume() {
        let name = |p: &str| prefix_dos_device_name(p);
        assert_eq!(name("c:").as_deref(), Some("c:"));
        assert_eq!(name("\\\\?\\D:").as_deref(), Some("D:"));
        // Every non-UNC verbatim prefix goes through a DOS device lookup.
        assert_eq!(name("\\\\?\\Volume{1-2}").as_deref(), Some("Volume{1-2}"));
        assert_eq!(name("\\\\?\\ALIAS").as_deref(), Some("ALIAS"));
        assert_eq!(name("//?/ALIAS").as_deref(), Some("ALIAS"));
        assert_eq!(name("\\\\srv\\share"), None);
        assert_eq!(name("\\\\?\\UNC\\srv\\share"), None);
        assert_eq!(name("\\\\?\\unc"), None);
        assert!(drive_target_is_local_volume("\\Device\\HarddiskVolume3"));
        // subst, mapped network drive, anything unknown or empty.
        for alias in [
            "\\??\\C:\\folder",
            "\\Device\\LanmanRedirector\\;Z:000\\srv\\share",
            "\\Device\\Mup\\srv",
            // A folder below a volume device is not the volume itself.
            "\\Device\\HarddiskVolume3\\folder",
            "\\Device\\HarddiskVolume3\\",
            "\\Device\\HarddiskVolume",
            "\\Device\\HarddiskVolume3x",
            "\\Device\\HarddiskVolumeShadowCopy1",
            "",
            "\u{e4}\u{e4}",
        ] {
            assert!(!drive_target_is_local_volume(alias), "{alias}");
        }
    }
}

#[cfg(windows)]
mod windows {
    use crate::data_dir_trust::windows_dacl::{
        check_trusted_ancestor, check_trusted_dir, owner_verdict, sid_fits_in_ace, BROAD_SID_KINDS,
    };
    use crate::data_dir_trust::{check_data_dir, read_pointer_file};
    use crate::paths::resolve_with;

    #[test]
    fn test_owner_verdict() {
        assert!(owner_verdict(true, false).is_ok());
        // Administrators/SYSTEM/TrustedInstaller (elevated processes).
        assert!(owner_verdict(false, true).is_ok());
        // Another user owns it.
        assert!(owner_verdict(false, false).is_err());
    }

    #[test]
    fn test_reserved_device_name_in_path_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["nul", "COM1.txt", "x::$INDEX_ALLOCATION"] {
            let err = check_data_dir(&tmp.path().join(name)).unwrap_err();
            assert!(err.contains("reserved device name"), "{name}: {err}");
        }
        // The same names through the device namespace are refused as devices.
        let err = check_data_dir(std::path::Path::new("\\\\.\\nul")).unwrap_err();
        assert!(err.contains("names a device"), "{err}");
    }

    #[test]
    fn test_substituted_drive_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let letter = "Q:";
        let ok = std::process::Command::new("subst")
            .arg(letter)
            .arg(tmp.path())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            // Only a CI run must not pass without checking anything.
            assert!(
                std::env::var_os("GITHUB_ACTIONS").is_none(),
                "subst Q: failed on CI"
            );
            return;
        }
        let result = check_data_dir(std::path::Path::new("Q:\\"));
        let _ = std::process::Command::new("subst")
            .args([letter, "/d"])
            .status();
        let err = result.unwrap_err();
        assert!(err.contains("not a local volume"), "{err}");
    }

    #[test]
    fn test_sid_fits_in_ace() {
        // An ACE with an 8-byte fixed part followed by `sid`.
        let ace = |sid: &[u8]| [&[0u8; 8][..], sid].concat();
        // S-1-5-18 (SYSTEM): revision 1, one sub-authority, 12 bytes.
        let system = [1u8, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
        assert!(sid_fits_in_ace(&ace(&system), 8));
        // The ACE ends one byte before the SID does.
        assert!(!sid_fits_in_ace(&ace(&system[..11]), 8));
        // A claimed sub-authority count that reaches past AceSize.
        let long = [1u8, 15, 0, 0, 0, 0, 0, 5];
        assert!(!sid_fits_in_ace(&ace(&long), 8));
        assert!(sid_fits_in_ace(&ace(&[&long[..], &[0u8; 60]].concat()), 8));
        // More sub-authorities than a SID can have, and a truncated header.
        assert!(!sid_fits_in_ace(&ace(&[1u8, 16]), 8));
        assert!(!sid_fits_in_ace(&ace(&[1u8]), 8));
        assert!(!sid_fits_in_ace(&ace(&[]), 8));
        assert!(!sid_fits_in_ace(&[], usize::MAX));
    }

    /// Makes `path` owned by a SID that is neither the current user nor a
    /// system principal. Needs `SeRestorePrivilege` (held by an elevated
    /// token); returns `false` when it cannot be enabled.
    #[allow(unsafe_code, reason = "Win32 security API calls")]
    fn set_foreign_owner(path: &std::path::Path) -> bool {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, LUID};
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSidToSidW, SetNamedSecurityInfoW, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::{
            AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES,
            OWNER_SECURITY_INFORMATION, SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME,
            TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES,
        };
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        // SAFETY: plain Win32 calls with valid out-pointers and NUL-terminated
        // wide strings that outlive them; `token` and `sid` are released below.
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token) == 0 {
                return false;
            }
            let mut luid = LUID {
                LowPart: 0,
                HighPart: 0,
            };
            let mut enabled =
                LookupPrivilegeValueW(std::ptr::null(), SE_RESTORE_NAME, &mut luid) != 0;
            if enabled {
                let privileges = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: luid,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                enabled = AdjustTokenPrivileges(
                    token,
                    0,
                    &privileges,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) != 0
                    // `AdjustTokenPrivileges` succeeds with ERROR_NOT_ALL_ASSIGNED
                    // when the token does not hold the privilege.
                    && windows_sys::Win32::Foundation::GetLastError() == 0;
            }
            CloseHandle(token);
            if !enabled {
                return false;
            }
            // A made-up domain SID: not the current user, not Administrators.
            let sid_text: Vec<u16> = "S-1-5-21-111111111-222222222-333333333-1234"
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let mut sid = std::ptr::null_mut();
            assert_ne!(ConvertStringSidToSidW(sid_text.as_ptr(), &mut sid), 0);
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let status = SetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                sid,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            );
            LocalFree(sid);
            assert_eq!(status, 0, "SetNamedSecurityInfoW failed");
            true
        }
    }

    #[test]
    fn test_foreign_owner_is_refused_for_pointer_file_and_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("pointer");
        std::fs::write(&file, "C:\\data").unwrap();
        let dir = tmp.path().join("data");
        std::fs::create_dir(&dir).unwrap();
        // Both are accepted while they belong to the current user.
        assert!(read_pointer_file(&file).unwrap().is_some());
        check_data_dir(&dir).expect("own directory");
        if !set_foreign_owner(&file) || !set_foreign_owner(&dir) {
            // Without SeRestorePrivilege Windows refuses to hand an object to
            // another owner; the elevated CI runner can.
            skip_or_fail("cannot assign a foreign owner without SeRestorePrivilege");
            return;
        }
        let err = read_pointer_file(&file).unwrap_err();
        assert!(err.contains("not owned by you"), "{err}");
        let err = check_data_dir(&dir).unwrap_err();
        assert!(err.contains("not owned by you"), "{err}");
    }

    /// A missing privilege skips the test locally but fails it on CI, where a
    /// silent skip would leave the case unchecked (nextest hides the output of
    /// passing tests).
    fn skip_or_fail(reason: &str) {
        if std::env::var_os("CI").is_some() {
            panic!("{reason}: the CI runner must provide this privilege");
        }
        eprintln!("skipped: {reason}");
    }

    fn icacls(args: &[&str]) {
        let status = std::process::Command::new("icacls")
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "icacls {args:?}");
    }

    /// BUILTIN\Users (S-1-5-32-545) gets `rights` on `dir` only.
    fn grant_users(dir: &std::path::Path, rights: &str) {
        icacls(&[
            dir.to_str().unwrap(),
            "/grant",
            &format!("*S-1-5-32-545:{rights}"),
        ]);
    }

    #[test]
    fn test_parent_users_modify_refuses_data_dir_and_names_it() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("parent");
        let dir = parent.join("data");
        std::fs::create_dir_all(&dir).unwrap();
        check_data_dir(&dir).expect("own chain");
        grant_users(&parent, "(M)");
        let err = check_data_dir(&dir).unwrap_err();
        assert!(
            err.contains(&format!(
                "the parent directory {} of the data directory can be modified by other users",
                parent.display()
            )),
            "{err}"
        );
    }

    #[test]
    fn test_parent_users_modify_refuses_pointer_file() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("parent");
        std::fs::create_dir_all(&parent).unwrap();
        let file = parent.join("pointer");
        std::fs::write(&file, "C:\\data").unwrap();
        assert!(read_pointer_file(&file).unwrap().is_some());
        grant_users(&parent, "(M)");
        let err = read_pointer_file(&file).unwrap_err();
        assert!(
            err.contains(&format!("the parent directory {}", parent.display())),
            "{err}"
        );
    }

    #[test]
    fn test_parent_that_only_allows_creating_or_inherits_modify_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("parent");
        let dir = parent.join("data");
        std::fs::create_dir_all(&dir).unwrap();
        // Protect the leaf first: the inheritable grant below would otherwise
        // propagate to it, and the leaf rule refuses it there.
        icacls(&[dir.to_str().unwrap(), "/inheritance:d"]);
        // Like `C:\`: create folders on the folder itself, modify inherit-only.
        grant_users(&parent, "(AD)");
        grant_users(&parent, "(OI)(CI)(IO)(M)");
        check_data_dir(&dir).expect("create-only and inherit-only entries are not modify rights");
    }

    #[test]
    fn test_standard_locations_are_accepted() {
        let program_files = std::env::var_os("ProgramFiles").expect("ProgramFiles");
        check_data_dir(std::path::Path::new(&program_files)).expect("Program Files");
        let profile = std::env::var_os("USERPROFILE").expect("USERPROFILE");
        check_data_dir(std::path::Path::new(&profile)).expect("profile folder");
    }

    fn junction(link: &std::path::Path, target: &std::path::Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J");
    }

    #[test]
    fn test_nested_junction_in_a_link_target_is_recorded_and_checked() {
        let tmp = tempfile::tempdir().unwrap();
        // outer -> real_outer, and real_outer\inner -> real_inner (a junction
        // that only exists inside the target of the first one).
        let real_outer = tmp.path().join("real_outer");
        let real_inner = tmp.path().join("real_inner");
        let nested_holder = tmp.path().join("nested_holder");
        let dir = real_inner.join("data");
        std::fs::create_dir_all(&real_outer).unwrap();
        std::fs::create_dir_all(&nested_holder).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        junction(&nested_holder.join("inner"), &real_inner);
        junction(&real_outer.join("inner"), &nested_holder.join("inner"));
        let outer = tmp.path().join("outer");
        junction(&outer, &real_outer);
        let path = outer.join("inner").join("data");
        let (resolved, _) = check_data_dir(&path).expect("trusted chain of junctions");
        assert_eq!(
            std::fs::canonicalize(&resolved).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );
        // The folder holding the nested junction is only reachable through the
        // target of the outer one: it must be checked too.
        grant_users(&nested_holder, "(M)");
        let err = check_data_dir(&path).unwrap_err();
        assert!(
            err.contains(&format!("the parent directory {}", nested_holder.display())),
            "{err}"
        );
    }

    #[test]
    fn test_reparse_point_in_the_resolved_chain_is_refused() {
        // A junction swapped in after the walk must not be followed and judged
        // instead of the folder.
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        std::fs::create_dir_all(&target).unwrap();
        let link = tmp.path().join("link");
        junction(&link, &target);
        let err = check_trusted_dir(&link).unwrap_err();
        assert!(err.contains("{what}") && err.contains("link"), "{err}");
        let err = check_trusted_ancestor(&link).unwrap_err();
        assert!(err.contains("{what}") && err.contains("link"), "{err}");
    }

    #[test]
    fn test_junction_is_resolved_and_its_holder_is_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let holder = tmp.path().join("holder");
        let target = tmp.path().join("target");
        let dir = target.join("data");
        std::fs::create_dir_all(&holder).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let link = holder.join("link");
        junction(&link, &target);
        let (resolved, _) = check_data_dir(&link.join("data")).expect("trusted junction");
        assert_eq!(
            std::fs::canonicalize(&resolved).unwrap(),
            std::fs::canonicalize(&dir).unwrap()
        );
        assert!(!resolved.starts_with(&holder), "{}", resolved.display());
        // Whoever can modify the folder holding the junction can repoint it.
        grant_users(&holder, "(M)");
        let err = check_data_dir(&link.join("data")).unwrap_err();
        assert!(
            err.contains(&format!("the parent directory {}", holder.display())),
            "{err}"
        );
    }

    #[test]
    fn test_link_target_with_trailing_dot_or_space_is_refused() {
        // Win32 normalisation would open `target` for `target.`, while the app
        // would later use the verbatim path.
        for suffix in [".", " "] {
            let tmp = tempfile::tempdir().unwrap();
            let target = tmp.path().join("target");
            std::fs::create_dir_all(target.join("data")).unwrap();
            let verbatim = format!(r"\\?\{}{suffix}", target.display());
            let link = tmp.path().join("link");
            if let Err(e) = std::os::windows::fs::symlink_dir(&verbatim, &link) {
                // A runner without the symlink privilege cannot build the case.
                eprintln!("skipped, cannot create the symlink: {e}");
                return;
            }
            let err = check_data_dir(&link.join("data")).unwrap_err();
            assert!(err.contains("ends in a space or a dot"), "{err}");
        }
    }

    #[test]
    fn test_link_with_a_drive_relative_target_is_refused() {
        // `C:foo` means "foo in the current folder of drive C", which differs
        // per process: it cannot be resolved to the folder that was checked.
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("link");
        if let Err(e) = std::os::windows::fs::symlink_dir("C:foo", &link) {
            skip_or_fail(&format!("cannot create the symlink: {e}"));
            return;
        }
        let err = check_data_dir(&link.join("data")).unwrap_err();
        assert!(err.contains("drive-relative target"), "{err}");
    }

    #[test]
    fn test_link_target_through_an_unknown_dos_device_is_refused() {
        // A verbatim prefix that is not a drive letter is looked up as a DOS
        // device too; a name that is no local volume device is refused.
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("link");
        if let Err(e) = std::os::windows::fs::symlink_dir(r"\\?\NoSuchAlias27\data", &link) {
            skip_or_fail(&format!("cannot create the symlink: {e}"));
            return;
        }
        let err = check_data_dir(&link.join("data")).unwrap_err();
        assert!(
            err.contains("cannot tell what the device NoSuchAlias27 is")
                || err.contains("NoSuchAlias27 is not a local volume"),
            "{err}"
        );
    }

    #[test]
    fn test_missing_dir_under_a_parent_others_can_modify_is_refused_before_creating() {
        use crate::data_dir_trust::win_create::check_existing_part;
        // Users (broad) and a named principal (LOCAL SERVICE): both make the
        // existing part untrusted, and nothing is created.
        for sid in ["S-1-5-32-545", "S-1-5-19"] {
            let tmp = tempfile::tempdir().unwrap();
            let parent = tmp.path().join("parent");
            std::fs::create_dir(&parent).unwrap();
            icacls(&[
                parent.to_str().unwrap(),
                "/grant",
                &format!("*{sid}:(OI)(CI)(M)"),
            ]);
            let missing = parent.join("a").join("data");
            let err = check_existing_part(&missing).unwrap_err();
            assert!(
                err.contains(&format!("the parent directory {}", parent.display())),
                "{sid}: {err}"
            );
            assert!(!parent.join("a").exists(), "{sid}: a folder was created");
        }
    }

    #[test]
    fn test_missing_dir_under_a_trusted_parent_is_rooted_at_the_resolved_path() {
        use crate::data_dir_trust::win_create::check_existing_part;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = tmp.path().join("link");
        junction(&link, &real);
        let rooted = check_existing_part(&link.join("a").join("data")).expect("trusted parent");
        assert_eq!(
            std::fs::canonicalize(rooted.parent().unwrap().parent().unwrap()).unwrap(),
            std::fs::canonicalize(&real).unwrap()
        );
        assert!(rooted.ends_with(std::path::Path::new("a").join("data")));
        assert!(
            !real.join("a").exists(),
            "check_existing_part creates nothing"
        );
        // A `..` after a missing folder has an unknown target.
        let err = check_existing_part(&real.join("a").join("..").join("data")).unwrap_err();
        assert!(err.contains("\"..\""), "{err}");
    }

    #[test]
    fn test_unopenable_data_dir_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let err = check_data_dir(&tmp.path().join("missing")).unwrap_err();
        // Windows resolves the path first and refuses there; either way the
        // directory is refused, never trusted.
        assert!(
            err.contains("cannot open the data directory")
                || err.contains("cannot resolve the data directory"),
            "{err}"
        );
    }

    #[test]
    fn test_reparse_point_pointer_file_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        std::fs::write(&target, "C:\\data").unwrap();
        let link = tmp.path().join("pointer");
        // Needs the symlink privilege (Developer Mode or elevation).
        if std::os::windows::fs::symlink_file(&target, &link).is_err() {
            skip_or_fail("cannot create a symbolic link");
            return;
        }
        // The pre-check in `read_pointer_file` already refuses the link, so
        // test the post-open checks directly on a handle to the link itself.
        use std::os::windows::fs::OpenOptionsExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(crate::data_dir_trust::windows_dacl::FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&link)
            .expect("open the link itself");
        let err =
            crate::data_dir_trust::windows_dacl::check_opened_pointer_file(&file).unwrap_err();
        assert!(err.contains("link or reparse point"), "{err}");
        assert!(!err.contains("symbolic"), "{err}");
        let err = read_pointer_file(&link).unwrap_err();
        assert!(err.contains("symbolic link"), "{err}");
    }

    #[test]
    fn test_default_per_user_dir_is_accepted_and_everyone_write_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("data");
        std::fs::create_dir(&dir).unwrap();
        let s = dir.to_str().unwrap();
        resolve_with(Some(s), None, None, None).expect("default per-user permissions");
        let status = std::process::Command::new("icacls")
            .args([s, "/grant", "*S-1-1-0:(OI)(CI)(W)"])
            .status()
            .unwrap();
        assert!(status.success());
        let err = resolve_with(Some(s), None, None, None).unwrap_err();
        assert!(
            err.reason.contains("modified by other users"),
            "{}",
            err.reason
        );
    }

    /// Everyone (S-1-1-0), Authenticated Users (S-1-5-11) and INTERACTIVE
    /// (S-1-5-4) each make an existing directory untrusted.
    #[test]
    fn test_modify_rights_for_each_broad_sid_are_refused() {
        // Pure part: INTERACTIVE is on the list next to the older entries.
        assert_eq!(BROAD_SID_KINDS.len(), 6);
        for sid in ["S-1-1-0", "S-1-5-11", "S-1-5-4"] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join("data");
            std::fs::create_dir(&dir).unwrap();
            let s = dir.to_str().unwrap();
            resolve_with(Some(s), None, None, None).expect("default per-user permissions");
            let status = std::process::Command::new("icacls")
                .args([s, "/grant", &format!("*{sid}:(OI)(CI)(M)")])
                .status()
                .unwrap();
            assert!(status.success());
            let err = resolve_with(Some(s), None, None, None).unwrap_err();
            assert!(
                err.reason.contains("modified by other users"),
                "{sid}: {}",
                err.reason
            );
        }
    }

    #[test]
    fn test_created_dir_has_protected_owner_only_dacl() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("created");
        let s = dir.to_str().unwrap();
        resolve_with(Some(s), None, None, None).expect("created and trusted");
        let out = std::process::Command::new("icacls")
            .arg(s)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        // No inherited entry, and exactly one full-control entry.
        assert!(!text.contains("(I)"), "{text}");
        assert_eq!(text.matches("(F)").count(), 1, "{text}");
        // Children inherit the owner-only entry.
        assert!(text.contains("(OI)(CI)(F)"), "{text}");
    }
}
