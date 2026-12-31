//! Issue #2110: the privileged creation of a file that did not exist when the
//! write was reviewed (Spec 0020, 4.3).

use ssh_manager_core::ssh::elevated::sh_command_with_data_args;
use ssh_manager_core::ssh::SshError;

use super::{privileged_exit_result, run_privileged};
use crate::orchestration::approval::ApprovedFileWrite;
use crate::session::Session;

/// Printed once the target was created by this command, so a failure after
/// it is a write error and not a name that was taken.
const CREATED_MARKER: &str = "smartssh-created";

/// The command line that creates `target` with the content of `source` and
/// fails if anything sits at that name; both paths travel as data
/// ([`sh_command_with_data_args`]). `set -C` makes the redirection create
/// exclusively (it does not follow a dangling link); the test before it keeps
/// the redirection from opening an existing pipe or device. `umask 022` gives
/// the mode 0644 of a new file.
fn create_command(source: &str, target: &str) -> String {
    let body = format!(
        "sudo -S sh -c 'umask 022; if [ -e \"$2\" ] || [ -h \"$2\" ]; then exit 1; fi; \
         set -C; {{ echo {CREATED_MARKER}; cat -- \"$1\" >&3; }} 3>\"$2\"' sh \"$1\" \"$2\""
    );
    sh_command_with_data_args(&body, &[source, target])
}

/// What became of [`create_via_sudo`].
pub(super) enum Created {
    Done,
    /// Something is at the name although the reviewed target was absent.
    Taken,
}

/// Creates `target` as root with the content of `source`, never over anything
/// at that name. A failure counts as [`Created::Taken`] only if the command
/// had not created the file and SFTP sees something at `target`; every other
/// failure is an error, which can leave a partial file behind.
pub(super) async fn create_via_sudo(
    approval: &ApprovedFileWrite,
    session: &Session,
    source: &str,
    target: &str,
    password: &secrecy::SecretString,
) -> Result<Created, SshError> {
    let command = create_command(source, target);
    let output = run_privileged(approval, session, &command, password).await?;
    let Err(error) = privileged_exit_result(&output) else {
        return Ok(Created::Done);
    };
    if String::from_utf8_lossy(&output.stdout).contains(CREATED_MARKER) {
        return Err(error);
    }
    let mut guard = session.lock_sftp().await;
    match guard.sftp_or_err()?.lstat(target).await {
        Ok(_) => Ok(Created::Taken),
        Err(_) => Err(error),
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use uuid::Uuid;

    /// Runs the real command line with a stand-in `sudo` that drops `-S`.
    fn run(dir: &std::path::Path, source: &str, target: &str) -> std::process::Output {
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let sudo = bin.join("sudo");
        std::fs::write(&sudo, "#!/bin/sh\nshift\nexec \"$@\"\n").unwrap();
        std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(create_command(source, target))
            .current_dir(dir)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .output()
            .unwrap()
    }

    #[test]
    fn test_create_command_creates_only_a_free_name() {
        let dir = std::env::temp_dir().join(format!("smartssh-2110-{}", Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::write(dir.join("source"), "new").unwrap();
        std::fs::write(dir.join("existing"), "old").unwrap();
        symlink(dir.join("nowhere"), dir.join("dangling")).unwrap();
        symlink(dir.join("existing"), dir.join("link")).unwrap();

        let created = run(&dir, "source", "it's new");
        assert!(created.status.success(), "{created:?}");
        assert_eq!(std::fs::read(dir.join("it's new")).unwrap(), b"new");
        let mode = std::fs::metadata(dir.join("it's new"))
            .unwrap()
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o644);

        for taken in ["existing", "dangling", "link", "folder"] {
            let refused = run(&dir, "source", taken);
            assert!(!refused.status.success(), "{taken}");
            assert!(
                !String::from_utf8_lossy(&refused.stdout).contains(CREATED_MARKER),
                "{taken}"
            );
        }
        assert_eq!(std::fs::read(dir.join("existing")).unwrap(), b"old");
        assert!(!dir.join("nowhere").exists());
        assert!(std::fs::read_dir(dir.join("folder"))
            .unwrap()
            .next()
            .is_none());

        // A failure after the file was created carries the marker.
        let failed = run(&dir, "missing source", "partial");
        assert!(!failed.status.success());
        assert!(String::from_utf8_lossy(&failed.stdout).contains(CREATED_MARKER));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The exclusivity does not rest on the test in front of it: `set -C`
    /// alone refuses an existing file and a dangling link.
    #[test]
    fn test_noclobber_redirection_refuses_without_the_test() {
        let dir = std::env::temp_dir().join(format!("smartssh-2110-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("existing"), "old").unwrap();
        symlink(dir.join("nowhere"), dir.join("dangling")).unwrap();
        for taken in ["existing", "dangling"] {
            let status = std::process::Command::new("/bin/sh")
                .args(["-c", "set -C; { echo x >&3; } 3>\"$1\"", "sh", taken])
                .current_dir(&dir)
                .status()
                .unwrap();
            assert!(!status.success(), "{taken}");
        }
        assert_eq!(std::fs::read(dir.join("existing")).unwrap(), b"old");
        assert!(!dir.join("nowhere").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
