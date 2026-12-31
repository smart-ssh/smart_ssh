//! Tests of the privileged backup copy scripts, run in real shells.

use super::*;

/// Issue #1781: the limit is `old_size` plus one probe byte in whole
/// blocks; the paths are positional arguments, never part of the text.
#[test]
fn test_privileged_copy_body_has_limit_and_takes_paths_as_arguments() {
    let body = privileged_copy_body(Some(512));
    assert!(
        body.starts_with("sudo -S sh -c 'ulimit -f 2 || exit $?; src=$3;"),
        "{body}"
    );
    assert!(body.ends_with("sh \"$1\" \"$2\" \"$3\""), "{body}");
    assert!(privileged_copy_body(Some(0)).contains("ulimit -f 1 ||"));
    assert!(privileged_copy_body(Some(511)).contains("ulimit -f 1 ||"));
    let wire = privileged_copy_command(
        "/etc/it's a file",
        "/etc/it's a file.bak.1",
        "copy.1",
        Some(512),
    );
    assert!(
        !wire.contains("it's") && !wire.contains("file.bak"),
        "{wire}"
    );
}

/// Issue #1781: without a known size there is no `ulimit`; the script starts
/// with the source path.
#[test]
fn test_privileged_copy_body_without_size_is_unbounded() {
    let body = privileged_copy_body(None);
    assert!(body.starts_with("sudo -S sh -c 'src=$3;"), "{body}");
    assert!(!body.contains("ulimit"), "{body}");
}

/// Restores `SIGXFSZ` to its default action: the test runner may have
/// inherited it as ignored, and an ignored signal stays ignored across
/// `exec`.
#[cfg(unix)]
#[expect(unsafe_code, reason = "libc::signal to restore SIGXFSZ to its default")]
fn reset_sigxfsz() {
    // SAFETY: `signal` with `SIG_DFL` installs no handler code.
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_DFL);
    }
}

/// A scratch directory with a `bin` directory in front of `PATH` that holds
/// a stand-in `sudo` (drops `-S` and runs the rest) and whatever stubs a
/// test adds; removed on drop.
#[cfg(unix)]
struct Scratch {
    root: std::path::PathBuf,
}

#[cfg(unix)]
impl Scratch {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("smartssh-2029-{}", Uuid::new_v4()));
        std::fs::create_dir_all(root.join("bin")).unwrap();
        let scratch = Self { root };
        scratch.stub("sudo", "#!/bin/sh\nshift\nexec \"$@\"\n");
        scratch
    }

    fn stub(&self, name: &str, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        let file = self.root.join("bin").join(name);
        std::fs::write(&file, text).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.root.join(name)
    }

    fn str(&self, name: &str) -> String {
        self.path(name).to_str().unwrap().to_string()
    }

    /// Runs a command line as the SSH exec channel would, in this
    /// directory; returns the exit status.
    fn run(&self, line: &str) -> Option<i32> {
        reset_sigxfsz();
        std::process::Command::new("/bin/sh")
            .current_dir(&self.root)
            .arg("-c")
            .arg(line)
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.root.join("bin").display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .output()
            .unwrap()
            .status
            .code()
    }

    /// The copy of `src` into the new directory `d`.
    fn copy(&self, src: &str, size: u64) -> Option<i32> {
        self.run(&privileged_copy_command(
            src,
            &self.str("d"),
            "copy",
            Some(size),
        ))
    }

    /// The copy step on a directory `d` that already exists: `mkdir` and,
    /// unless `check_empty`, the emptiness check are taken out, standing in
    /// for an entry that appears after them.
    fn copy_into_existing(&self, src: &str, check_empty: bool) -> Option<i32> {
        let mut body = privileged_copy_body(Some(64)).replace("mkdir -m 700 -- \"$1\"", "true");
        assert!(body.contains("true ||"), "{body}");
        if !check_empty {
            body = body.replace(&format!(" && {DIR_IS_EMPTY}"), "");
            assert!(!body.contains("! -name ."), "{body}");
        }
        self.run(&sh_command_with_data_args(
            &body,
            &[&self.str("d"), "copy", src],
        ))
    }
}

#[cfg(unix)]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Creates `dir` with the mode the copy step gives the private directory.
#[cfg(unix)]
fn make_private_dir(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o711)).unwrap();
}

#[cfg(unix)]
fn has_program(name: &str) -> bool {
    std::env::split_paths(&std::env::var_os("PATH").unwrap()).any(|p| p.join(name).exists())
}

