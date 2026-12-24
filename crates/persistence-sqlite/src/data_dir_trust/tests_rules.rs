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
        for mixed in ["//./C:", "\\\\./C:", "/\\.\\C:", "\\/.\\C:"] {
            assert!(device_namespace_prefix(mixed), "{mixed}");
        }
        for bad in ["C:foo", "c:", "D:..\\x", "C:foo\\bar"] {
            assert!(drive_relative_target(bad), "{bad}");
        }
        for ok in ["C:\\foo", "C:/foo", "foo", "\\\\srv\\share", "1:x"] {
            assert!(!drive_relative_target(ok), "{ok}");
        }
    }

    #[test]
    fn test_every_separator_mix_of_the_verbatim_and_device_prefixes() {
        let seps = ['\\', '/'];
        for mark in ['?', '.'] {
            for s1 in seps {
                for s2 in seps {
                    for s3 in seps {
                        let prefix = format!("{s1}{s2}{mark}{s3}C:");
                        let canonical_verbatim = mark == '?' && prefix.chars().all(|c| c != '/');
                        assert_eq!(device_namespace_prefix(&prefix), mark == '.', "{prefix}");
                        let name = prefix_dos_device_name(&prefix);
                        if canonical_verbatim {
                            assert_eq!(name.unwrap().as_deref(), Some("C:"), "{prefix}");
                        } else {
                            assert!(name.is_err(), "{prefix}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn test_drive_alias_is_not_a_local_volume() {
        let name = |p: &str| prefix_dos_device_name(p).unwrap();
        assert_eq!(name("c:").as_deref(), Some("c:"));
        assert_eq!(name("\\\\?\\D:").as_deref(), Some("D:"));
        assert_eq!(name("\\\\?\\Volume{1-2}").as_deref(), Some("Volume{1-2}"));
        assert_eq!(name("\\\\?\\ALIAS").as_deref(), Some("ALIAS"));
        assert_eq!(name("\\\\srv\\share"), None);
        assert_eq!(name("//srv/share"), None);
        assert_eq!(name("\\\\?\\UNC\\srv\\share"), None);
        assert_eq!(name("\\\\?\\unc").as_deref(), Some("unc"));
        assert_eq!(name("//srv\\share").as_deref(), None);
        // A name that would not be queried one-to-one is refused.
        for bad in [
            "\\\\?\\",
            "\\\\?\\ALIAS.",
            "\\\\?\\ALIAS ",
            "\\\\?\\A/B",
            "\\\\?\\C:x",
            "\\\\?\\Vol\u{e4}",
            "//?/ALIAS",
            "//?/C:",
            "\\\\?/C:",
            "/\\?\\C:",
            "/\\?/C:",
            "\\\\?/UNC/srv/share",
            "//?\\C:",
            "\\\\.\\C:",
            "//./C:",
            "\\\\./C:",
            "/\\.\\C:",
            "\\\\\\srv\\share",
            "\\\\srv",
            "\\\\srv\\",
            "\\\\srv\\share\\more",
            "\\\\?\\UNC\\srv",
            "\\\\?\\UNC\\srv\\share\\x",
            "C:x",
            "C:\\",
            "1:",
            "",
            "srv",
        ] {
            assert!(prefix_dos_device_name(bad).is_err(), "{bad}");
        }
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
