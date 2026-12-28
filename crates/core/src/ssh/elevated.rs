//! Spec 0067, Teil A: reine Logik für den Dateibrowser mit erhöhten Rechten.
//! Der SFTP-Server wird per `sudo -n <sftp-server>` über einen Exec-Kanal
//! gestartet (Weg A, wie WinSCP). Passwortloses sudo, oder (Issue #1191) mit
//! dem gespeicherten sudo-Passwort über einen Prompt-Marker. Hier nur Kommando-Bau, Pfad-/Nutzer-Validierung und
//! Auswertung der Probe-Ausgaben; die Kanal-Erzeugung lebt im Transport.

use super::CommandOutput;

/// Ziel-Nutzer, wenn keiner angegeben ist.
pub const DEFAULT_ELEVATION_USER: &str = "root";

/// Übliche Orte von `sftp-server` je Distribution — geprüft in dieser
/// Reihenfolge, nachdem ein `Subsystem sftp`-Eintrag aus `sshd_config`
/// (falls absolut und ausführbar) Vorrang hatte.
pub const KNOWN_SFTP_SERVER_PATHS: &[&str] = &[
    "/usr/lib/openssh/sftp-server",
    "/usr/libexec/openssh/sftp-server",
    "/usr/lib/ssh/sftp-server",
    "/usr/libexec/sftp-server",
    "/usr/lib/sftp-server",
    "/usr/libexec/ssh/sftp-server",
    "/usr/lib64/ssh/sftp-server",
    "/usr/local/libexec/sftp-server",
];

/// Absoluter Pfad aus einem eng begrenzten Zeichensatz. Der Pfad landet
/// ungequotet in einem Shell-Kommando (`sudo -n <pfad>`) und in der
/// sudoers-Zeile — alles außerhalb dieses Zeichensatzes wird abgelehnt statt
/// escapet.
pub fn is_safe_absolute_path(path: &str) -> bool {
    path.starts_with('/')
        && path.len() <= 4096
        && !path.contains("..")
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+'))
}

/// Sicherer absoluter Pfad, dessen Dateiname `sftp-server` ist — schützt
/// davor, per Override z. B. `/bin/sh` mit sudo zu starten (und dafür eine
/// NOPASSWD-Regel angezeigt zu bekommen).
pub fn is_plausible_sftp_server_path(path: &str) -> bool {
    is_safe_absolute_path(path) && path.rsplit('/').next() == Some("sftp-server")
}