/// The shells that may be `sh` on a server; `None` is the system's own.
#[cfg(unix)]
fn shells() -> Vec<Option<&'static str>> {
    let mut shells = vec![None];
    for (program, call) in [
        ("bash", "bash --posix"),
        ("busybox", "busybox sh"),
        ("mksh", "mksh"),
    ] {
        if has_program(program) {
            shells.push(Some(call));
        }
    }
    shells
}

/// A scratch directory in which `sh` is `shell`.
#[cfg(unix)]
fn scratch_for(shell: Option<&str>) -> Scratch {
    let scratch = Scratch::new();
    if let Some(shell) = shell {
        let path = std::env::var("PATH").unwrap();
        let program = shell.split(' ').next().unwrap();
        let full = std::env::split_paths(&path)
            .map(|p| p.join(program))
            .find(|p| p.exists())
            .unwrap();
        let args = &shell[program.len()..];
        scratch.stub(
            "sh",
            &format!("#!/bin/sh\nexec {}{args} \"$@\"\n", full.display()),
        );
    }
    scratch
}

/// Issue #1781: an endless source stops at the limit with the exit status
/// that stands for it, also where `SIGXFSZ` is ignored and `cat` only gets
/// an error.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_stops_an_endless_source() {
    for shell in shells() {
        for prefix in ["", "trap \"\" XFSZ; "] {
            let scratch = scratch_for(shell);
            let line = privileged_copy_command("/dev/zero", &scratch.str("d"), "copy", Some(0));
            let code = scratch.run(&format!("{prefix}{line}"));
            let size = std::fs::metadata(scratch.path("d/copy")).map(|m| m.len());
            assert_eq!(code, Some(EXIT_FILE_SIZE_LIMIT), "{shell:?} {prefix}");
            assert!(size.unwrap() <= 1024, "{shell:?} {prefix}: not bounded");
        }
    }
}

/// Issue #2029: a source that cannot be opened creates no copy and is not
/// reported as the size limit.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_reports_a_source_that_cannot_be_opened() {
    let scratch = Scratch::new();
    // `dash` reports a failed redirect with 2.
    assert!(matches!(
        scratch.copy(&scratch.str("missing"), 4),
        Some(1 | 2)
    ));
    assert!(!scratch.path("d/copy").exists());
}

/// Issue #2029: a `cat` that fails without writing past the size keeps its own
/// status; it is not the size limit.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_reports_other_read_failures() {
    // `busybox sh` runs its own `cat` applet, so no stub can step in there.
    for shell in shells().into_iter().filter(|s| *s != Some("busybox sh")) {
        let scratch = scratch_for(shell);
        std::fs::write(scratch.path("src"), b"data").unwrap();
        scratch.stub("cat", "#!/bin/sh\nexit 5\n");
        assert_eq!(scratch.copy(&scratch.str("src"), 4), Some(5), "{shell:?}");
    }
}

/// Issue #2029: nothing may be written through an entry that already sits
/// at the private directory name (symlink to a directory or to a file,
/// directory, file); the script stops with the dedicated status.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_refuses_existing_entries() {
    type Setup = fn(&std::path::Path, &std::path::Path);
    let cases: [(&str, Setup); 4] = [
        ("symlink to file", |d, v| {
            std::os::unix::fs::symlink(v, d).unwrap()
        }),
        ("symlink to dir", |d, v| {
            std::os::unix::fs::symlink(v.parent().unwrap(), d).unwrap()
        }),
        ("dir", |d, _| std::fs::create_dir(d).unwrap()),
        ("file", |d, _| std::fs::write(d, b"x").unwrap()),
    ];
    for (name, setup) in cases {
        let scratch = Scratch::new();
        std::fs::write(scratch.path("src"), b"data").unwrap();
        std::fs::write(scratch.path("victim"), b"precious").unwrap();
        setup(&scratch.path("d"), &scratch.path("victim"));
        let code = scratch.copy(&scratch.str("src"), 4);
        assert_eq!(code, Some(EXIT_PRIVATE_DIR_EXISTS), "{name}");
        assert_eq!(std::fs::read(scratch.path("victim")).unwrap(), b"precious");
        assert!(!scratch.path("copy").exists(), "{name}");
        assert!(
            std::fs::symlink_metadata(scratch.path("d")).is_ok(),
            "{name}: the existing entry stays"
        );
    }
}

