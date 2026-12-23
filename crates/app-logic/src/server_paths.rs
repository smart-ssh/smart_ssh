//! Normalisation of the two optional per-server path inputs (SFTP server
//! path override, Spec 0067; start directory, Spec 0102). Split out of
//! `dto` (Issue #868) because it is validation logic, not data mapping.

use ssh_manager_core::profiles::trim_credential_value;

use crate::error::{CommandResult, ResultCodeExt};

/// Spec 0067, A2: leerer Override = automatisch (`None`); sonst muss es ein
/// sicherer absoluter Pfad sein — er landet in einem `sudo`-Kommando und in
/// der angezeigten sudoers-Zeile.
///
/// Trimming goes through the shared [`trim_credential_value`] although the
/// path is no credential (Spec 0073, A3, §1). Unlike `str::trim` it also
/// strips invisible edge characters, so `"/usr/lib/sftp-server\u{200B}"` is
/// cleaned and accepted. The plausibility check runs after trimming, on
/// exactly the returned value; an invisible character *inside* the path
/// survives the trim and is still rejected by `is_plausible_sftp_server_path`,
/// so no character outside the allowed set reaches a `sudo` command.
pub fn normalize_sftp_server_path(input: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = input else {
        return Ok(None);
    };
    let trimmed = trim_credential_value(&raw);
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !ssh_manager_core::ssh::elevated::is_plausible_sftp_server_path(&trimmed) {
        let shown = crate::startup_error_messages::sanitize_text_for_display(&trimmed);
        return Err(format!(
            "Ungültiger sftp-server-Pfad „{shown}“ — erlaubt ist ein absoluter Pfad aus \
             Buchstaben, Ziffern und / . _ - +, der auf „sftp-server“ endet"
        ));
    }
    Ok(Some(trimmed))
}

/// Spec 0102: leer/fehlend = nicht gesetzt (`None`); sonst ein absoluter Pfad
/// oder `~/…`, Randleerraum entfernt (s.
/// [`ssh_manager_core::profiles::normalize_start_directory`]).
pub fn normalize_start_directory_input(input: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = input else {
        return Ok(None);
    };
    ssh_manager_core::profiles::normalize_start_directory(&raw).map_err(|err| {
        let shown = crate::startup_error_messages::sanitize_text_for_display(raw.trim());
        format!("Ungültiges Startverzeichnis „{shown}“ — {err}")
    })
}

#[cfg(test)]
mod tests_sftp_server_path;

#[cfg(test)]
mod tests_start_directory;

/// [`normalize_sftp_server_path`] for the command layer: a rejection carries
/// the stable code `SERVER_SFTP_PATH_INVALID`.
pub fn checked_sftp_server_path(input: Option<String>) -> CommandResult<Option<String>> {
    normalize_sftp_server_path(input).or_code("SERVER_SFTP_PATH_INVALID")
}

/// [`normalize_start_directory_input`] for the command layer: a rejection
/// carries the stable code `SERVER_START_DIRECTORY_INVALID`.
pub fn checked_start_directory(input: Option<String>) -> CommandResult<Option<String>> {
    normalize_start_directory_input(input).or_code("SERVER_START_DIRECTORY_INVALID")
}