/// POSIX-übliche Nutzernamen (`[a-z_][a-z0-9_-]*`, max. 32 Zeichen).
pub fn is_valid_target_user(user: &str) -> bool {
    let mut chars = user.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    user.len() <= 32
        && (first.is_ascii_lowercase() || first == '_')
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Quotet `s` in einfache Anführungszeichen so, dass POSIX-`sh`, bash, zsh,
/// csh/tcsh und fish genau `s` als ein Wort lesen. Innerhalb der
/// Anführungszeichen steht nie ein `\`, `'` oder `!`: fish liest dort `\\`
/// und `\'` als Escape, csh/tcsh ersetzen `!` auch dort (History). Diese
/// drei Zeichen stehen deshalb außerhalb, mit `\` maskiert (`'\''`,
/// `'\\'`, `'\!'`), was alle diese Shells gleich lesen.
///
/// Steuerzeichen (z. B. Zeilenumbruch) liest csh/tcsh nicht in
/// Anführungszeichen; ein Wert, der durch eine unbekannte Login-Shell geht,
/// muss sie vorher ablehnen. Für Nutzerdaten, die Steuerzeichen enthalten
/// dürfen (Pfade), gibt es `sh_command_with_data_args` als Alternative.
pub fn shell_single_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        match c {
            '\'' => out.push_str(r"'\''"),
            '\\' => out.push_str(r"'\\'"),
            '!' => out.push_str(r"'\!'"),
            _ => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// The fixed part of [`sh_command_with_data_args`] that follows the body:
/// decodes every positional argument (bytes as three octal digits each, one
/// `sed` pass plus one `printf %b`, so the time is linear in the length) and
/// calls `smart_ssh_run` with the decoded values. An `x` is appended inside
/// the command substitution and cut off again, so trailing newlines survive.
/// `LC_ALL=C` makes that cut byte-wise: in a multibyte locale the shell could
/// read `x` as the trail byte of a character and strip a different tail.
const DATA_ARGS_DECODER: &str = r#"LC_ALL=C; export LC_ALL; n=$#; while [ "$n" -gt 0 ]; do e=$(printf %s "$1" | sed 's/.../\\0&/g'); v=$(printf '%b' "$e"; printf x); set -- "$@" "${v%x}"; shift; n=$((n-1)); done; smart_ssh_run "$@""#;

/// Octal digits of every byte of `s`, three per byte (the form
/// [`DATA_ARGS_DECODER`] reads).
fn encode_data_arg(s: &str) -> String {
    s.bytes().map(|b| format!("{b:03o}")).collect()
}

/// A command line for the SSH exec channel that runs the POSIX `body` under
/// `/bin/sh -c` with `args` as `"$1"`, `"$2"`, …, so no part of an argument
/// reaches the login shell of the account (csh/tcsh/fish treat `!`, newlines
/// and more specially even inside quotes). The line contains only the fixed
/// script and the arguments as octal digits; `/bin/sh` decodes them into
/// the exact bytes. `body` must be fixed text: it is quoted for the login
/// shell like any other word, never built from user input. Arguments must
/// not contain a NUL byte (a path cannot) and the body must not end the
/// shell with `exit`: it runs as the function `smart_ssh_run`.
pub fn sh_command_with_data_args(body: &str, args: &[&str]) -> String {
    let script = format!("smart_ssh_run() {{ {body}; }}; {DATA_ARGS_DECODER}");
    let mut line = format!("/bin/sh -c {} sh", shell_single_quote(&script));
    for arg in args {
        line.push(' ');
        if arg.is_empty() {
            line.push_str("''");
        } else {
            line.push_str(&encode_data_arg(arg));
        }
    }
    line
}

/// Probe-Kommando zur Pfad-Erkennung: [`posix_sftp_server_probe`] unter
/// `/bin/sh -c`, damit es unabhängig von der Login-Shell (csh/tcsh/fish)
/// läuft. Ausgabe und Exit-Codes wie dort.
pub fn sftp_server_probe_command() -> String {
    format!(
        "/bin/sh -c {}",
        shell_single_quote(&posix_sftp_server_probe())
    )
}

/// Der Probe-Text in POSIX-sh-Syntax: gibt den ersten ausführbaren Pfad aus
/// (erst `sshd_config`, dann [`KNOWN_SFTP_SERVER_PATHS`]), Exit 3 wenn keiner.
pub fn posix_sftp_server_probe() -> String {
    let mut cmd = String::from(
        "p=$(awk '$1==\"Subsystem\" && $2==\"sftp\" {print $3; exit}' /etc/ssh/sshd_config 2>/dev/null); \
         case \"$p\" in /*) if [ -x \"$p\" ]; then echo \"$p\"; exit 0; fi;; esac; for p in",
    );
    for path in KNOWN_SFTP_SERVER_PATHS {
        cmd.push(' ');
        cmd.push_str(path);
    }
    cmd.push_str("; do if [ -x \"$p\" ]; then echo \"$p\"; exit 0; fi; done; exit 3");
    cmd
}

/// Liest das Ergebnis von [`sftp_server_probe_command`]. `None`, wenn kein
/// Pfad gefunden wurde oder die Ausgabe kein sicherer absoluter Pfad ist
/// (die Ausgabe stammt vom Server und wird deshalb validiert).
pub fn parse_sftp_server_probe(output: &CommandOutput) -> Option<String> {
    if output.exit_code != Some(0) {
        return None;
    }
    let first_line = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    is_plausible_sftp_server_path(&first_line).then_some(first_line)
}

/// Ergebnis der Eigentümer-/Rechte-Prüfung von `sftp-server` (Spec 0067, A3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SftpServerSafety {
    /// Datei und jedes übergeordnete Verzeichnis gehören root und sind weder
    /// für die Gruppe noch für andere beschreibbar.
    Safe,
    /// Mindestens ein Eintrag ist unsicher; `path` ist der erste auffällige
    /// Eintrag, den die Prüfung gemeldet hat. Bei einer unbrauchbaren Meldung
    /// ist es deren escapete Form oder leer.
    Unsafe { path: String },
    /// Die Prüfung selbst lieferte kein verwertbares Ergebnis (Fehler,
    /// Exit ≠ 0, unlesbare Ausgabe) — fail closed wie `Unsafe`, aber eine
    /// andere Aussage: `path` ist hier der geprüfte Pfad, nicht ein
    /// gemeldeter Eintrag. Wer eine Zustimmung bindet, muss beide
    /// unterscheiden.
    CheckFailed { path: String },
}

/// Probe-Kommando: [`posix_sftp_server_safety_probe`] unter `/bin/sh -c`.
/// `None`, wenn `path` kein plausibler `sftp-server`-Pfad ist (er landet im
/// Kommando).
pub fn sftp_server_safety_probe_command(path: &str) -> Option<String> {
    is_plausible_sftp_server_path(path).then(|| {
        format!(
            "/bin/sh -c {}",
            shell_single_quote(&posix_sftp_server_safety_probe(path))
        )
    })
}

/// Der Prüf-Text in POSIX-sh-Syntax (kein GNU-`stat`): löst den Pfad
/// Komponente für Komponente auf (`readlink`, höchstens 20 Links). Jeden
/// dabei durchlaufenen Symlink prüft er selbst (ohne ihn zu verfolgen) und
/// das Verzeichnis, das ihn enthält, samt allen Eltern bis `/`; am Ende
/// folgen Datei und alle Elternverzeichnisse. Geprüft wird jeweils mit
/// `find -prune`: root gehört der Eintrag und weder Gruppe noch andere dürfen
/// schreiben. Bei einem Symlink zählt nur der Eigentümer: seine Rechtebits
/// sind (Linux: immer `rwxrwxrwx`) ohne Bedeutung, ob ihn jemand ersetzen
/// kann, entscheidet das Verzeichnis, das ihn enthält. Ausgabe `SAFE` oder `UNSAFE <erster auffälliger Pfad>` (Link
/// bzw. Verzeichnis, nicht der Ziel-Pfad des Links); jeder Fehler endet mit
/// Exit 4 (und damit als unsicher).
pub fn posix_sftp_server_safety_probe(path: &str) -> String {
    safety_probe_script(path, "0", None)
}

/// Wie [`posix_sftp_server_safety_probe`], aber mit wählbarer Nutzer-ID für
/// „gehört root“ und optionalem Verzeichnis, an dem der Aufstieg endet (es
/// wird nicht mehr geprüft). Produktiv gilt immer `0` und kein Stopp; die
/// Parameter erlauben Tests ohne root-Rechte.
fn safety_probe_script(path: &str, owner_uid: &str, stop: Option<&str>) -> String {
    let stop_check = stop.map_or_else(String::new, |s| {
        format!("[ \"$e\" = {} ] && return 0; ", shell_single_quote(s))
    });
    format!(
        concat!(
            "chk() {{ o=$(find \"$1\" -prune \\( ! -user {uid} -o -perm -g+w -o -perm -o+w \\) -print) || exit 4; ",
            "if [ -n \"$o\" ]; then echo \"UNSAFE $1\"; exit 0; fi; }}; ",
            "chklink() {{ o=$(find \"$1\" -prune ! -user {uid} -print) || exit 4; ",
            "if [ -n \"$o\" ]; then echo \"UNSAFE $1\"; exit 0; fi; }}; ",
            "chkdir() {{ e=$1; while :; do {stop}chk \"$e\"; [ \"$e\" = / ] && return 0; e=$(dirname \"$e\"); done; }}; ",
            "cur=/; rest={path}; n=0; ",
            "while [ -n \"$rest\" ]; do ",
            "c=${{rest%%/*}}; case \"$rest\" in */*) rest=${{rest#*/}};; *) rest=;; esac; ",
            "case \"$c\" in ''|.) continue;; ..) cur=$(dirname \"$cur\"); continue;; esac; ",
            "next=${{cur%/}}/$c; ",
            "if [ -L \"$next\" ]; then ",
            "n=$((n+1)); [ \"$n\" -gt 20 ] && exit 4; ",
            "chklink \"$next\"; chkdir \"$cur\"; ",
            "t=$(readlink \"$next\") || exit 4; ",
            "case \"$t\" in /*) cur=/; rest=${{t#/}}/$rest;; *) rest=$t/$rest;; esac; ",
            "else cur=$next; fi; done; ",
            "chkdir \"$cur\"; echo SAFE"
        ),
        uid = owner_uid,
        stop = stop_check,
        path = shell_single_quote(path),
    )
}

/// Liest das Ergebnis von [`sftp_server_safety_probe_command`]. Nur bei Exit 0
/// zählt eine Zeile (nach `trim` der verlustbehaftet dekodierten Ausgabe), die
/// genau `UNSAFE` ist oder mit `UNSAFE ` beginnt, als unsicherer Eintrag — auch
/// neben anderen Zeilen: fail closed. `path` ist dann der gemeldete Pfad, ein
/// gültiger unverändert, sonst in escaped Form ([`str::escape_default`], ohne
/// Steuerzeichen; nicht eindeutig umkehrbar, da Dekodierung und `trim` vorher
/// Information verlieren), damit eine Zustimmung an genau diese Meldung
/// gebunden bleibt und nie mit einer gescheiterten Prüfung zusammenfällt.
/// Sonst ist alles außer Exit 0 mit genau `SAFE` `CheckFailed` für
/// `checked_path`.
pub fn parse_sftp_server_safety_probe(
    output: &CommandOutput,
    checked_path: &str,
) -> SftpServerSafety {
    let failed = || SftpServerSafety::CheckFailed {
        path: checked_path.to_string(),
    };
    if output.exit_code != Some(0) {
        return failed();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let reported = lines.iter().find_map(|l| {
        (*l == "UNSAFE")
            .then_some("")
            .or_else(|| l.strip_prefix("UNSAFE "))
    });
    if let Some(p) = reported {
        let path = if is_safe_absolute_path(p) {
            p.to_string()
        } else {
            p.escape_default().to_string()
        };
        return SftpServerSafety::Unsafe { path };
    }
    match lines.as_slice() {
        ["SAFE"] => SftpServerSafety::Safe,
        _ => failed(),
    }
}

/// `-u <nutzer>` nur, wenn nicht root — die Standard-sudoers-Regel für root
/// braucht kein `-u`, und `sudo -n <pfad>` ist die in der Spec genannte Form.
fn user_args(user: &str) -> String {
    if user == DEFAULT_ELEVATION_USER {
        String::new()
    } else {
        format!(" -u {user}")
    }
}

/// Fehler beim Bau der Kommandos: Pfad oder Nutzer außerhalb des erlaubten
/// Zeichensatzes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElevationInputError {
    InvalidPath,
    InvalidUser,
    InvalidMarker,
}

fn validate(path: &str, user: &str) -> Result<(), ElevationInputError> {
    if !is_plausible_sftp_server_path(path) {
        return Err(ElevationInputError::InvalidPath);
    }
    if !is_valid_target_user(user) {
        return Err(ElevationInputError::InvalidUser);
    }
    Ok(())
}

/// Issue #1192: fixed logging arguments of `sftp-server` (never user input):
/// each request goes to the server's auth log. The sudoers rule allows
/// `sftp-server` only with exactly these arguments or none.
pub const SFTP_SERVER_LOG_ARGS: &str = "-l INFO -f AUTHPRIV";

fn log_args(logging: bool) -> String {
    if logging {
        format!(" {SFTP_SERVER_LOG_ARGS}")
    } else {
        String::new()
    }
}

/// `sudo -n [-u <nutzer>] -l <pfad> [-l INFO -f AUTHPRIV]`: prüft ohne
/// Passwort, ob genau dieser Befehl (mit `logging`: samt Logging-Argumenten,
/// Issue #1192) erlaubt ist (Spec 0067, A3). `LC_ALL=C`, damit die Fehlertexte für
/// [`classify_sudo_check`] englisch und damit erkennbar sind.
pub fn sudo_check_command(
    path: &str,
    user: &str,
    logging: bool,
) -> Result<String, ElevationInputError> {
    validate(path, user)?;
    // `env` statt `VAR=… cmd`: funktioniert auch, wenn die Login-Shell kein
    // POSIX-sh ist (csh/tcsh/fish).
    Ok(format!(
        "env LC_ALL=C sudo -n{} -l {path}{}",
        user_args(user),
        log_args(logging)
    ))
}

/// Das Exec-Kommando für den erhöhten SFTP-Kanal: `sudo -n [-u <nutzer>]
/// <pfad> [-l INFO -f AUTHPRIV]`. `-n`: verlangt sudo ein Passwort, scheitert
/// es sofort.
pub fn elevated_sftp_command(
    path: &str,
    user: &str,
    logging: bool,
) -> Result<String, ElevationInputError> {
    validate(path, user)?;
    Ok(format!(
        "sudo -n{} {path}{}",
        user_args(user),
        log_args(logging)
    ))
}

/// Issue #1191: prefix of the random prompt marker of the password path.
const SUDO_MARKER_PREFIX: &str = "smart-ssh-sudo-";

/// A fresh random prompt marker, `smart-ssh-sudo-<16 hex chars>:`, one per
/// activation. sudo prints it as its password prompt (`-p`); the password is
/// only written when the marker is the whole last line of stderr.
pub fn new_sudo_prompt_marker() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("{SUDO_MARKER_PREFIX}{}:", &id[..16])
}