/// Issue #2029: an entry at the copy name itself is never written to, even
/// if it appears after the directory was checked: a file, a symlink to a
/// file or to nothing, and a symlink to a device (which `set -C` alone
/// would open).
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_does_not_write_through_the_copy_name() {
    use std::os::unix::fs::symlink;
    for shell in shells() {
        for case in ["file", "symlink to file", "dangling", "device"] {
            let scratch = scratch_for(shell);
            make_private_dir(&scratch.path("d"));
            std::fs::write(scratch.path("src"), b"data").unwrap();
            std::fs::write(scratch.path("victim"), b"precious").unwrap();
            let entry = scratch.path("d/copy");
            match case {
                "file" => std::fs::write(&entry, b"precious").unwrap(),
                "symlink to file" => symlink(scratch.path("victim"), &entry).unwrap(),
                "dangling" => symlink(scratch.path("nowhere"), &entry).unwrap(),
                _ => symlink("/dev/null", &entry).unwrap(),
            }
            let code = scratch.copy_into_existing(&scratch.str("src"), false);
            // The status that leaves the directory and its entry alone.
            assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED), "{shell:?} {case}");
            assert_eq!(std::fs::read(scratch.path("victim")).unwrap(), b"precious");
            assert!(!scratch.path("nowhere").exists(), "{shell:?} {case}");
            if case == "file" {
                assert_eq!(std::fs::read(&entry).unwrap(), b"precious");
            }
        }
    }
}

/// Issue #2029: a copy that cannot be created, with nothing at its name, is
/// an ordinary failure, so the directory is still cleaned up.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_reports_a_failed_create_as_ordinary_failure() {
    for shell in shells() {
        let scratch = scratch_for(shell);
        std::fs::write(scratch.path("src"), b"data").unwrap();
        let code = scratch.run(&privileged_copy_command(
            &scratch.str("src"),
            &scratch.str("d"),
            "missing/copy",
            Some(4),
        ));
        assert!(matches!(code, Some(1 | 2)), "{shell:?}: {code:?}");
    }
}

/// Issue #2029: a relative source is read from where the script started,
/// not from inside the private directory.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_reads_a_relative_source() {
    let scratch = Scratch::new();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    assert_eq!(scratch.copy("src", 4), Some(0));
    assert_eq!(std::fs::read(scratch.path("d/copy")).unwrap(), b"data");
}

/// A stand-in `stat` with the BSD forms the script uses where there is no
/// `/proc`; the source and its name are the same file.
#[cfg(unix)]
const BSD_STAT: &str = "#!/bin/sh\ncase \"$*\" in\n*%d:%i*) echo 1:2;;\n\
     *%u:%g*) echo 1234:5678 640;;\n*%Sm*) echo 200101020304.05;;\n*) exit 9;;\nesac\n";

/// Runs the copy of `src` with the branch for systems without `/proc` forced.
#[cfg(unix)]
fn copy_without_proc(scratch: &Scratch) -> Option<i32> {
    let body = privileged_copy_body(Some(4)).replace("/proc/self/fd", "/nonexistent");
    assert!(body.contains("-d /nonexistent"), "{body}");
    scratch.run(&sh_command_with_data_args(
        &body,
        &[&scratch.str("d"), "copy", &scratch.str("src")],
    ))
}

/// Issue #2029: without `/proc` the attributes go to the copy name with
/// `-h`, so a symlink there is changed itself and not followed. The branch
/// is forced, and the stubs record what they are given.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_without_proc_does_not_follow_the_name() {
    let scratch = Scratch::new();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    scratch.stub("stat", BSD_STAT);
    for tool in ["chown", "chmod", "touch"] {
        scratch.stub(
            tool,
            &format!(
                "#!/bin/sh\necho {tool} \"$@\" >> '{}'\n",
                scratch.str("log")
            ),
        );
    }
    assert_eq!(copy_without_proc(&scratch), Some(0));
    assert_eq!(
        std::fs::read_to_string(scratch.path("log")).unwrap(),
        "chown -h 1234:5678 copy\nchmod -h 640 copy\ntouch -h -t 200101020304.05 copy\n\
         chmod 711 .\n"
    );
}

