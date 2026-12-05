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
}

#[cfg(windows)]
mod windows {
    use crate::data_dir_trust::windows_dacl::{
        allow_ace_sid_offset, owner_verdict, BROAD_SID_KINDS,
    };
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
    fn test_allow_ace_sid_offset() {
        // Plain and callback allow ACEs: SID right after the mask.
        assert_eq!(allow_ace_sid_offset(0, 0), Some(8));
        assert_eq!(allow_ace_sid_offset(9, 0), Some(8));
        // Object ACEs: flags, then up to two GUIDs.
        assert_eq!(allow_ace_sid_offset(5, 0), Some(12));
        assert_eq!(allow_ace_sid_offset(5, 1), Some(28));
        assert_eq!(allow_ace_sid_offset(11, 2), Some(28));
        assert_eq!(allow_ace_sid_offset(11, 3), Some(44));
        // Deny, audit and other types grant nothing.
        assert_eq!(allow_ace_sid_offset(1, 0), None);
        assert_eq!(allow_ace_sid_offset(2, 0), None);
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