/// A fresh random marker that a command prints on stdout once sudo has
/// checked the credentials (Spec 0018, section 5); different from the prompt
/// marker so the two never match each other.
pub fn new_sudo_done_marker() -> String {
    new_sudo_prompt_marker().replacen("smart-ssh-sudo-", "smart-ssh-sudo-done-", 1)
}

/// A fresh random marker that the shell started **under** sudo prints first
/// on stdout. Its absence on a failed command means sudo itself refused (or
/// asked for a password it did not get) and nothing of the command ran; it
/// differs from both sudo markers so the three never match each other.
pub fn new_command_started_marker() -> String {
    new_sudo_prompt_marker().replacen("smart-ssh-sudo-", "smart-ssh-started-", 1)
}

/// A marker is safe for the unquoted `-p '<marker>'` argument: only letters,
/// digits, `-` and a trailing `:` (no `%`, which sudo expands in prompts).
pub fn is_valid_sudo_prompt_marker(marker: &str) -> bool {
    marker.starts_with(SUDO_MARKER_PREFIX)
        && marker.ends_with(':')
        && marker.len() <= 64
        && marker[..marker.len() - 1]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Issue #1191: exec command of the password path: `sudo -S -k -p '<marker>'
/// [-u <user>] <path>`. `-S` reads the password from stdin, `-k` ignores a
/// cached timestamp so a prompt is expected. The password is never part of
/// the command text.
pub fn elevated_sftp_password_command(
    path: &str,
    user: &str,
    marker: &str,
    logging: bool,
) -> Result<String, ElevationInputError> {
    validate(path, user)?;
    if !is_valid_sudo_prompt_marker(marker) {
        return Err(ElevationInputError::InvalidMarker);
    }
    Ok(format!(
        "sudo -S -k -p {}{} {path}{}",
        shell_single_quote(marker),
        user_args(user),
        log_args(logging)
    ))
}

/// Die zugeschnittene sudoers-Zeile zum Kopieren (Spec 0067, A3). Das
/// Logging-Argumente (Issue #1192) erlauben `sftp-server` nur mit genau
/// diesen Argumenten — so startet die App ihn. `None`, wenn der Login Zeichen enthält, die in
/// sudoers eine Sonderbedeutung hätten (dann lieber keine Zeile als eine
/// falsche).
pub fn sudoers_line(login: &str, path: &str, user: &str) -> Option<String> {
    let login_ok = !login.is_empty()
        && login
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    login_ok.then(|| format!("{login} ALL=({user}) NOPASSWD: {path} {SFTP_SERVER_LOG_ARGS}"))
}

/// Ergebnis der Voraussetzungs-Prüfung (`sudo -n -l <pfad>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SudoCheck {
    Allowed,
    /// sudo verlangt ein Passwort — es gibt keine passende NOPASSWD-Regel.
    PasswordRequired,
    /// sudo läuft, aber dieser Befehl ist für den Login nicht erlaubt.
    NotAllowed,
    /// `requiretty` in sudoers: sudo verweigert ohne Terminal.
    RequireTty,
    /// sudo ist auf dem Server nicht installiert.
    SudoMissing,
    /// Unbekannter Fehler — erste stderr-Zeile, gekürzt. Nur für die
    /// Anzeige im Browser, nie für den Chat/KI-Kontext.
    Failed(String),
}

/// Maps the output of the sudo probe command to a [`SudoCheck`] result.
pub fn classify_sudo_check(output: &CommandOutput) -> SudoCheck {
    let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
    if stderr.contains("must have a tty") || stderr.contains("requiretty") {
        return SudoCheck::RequireTty;
    }
    if output.exit_code == Some(127)
        || stderr.contains("sudo: not found")
        || stderr.contains("sudo: command not found")
    {
        return SudoCheck::SudoMissing;
    }
    if stderr.contains("password is required") {
        return SudoCheck::PasswordRequired;
    }
    if stderr.contains("not allowed") || stderr.contains("may not run") {
        return SudoCheck::NotAllowed;
    }
    if output.exit_code == Some(0) {
        return SudoCheck::Allowed;
    }
    // Exit != 0 ohne erkennbaren Grund: `sudo -l <befehl>` meldet "nicht
    // erlaubt" je nach Version auch nur per Exit-Code.
    let first_line = String::from_utf8_lossy(&output.stderr)
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .chars()
        .take(200)
        .collect::<String>();
    if first_line.is_empty() {
        SudoCheck::NotAllowed
    } else {
        SudoCheck::Failed(first_line)
    }
}

#[cfg(test)]
mod tests;