/// Issue #2029: without `/proc` a source with an access control list, which
/// `ls` marks with `+` or lists below the file, fails the copy before any
/// content is written; so does a name that no longer is the open source.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_without_proc_refuses_a_source_with_an_acl() {
    let plus = "#!/bin/sh\necho '-rw-r-----+ 1 root root 4 Jan 1 src'\n";
    let entries = "#!/bin/sh\nprintf '%s\\n' '-rw-r-----@ 1 root wheel 4 Jan 1 src' \
                   ' 0: user:nobody allow read'\n";
    let other_file = "#!/bin/sh\ncase \"$*\" in\n*-L*%d:%i*) echo 1:2;;\n\
                      *%d:%i*) echo 1:3;;\nesac\n";
    for (case, tool, stub) in [
        ("mode mark", "ls", plus),
        ("entry lines", "ls", entries),
        ("replaced", "stat", other_file),
    ] {
        let scratch = Scratch::new();
        std::fs::write(scratch.path("src"), b"data").unwrap();
        scratch.stub("stat", BSD_STAT);
        scratch.stub(tool, stub);
        assert_eq!(
            copy_without_proc(&scratch),
            Some(EXIT_ACL_NOT_KEPT),
            "{case}"
        );
        assert_eq!(
            std::fs::read(scratch.path("d/copy")).unwrap(),
            b"",
            "{case}"
        );
    }
}

/// Issue #2029: content and attributes come from one open file, also when
/// the source is replaced while it is being copied.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_keeps_one_source_when_it_is_replaced() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    // `busybox sh` runs its own `cat` applet, so no stub can step in there.
    for shell in shells().into_iter().filter(|s| *s != Some("busybox sh")) {
        let scratch = scratch_for(shell);
        let past = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        for (name, data, mode) in [("src", b"old!", 0o600), ("new", b"new!", 0o644)] {
            std::fs::write(scratch.path(name), data).unwrap();
            std::fs::set_permissions(scratch.path(name), std::fs::Permissions::from_mode(mode))
                .unwrap();
        }
        std::fs::File::options()
            .write(true)
            .open(scratch.path("src"))
            .unwrap()
            .set_modified(past)
            .unwrap();
        let original = std::fs::metadata(scratch.path("src")).unwrap().ino();
        if cfg!(target_os = "linux") {
            scratch.stub(
                "stat",
                &format!(
                    "#!/bin/sh\nfor p; do :; done\n/usr/bin/stat -L -c %i \"$p\" > '{}'\n\
                     exec /usr/bin/stat \"$@\"\n",
                    scratch.str("asked")
                ),
            );
        }
        scratch.stub(
            "cat",
            &format!(
                "#!/bin/sh\nmv '{}' '{}' && exec /bin/cat \"$@\"\n",
                scratch.str("new"),
                scratch.str("src")
            ),
        );
        assert_eq!(scratch.copy(&scratch.str("src"), 4), Some(0), "{shell:?}");
        assert!(!scratch.path("new").exists(), "{shell:?}: not replaced");
        let copy = std::fs::metadata(scratch.path("d/copy")).unwrap();
        assert_eq!(std::fs::read(scratch.path("d/copy")).unwrap(), b"old!");
        // Owner and group look alike on both files, so the file `stat` was
        // asked about is compared (the branch without `/proc` reads stdin).
        if cfg!(target_os = "linux") {
            assert_eq!(
                std::fs::read_to_string(scratch.path("asked")).unwrap(),
                format!("{original}\n"),
                "{shell:?}"
            );
        }
        assert_eq!(copy.mode() & 0o7777, 0o600, "{shell:?}");
        assert_eq!(copy.modified().unwrap(), past, "{shell:?}");
    }
}

/// Issue #2029: while the copy is filled, nobody but its owner can enter the
/// directory or read the file; the directory opens to 711 afterwards.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_is_private_while_it_is_filled() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    // `cp` runs only where `/proc` is, before the mode is narrowed again.
    for tool in ["cp", "cat"] {
        scratch.stub(
            tool,
            &format!(
                "#!/bin/sh\nls -ld . copy | cut -c1-10 >> '{}'\nexec /bin/{tool} \"$@\"\n",
                scratch.str("modes")
            ),
        );
    }
    assert_eq!(scratch.copy(&scratch.str("src"), 4), Some(0));
    assert_eq!(
        std::fs::read_to_string(scratch.path("modes")).unwrap(),
        "drwx------\n-rw-------\n".repeat(if cfg!(target_os = "linux") { 2 } else { 1 })
    );
    let dir = std::fs::metadata(scratch.path("d")).unwrap();
    assert_eq!(dir.permissions().mode() & 0o777, 0o711);
}

