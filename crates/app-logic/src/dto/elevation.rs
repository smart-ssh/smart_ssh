//! DTOs: elevation.

use serde::{Deserialize, Serialize};

/// Spec 0067, A3: Ergebnis von `sftp_elevation_enable`. Ein Fehlschlag ist
/// kein `Err`, sondern `failure` — das Frontend zeigt dazu eine
/// verständliche Erklärung samt kopierbarer sudoers-Zeile.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct ElevationResultDto {
    pub active: bool,
    pub target_user: String,
    /// Ermittelter bzw. konfigurierter Pfad, sofern bekannt.
    pub sftp_server_path: Option<String>,
    pub failure: Option<ElevationFailureDto>,
    /// Hinweis bei aktivem Kanal (Spec 0067, A3): `sftp-server` bzw. ein
    /// übergeordnetes Verzeichnis ist nicht sicher geschützt.
    pub warning: Option<ElevationWarningDto>,
    /// Issue #622: Operationen, die noch über den erhöhten Kanal laufen.
    /// Nicht leer nur, wenn `sftp_elevation_enable` (Nutzerwechsel) ohne
    /// Bestätigung aufgerufen wurde: nichts wurde geändert, der bisherige
    /// Kanal bleibt aktiv (`active`, `target_user` beschreiben ihn).
    #[serde(default)]
    pub running_operations: Vec<RunningOperationDto>,
    /// Issue #1192: `sftp-server` runs with `-l INFO -f AUTHPRIV`, so each
    /// file operation shows up in the server's auth log.
    #[serde(default)]
    pub server_logging: bool,
    /// Issue #1195: how sudo authenticated for the active channel
    /// (`"nopasswd"` | `"password"`, never the password); `None` when not
    /// active.
    #[serde(default)]
    pub sudo_auth: Option<&'static str>,
    /// Spec 0067, A3: the safety check of `sftp-server` did not clear this path
    /// and the channel was **not** opened. The caller must ask the user and may
    /// repeat the call with a consent (`UnsafeSftpServerConsentDto`) holding
    /// this path, `unsafe_sftp_server_auth` and `unsafe_sftp_server_kind`; the
    /// consent covers that one call and only a result that matches all three.
    #[serde(default)]
    pub unsafe_sftp_server_confirmation: Option<String>,
    /// How sudo would authenticate for that start (`"nopasswd"` |
    /// `"password"`); set together with `unsafe_sftp_server_confirmation`.
    #[serde(default)]
    pub unsafe_sftp_server_auth: Option<&'static str>,
    /// What the check reported (`"checkFailed"`: it could not be completed or
    /// read, the path is the checked binary | `"unsafeEntry"`: it found that
    /// entry unsafe); set together with `unsafe_sftp_server_confirmation`.
    #[serde(default)]
    pub unsafe_sftp_server_kind: Option<&'static str>,
}

/// Spec 0067, A3: the user's consent to start elevated file access with an
/// unsafe `sftp-server`, handed back from the confirmation result. Every field
/// is optional on the wire; a consent with a missing field is no consent
/// (fails closed) and asks again.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct UnsafeSftpServerConsentDto {
    /// `unsafe_sftp_server_confirmation` of the result the user saw.
    pub path: Option<String>,
    /// `unsafe_sftp_server_auth` of that result.
    pub sudo_auth: Option<String>,
    /// `unsafe_sftp_server_kind` of that result.
    pub kind: Option<String>,
}

/// Issue #622: eine laufende Operation des erhöhten Kanals — für den
/// Bestätigungsdialog vor dem Ausschalten/Umschalten.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct RunningOperationDto {
    pub id: String,
    /// `download` | `upload` | `delete` | `chmod`.
    pub kind: &'static str,
    pub path: String,
    pub bytes_done: Option<u64>,
    pub bytes_total: Option<u64>,
    pub files_done: Option<u64>,
    pub files_total: Option<u64>,
}

/// Issue #622: Ergebnis von `sftp_elevation_disable`. `disabled == false`
/// mit nicht leerer `running_operations` heißt: nichts geändert, der Nutzer
/// muss das Stoppen bestätigen.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct ElevationDisableDto {
    pub disabled: bool,
    pub running_operations: Vec<RunningOperationDto>,
}

/// Warnung zur Rechteerhöhung für die Oberfläche: Art und betroffener Pfad.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct ElevationWarningDto {
    pub kind: ElevationWarningKind,
    /// Der auffällige Eintrag (Datei oder Verzeichnis).
    pub path: String,
}

/// Art einer [`ElevationWarningDto`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum ElevationWarningKind {
    /// `sftp-server` was not cleared by the safety check: an entry is unsafe
    /// or the check itself failed (fail closed).
    SftpServerUnsafe,
}

/// Fehlschlag der Rechteerhöhung mit Art, optionaler sudoers-Zeile und Detail.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct ElevationFailureDto {
    pub kind: ElevationFailureKind,
    /// Zugeschnittene Zeile `<login> ALL=(<nutzer>) NOPASSWD: <pfad> -l INFO -f AUTHPRIV` —
    /// nur, wenn eine fehlende sudo-Regel die Ursache ist.
    pub sudoers_line: Option<String>,
    /// Technisches Detail (erste stderr-Zeile o. ä.), nur zur Anzeige.
    pub detail: Option<String>,
}

/// Why a privileged (elevated) operation could not be set up or run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum ElevationFailureKind {
    /// Lokaler Pseudo-Server o. ä. — kein erhöhter Modus möglich.
    Unsupported,
    InvalidUser,
    InvalidPath,
    SftpServerNotFound,
    /// Die Sicherheitsprüfung hat `sftp-server` nicht freigegeben: ein Eintrag
    /// gehört nicht root bzw. ist für Gruppe/andere beschreibbar, oder die
    /// Prüfung selbst scheiterte (fail closed); `detail` ist der Pfad.
    SftpServerUnsafe,
    PasswordRequired,
    /// Issue #1191: the stored sudo password was rejected by sudo.
    WrongSudoPassword,
    NotAllowed,
    RequireTty,
    SudoMissing,
    CheckFailed,
    StartFailed,
    /// Issue #1194: the server profile does not allow elevated rights, or
    /// (issue #2337) is set to "File transfer only".
    DisabledForServer,
}