/// A minimal POSIX access control list: mode 600 plus read for user 65534,
/// which shows as mode 640 although the owning group may not read.
#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "libc::setxattr to put an ACL on a test file")]
fn set_named_user_acl(path: &std::path::Path) -> bool {
    let mut acl = 2u32.to_le_bytes().to_vec();
    for (tag, perm, id) in [
        (0x01u16, 6u16, u32::MAX),
        (0x02, 4, 65534),
        (0x04, 0, u32::MAX),
        (0x10, 4, u32::MAX),
        (0x20, 0, u32::MAX),
    ] {
        acl.extend(tag.to_le_bytes());
        acl.extend(perm.to_le_bytes());
        acl.extend(id.to_le_bytes());
    }
    let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    // SAFETY: both strings are NUL-terminated and `acl` outlives the call.
    unsafe {
        libc::setxattr(
            path.as_ptr(),
            c"system.posix_acl_access".as_ptr(),
            acl.as_ptr().cast(),
            acl.len(),
            0,
        ) == 0
    }
}

#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "libc::getxattr to read a test file's ACL")]
fn acl_of(path: &std::path::Path) -> Vec<u8> {
    let path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    let mut acl = [0u8; 256];
    // SAFETY: both strings are NUL-terminated and the length is `acl`'s.
    let len = unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"system.posix_acl_access".as_ptr(),
            acl.as_mut_ptr().cast(),
            acl.len(),
        )
    };
    acl[..usize::try_from(len).unwrap_or(0)].to_vec()
}

/// Issue #2029: with GNU tools the copy has the source's access control list,
/// so the group gets no more than on the source; the branch without `/proc`
/// refuses that source instead. Skipped where the file system has no ACLs.
#[cfg(target_os = "linux")]
#[test]
fn test_privileged_copy_command_keeps_or_refuses_an_acl() {
    let scratch = Scratch::new();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    if !set_named_user_acl(&scratch.path("src")) {
        eprintln!("skipped: no ACL support in the temporary directory");
        return;
    }
    assert_eq!(scratch.copy(&scratch.str("src"), 4), Some(0));
    assert_eq!(std::fs::read(scratch.path("d/copy")).unwrap(), b"data");
    assert_eq!(
        acl_of(&scratch.path("d/copy")),
        acl_of(&scratch.path("src"))
    );
    assert!(!acl_of(&scratch.path("d/copy")).is_empty());

    let refused = Scratch::new();
    std::fs::write(refused.path("src"), b"data").unwrap();
    assert!(set_named_user_acl(&refused.path("src")));
    refused.stub("stat", BSD_STAT);
    assert_eq!(copy_without_proc(&refused), Some(EXIT_ACL_NOT_KEPT));
}

/// Issue #2029: macOS lists, which the mode bits do not show, are refused.
#[cfg(target_os = "macos")]
#[test]
fn test_privileged_copy_command_refuses_a_macos_acl() {
    let scratch = Scratch::new();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    let status = std::process::Command::new("chmod")
        .args(["+a", "everyone deny write"])
        .arg(scratch.path("src"))
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        scratch.copy(&scratch.str("src"), 4),
        Some(EXIT_ACL_NOT_KEPT)
    );
}

/// Issue #2029: the real copy, link and cleanup command lines handle names
/// with quotes, `!`, `$`, a backtick, spaces, newlines, and relative names
/// that start with `-`.
#[cfg(unix)]
#[test]
fn test_privileged_commands_work_on_hostile_names() {
    for name in [
        "a'b!c$d`e f\ng\\h",
        "-rf",
        "-t",
        "tail\n\n",
        "caf\u{e9} \"x\" ;touch pwned",
    ] {
        let scratch = Scratch::new();
        std::fs::write(scratch.path(name), b"data").unwrap();
        let backup = format!("{name}.smartssh-backup-1");
        let dir = format!("{backup}.1");
        let copy = privileged_copy_command(name, &dir, "copy.1", Some(4));
        assert_eq!(scratch.run(&copy), Some(0), "copy {name:?}");
        let link = link_command(&dir, "copy.1", &backup);
        assert_eq!(scratch.run(&link), Some(0), "link {name:?}");
        let cleanup = remove_copy_and_dir_command(&dir, "copy.1");
        assert_eq!(scratch.run(&cleanup), Some(0), "cleanup {name:?}");
        assert_eq!(std::fs::read(scratch.path(&backup)).unwrap(), b"data");
        assert_eq!(std::fs::read(scratch.path(name)).unwrap(), b"data");
        assert!(!scratch.path(&dir).exists(), "{name:?}");
        assert!(!scratch.path("pwned").exists(), "{name:?}");
    }
}

/// Issue #2029: a FIFO at the copy name is opened by `set -C` once somebody
/// reads it, but receives nothing.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_writes_nothing_into_a_fifo() {
    for shell in shells() {
        let scratch = scratch_for(shell);
        make_private_dir(&scratch.path("d"));
        std::fs::write(scratch.path("src"), b"secret").unwrap();
        let status = std::process::Command::new("mkfifo")
            .arg(scratch.path("d/copy"))
            .status()
            .unwrap();
        assert!(status.success());
        let mut reader = std::process::Command::new("cat")
            .arg(scratch.path("d/copy"))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let code = scratch.copy_into_existing(&scratch.str("src"), false);
        // A script that never opened the FIFO leaves the reader waiting.
        if code != Some(EXIT_PRIVATE_DIR_REPLACED) {
            let _ = reader.kill();
        }
        let read = reader.wait_with_output().unwrap().stdout;
        assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED), "{shell:?}");
        assert!(read.is_empty(), "{shell:?}: {read:?}");
    }
}

/// Issue #2029: the copy has the content, mode (set-id and sticky bits
/// included), owner, group and modification time of the source, in a
/// directory only its owner may write to; also with a `BusyBox` userland.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_keeps_the_source_attributes() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let mut userlands = vec![false];
    if has_program("busybox") {
        userlands.push(true);
    }
    for busybox in userlands {
        for mode in [0o640, 0o400, 0o4751] {
            let scratch = Scratch::new();
            if busybox {
                for applet in [
                    "cat", "chmod", "chown", "cp", "find", "mkdir", "stat", "touch", "wc",
                ] {
                    scratch.stub(
                        applet,
                        &format!("#!/bin/sh\nexec busybox {applet} \"$@\"\n"),
                    );
                }
            }
            let src = scratch.path("src");
            std::fs::write(&src, b"data").unwrap();
            let past = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
            std::fs::File::options()
                .write(true)
                .open(&src)
                .unwrap()
                .set_modified(past)
                .unwrap();
            // Only root can give the source to somebody else.
            if std::fs::metadata(&src).unwrap().uid() == 0 {
                std::os::unix::fs::chown(&src, Some(65534), Some(65534)).unwrap();
            }
            std::fs::set_permissions(&src, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(scratch.copy(&scratch.str("src"), 4), Some(0), "{mode:o}");
            let (a, b) = (
                std::fs::metadata(&src).unwrap(),
                std::fs::metadata(scratch.path("d/copy")).unwrap(),
            );
            assert_eq!(std::fs::read(scratch.path("d/copy")).unwrap(), b"data");
            assert_eq!(b.mode() & 0o7777, mode, "busybox {busybox}");
            assert_eq!((b.uid(), b.gid()), (a.uid(), a.gid()));
            assert_eq!(b.modified().unwrap(), past, "busybox {busybox}");
            let dir = std::fs::metadata(scratch.path("d")).unwrap();
            assert_eq!(dir.mode() & 0o777, 0o711);
        }
    }
}

/// Issue #2029: the owner and group that `stat` reports for the source are
/// what `chown` is given, and a failing `chown` fails the copy.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_hands_the_source_owner_to_chown() {
    let scratch = Scratch::new();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    scratch.stub("stat", "#!/bin/sh\necho 1234:5678 640\n");
    scratch.stub(
        "chown",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 7\n",
            scratch.str("chown.log")
        ),
    );
    assert_eq!(scratch.copy(&scratch.str("src"), 4), Some(7));
    let log = std::fs::read_to_string(scratch.path("chown.log")).unwrap();
    // Without `/proc` (macOS) the name is changed, with `-h` first.
    let expected = if std::path::Path::new("/proc/self/fd").is_dir() {
        "1234:5678\n"
    } else {
        "-h\n1234:5678\ncopy\n"
    };
    assert!(log.starts_with(expected), "{log}");
}

/// Issue #2029: a `find` that fails does not count as an empty directory.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_fails_when_find_fails() {
    let scratch = Scratch::new();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    scratch.stub(
        "find",
        "#!/bin/sh\ncase \"$*\" in *-perm*) echo . ;; *) exit 1 ;; esac\n",
    );
    assert_eq!(
        scratch.copy(&scratch.str("src"), 4),
        Some(EXIT_PRIVATE_DIR_REPLACED)
    );
    assert!(!scratch.path("d/copy").exists());
}

/// Issue #2029: a directory that the user running the steps does not own is
/// refused by the ownership check alone. The stub `find` accepts any mode
/// and reports no entries, so nothing else can stop the steps. A root test
/// run hands a scratch directory to `nobody`, anyone else uses `/tmp`.
#[cfg(unix)]
#[test]
fn test_privileged_steps_refuse_a_foreign_directory() {
    use std::os::unix::fs::MetadataExt;
    let scratch = Scratch::new();
    scratch.stub(
        "find",
        "#!/bin/sh\ncase \"$*\" in *-perm*) echo . ;; esac\n",
    );
    let own = scratch.path("foreign");
    std::fs::create_dir(&own).unwrap();
    let foreign = if std::fs::metadata(&own).unwrap().uid() == 0 {
        std::os::unix::fs::chown(&own, Some(65534), None).unwrap();
        own
    } else {
        std::path::PathBuf::from("/tmp")
    };
    let name = format!("smartssh-2029-{}", Uuid::new_v4());
    let planted = foreign.join(&name);
    let d = foreign.to_str().unwrap();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    let body = privileged_copy_body(Some(4)).replace("mkdir -m 700 -- \"$1\"", "true");
    let copy = scratch.run(&sh_command_with_data_args(
        &body,
        &[d, &name, &scratch.str("src")],
    ));
    let copied = planted.exists();
    std::fs::write(&planted, b"x").unwrap();
    let link = scratch.run(&link_command(d, &name, &scratch.str("backup")));
    let remove = scratch.run(&remove_copy_and_dir_command(d, &name));
    let kept = planted.exists();
    std::fs::remove_file(&planted).unwrap();
    assert_eq!(copy, Some(EXIT_PRIVATE_DIR_REPLACED));
    assert!(!copied, "nothing copied into the foreign directory");
    assert_ne!(link, Some(0));
    assert_ne!(remove, Some(0));
    assert!(!scratch.path("backup").exists() && kept);
}

/// Issue #2029: a symlink swapped in for the private directory that points
/// at a directory the user owns but group or others have access to
/// (standing in for `/tmp`) passes the ownership check; the mode check
/// stops all three steps.
#[cfg(unix)]
#[test]
fn test_privileged_steps_refuse_a_directory_with_the_wrong_mode() {
    use std::os::unix::fs::PermissionsExt;
    for mode in [0o777, 0o755, 0o770] {
        let scratch = Scratch::new();
        let wide = scratch.path("wide");
        std::fs::create_dir(&wide).unwrap();
        std::fs::write(scratch.path("src"), b"data").unwrap();
        std::os::unix::fs::symlink(&wide, scratch.path("d")).unwrap();
        std::fs::set_permissions(&wide, std::fs::Permissions::from_mode(mode)).unwrap();
        let code = scratch.copy_into_existing(&scratch.str("src"), true);
        let copied = wide.join("copy").exists();
        // The copy step wrote nothing; now plant a regular file for the others.
        std::fs::write(wide.join("copy"), b"x").unwrap();
        let d = scratch.str("d");
        let link = scratch.run(&link_command(&d, "copy", &scratch.str("backup")));
        let remove = scratch.run(&remove_copy_and_dir_command(&d, "copy"));
        assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED), "{mode:o}");
        assert!(!copied, "{mode:o}: nothing copied into the directory");
        assert_ne!(link, Some(0), "{mode:o}");
        assert_ne!(remove, Some(0), "{mode:o}");
        assert!(!scratch.path("backup").exists() && wide.join("copy").exists());
    }
}

/// Issue #2029: a directory with the right owner and mode that already
/// holds an entry is not the one `mkdir` just made: nothing is written.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_refuses_a_non_empty_directory() {
    let scratch = Scratch::new();
    make_private_dir(&scratch.path("d"));
    std::fs::write(scratch.path("d/other"), b"x").unwrap();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    let code = scratch.copy_into_existing(&scratch.str("src"), true);
    assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED));
    assert!(!scratch.path("d/copy").exists());
}

/// Issue #2029: in the own directory the link is made and the cleanup
/// removes the copy and the directory; a directory that is gone is fine.
/// Relative names work from the working directory of the shell.
#[cfg(unix)]
#[test]
fn test_privileged_steps_work_in_own_directory() {
    for shell in shells() {
        let scratch = scratch_for(shell);
        make_private_dir(&scratch.path("d"));
        std::fs::write(scratch.path("d/copy"), b"x").unwrap();
        assert_eq!(scratch.run(&link_command("d", "copy", "backup")), Some(0));
        assert_eq!(std::fs::read(scratch.path("backup")).unwrap(), b"x");
        let remove = remove_copy_and_dir_command("d", "copy");
        assert_eq!(scratch.run(&remove), Some(0), "{shell:?}");
        assert!(!scratch.path("d").exists() && scratch.path("backup").exists());
        assert_eq!(scratch.run(&remove), Some(0), "{shell:?}");
        // A directory whose copy was never created is removed too.
        make_private_dir(&scratch.path("d"));
        assert_eq!(scratch.run(&remove), Some(0), "{shell:?}");
        assert!(!scratch.path("d").exists(), "{shell:?}");
    }
}

/// Issue #2029: a symlink or a directory at the copy name inside an
/// otherwise matching directory is neither linked nor removed.
#[cfg(unix)]
#[test]
fn test_privileged_steps_refuse_a_copy_that_is_not_a_regular_file() {
    for symlink in [true, false] {
        let scratch = Scratch::new();
        make_private_dir(&scratch.path("d"));
        std::fs::write(scratch.path("victim"), b"x").unwrap();
        let entry = scratch.path("d/copy");
        if symlink {
            std::os::unix::fs::symlink(scratch.path("victim"), &entry).unwrap();
        } else {
            std::fs::create_dir(&entry).unwrap();
        }
        assert_ne!(scratch.run(&link_command("d", "copy", "backup")), Some(0));
        assert_ne!(
            scratch.run(&remove_copy_and_dir_command("d", "copy")),
            Some(0)
        );
        let kept = std::fs::symlink_metadata(&entry).is_ok();
        assert!(
            !scratch.path("backup").exists() && kept,
            "symlink: {symlink}"
        );
    }
}

/// Issue #2029: some versions of GNU `cp` empty the destination of
/// `--attributes-only`, so it must not run on a filled copy.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_keeps_the_content_with_a_truncating_cp() {
    let scratch = Scratch::new();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    scratch.stub(
        "cp",
        "#!/bin/sh\nfor p; do :; done\n: > \"$p\"\nexec /bin/cp \"$@\"\n",
    );
    assert_eq!(scratch.copy(&scratch.str("src"), 4), Some(0));
    assert_eq!(std::fs::read(scratch.path("d/copy")).unwrap(), b"data");
}

/// Issue #2029: a `cp` without `--attributes-only` (older GNU, other tools)
/// still backs up a source without an access control list.
#[cfg(unix)]
#[test]
fn test_privileged_copy_command_works_without_attributes_only() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    std::fs::set_permissions(scratch.path("src"), std::fs::Permissions::from_mode(0o751)).unwrap();
    scratch.stub("cp", "#!/bin/sh\nexit 1\n");
    assert_eq!(scratch.copy(&scratch.str("src"), 4), Some(0));
    let copy = std::fs::metadata(scratch.path("d/copy")).unwrap();
    assert_eq!(copy.permissions().mode() & 0o7777, 0o751);
    assert_eq!(std::fs::read(scratch.path("d/copy")).unwrap(), b"data");
}

/// Issue #2029: a source with an access control list is only accepted when
/// GNU `cp` carried the list over: a `cp` that fails, or another one that
/// reports success, fails the copy before any content is written.
#[cfg(target_os = "linux")]
#[test]
fn test_privileged_copy_command_refuses_an_acl_without_gnu_cp() {
    for (case, cp) in [
        ("no --attributes-only", "#!/bin/sh\nexit 1\n"),
        (
            "not GNU",
            "#!/bin/sh\ncase $1 in --version) echo 'cp (uutils coreutils) 0.1';; esac\n",
        ),
    ] {
        let scratch = Scratch::new();
        std::fs::write(scratch.path("src"), b"data").unwrap();
        if !set_named_user_acl(&scratch.path("src")) {
            eprintln!("skipped: no ACL support in the temporary directory");
            return;
        }
        scratch.stub("cp", cp);
        assert_eq!(
            scratch.copy(&scratch.str("src"), 4),
            Some(EXIT_ACL_NOT_KEPT),
            "{case}"
        );
        assert_eq!(
            std::fs::read(scratch.path("d/copy")).unwrap(),
            b"",
            "{case}"
        );
    }
}

/// Issue #2029: attributes are only changed through a `/proc` path that is the
/// file at the copy name.
#[cfg(target_os = "linux")]
#[test]
fn test_privileged_copy_command_refuses_a_descriptor_path_that_is_not_the_copy() {
    let scratch = Scratch::new();
    std::fs::write(scratch.path("src"), b"data").unwrap();
    let body = privileged_copy_body(Some(4)).replace("t=/proc/$$/fd/3", "t=/dev/null");
    assert!(body.contains("t=/dev/null"), "{body}");
    let code = scratch.run(&sh_command_with_data_args(
        &body,
        &[&scratch.str("d"), "copy", &scratch.str("src")],
    ));
    assert_eq!(code, Some(EXIT_PRIVATE_DIR_REPLACED));
    assert_eq!(std::fs::read(scratch.path("d/copy")).unwrap(), b"");
}
