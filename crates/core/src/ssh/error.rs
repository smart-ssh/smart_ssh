use std::fmt;

use crate::profiles::SECRET_STORE_FAILED;

/// Welches Secret ein [`SshError::CredentialStoreFailed`] betrifft (Spec
/// 0098, A5). Eine Variante je `credentials.get(...)`-Aufruf in
/// [`super::resolve_auth`].
///
/// **Ein Enum und kein `&str`**, damit die erlaubten Angaben aus A5 („die
/// Art des Secrets, feste Texte und die Hop-Angabe") an der Signatur
/// ablesbar sind: In diese Variante lässt sich kein freier Text und damit
/// auch nicht die Nutzlast der Bibliothek einsetzen. Eine Umgehung wäre kein
/// Versehen mehr, sondern eine neue Variante.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    Password,
    PrivateKey,
    Passphrase,
    Certificate,
    CertificateKey,
}

impl SecretKind {
    /// Die Benennung, die schon vor Spec 0098 in der Meldung stand — wörtlich
    /// dieselben Wörter wie in den `format!("Passwort: {e}")`-Zeilen von
    /// [`super::resolve_auth`], damit die `NotFound`-Meldungen (die
    /// unverändert bleiben, A4 letzter Satz) Zeichen für Zeichen gleich
    /// aussehen.
    pub fn label(&self) -> &'static str {
        match self {
            SecretKind::Password => "Passwort",
            SecretKind::PrivateKey => "Private Key",
            SecretKind::Passphrase => "Passphrase",
            SecretKind::Certificate => "Zertifikat",
            SecretKind::CertificateKey => "Key",
        }
    }
}

/// Welcher Hop einer Verbindungskette gemeint ist (Spec 0076, A-8).
///
/// Strukturiert statt als vorangestellter Text, weil
/// [`SshError::CredentialStoreFailed`] keinen freien Meldungstext hat, in den
/// sich ein Präfix schreiben ließe (A5). Benutzername, Host und Port sind
/// keine Geheimnisse; Schlüsselmaterial kommt hier nicht vorbei (Spec 0076,
/// 5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HopLabel {
    pub username: String,
    pub host: String,
    pub port: u16,
}

impl fmt::Display for HopLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}:{}", self.username, self.host, self.port)
    }
}

/// Which negotiation list had no common algorithm (Issue #1173).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlgorithmKind {
    KeyExchange,
    HostKey,
    Cipher,
    Mac,
}

impl fmt::Display for AlgorithmKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AlgorithmKind::KeyExchange => "key exchange",
            AlgorithmKind::HostKey => "host key",
            AlgorithmKind::Cipher => "cipher",
            AlgorithmKind::Mac => "MAC",
        })
    }
}

/// Fehler rund um Aufbau und Nutzung einer SSH-Verbindung (Spec 0005,
/// Abschnitt 7).
#[derive(Debug, Clone, PartialEq)]
pub enum SshError {
    ConnectionFailed(String),
    AuthenticationFailed,
    /// Issue #1184: login failed because the server wants a method the
    /// client could not supply (no prompter, or the prompt was cancelled).
    /// Same code as [`SshError::AuthenticationFailed`] (the user-facing
    /// text is the same); the message names the server's methods.
    AuthenticationMethodRequired {
        methods: Vec<String>,
    },
    HostKeyRejected,
    ChannelError(String),
    /// Issue #1846: the server gave a definitive "no" to the `sftp`
    /// subsystem — it refused the request, or accepted it and ended the
    /// channel before the SFTP version reply. Unlike a timeout or a lost
    /// connection, asking again will not help. Same code and text as
    /// [`SshError::ChannelError`]; own variant so the app layer can tell
    /// without reading the text.
    SftpUnavailable(String),
    /// Issue #1665: the server refused the shell request (e.g. a
    /// `ForceCommand`/restricted account that allows no interactive shell).
    /// Issue #1666: also a refused PTY request (`PermitTTY no`).
    ShellUnavailable(String),
    /// Issue #1665: the server refused the exec request.
    ExecUnavailable(String),
    /// Issue #2010: the server refused to open the channel for an exec
    /// request (e.g. its session limit), so no command ran. Same code and
    /// text as [`SshError::ChannelError`], so every caller reports it as
    /// before; own variant so the elevated recursive command can tell
    /// "nothing ran" without reading the text.
    ExecChannelRefused(String),
    /// Issue #1953: the server answered an SFTP request with "no such file"
    /// (`SSH_FX_NO_SUCH_FILE`; also a missing parent folder). Same code and
    /// text as [`SshError::ChannelError`], so every caller reports it as
    /// before; own variant so a caller can tell "nothing is there" from any
    /// other failure (a plain I/O error is `SSH_FX_FAILURE`) without reading
    /// the text.
    SftpNoSuchFile(String),
    /// Issue #2270: the server answered the open of a file for writing with a
    /// refusal, so the open created and emptied nothing. Same code and text as
    /// [`SshError::ChannelError`]; own variant so a caller can tell it from a
    /// request that got no answer.
    SftpRefused(String),
    /// Issue #2270: an open of a file for writing whose request never left
    /// the app, so nothing on the server changed. Code and text are those of
    /// `cause`.
    SftpNotSent(Box<SshError>),
    Timeout,
    JumpHostCycle,
    CredentialResolutionFailed(String),
    /// Spec 0020, Abschnitt 4.3: fehlende Rechte bei einem SFTP-Datei-
    /// zugriff — eigene Variante statt in `ChannelError` verpackt, damit die
    /// App-Ebene zuverlässig danach unterscheiden kann (Sudo-Rechte-
    /// Fallback für `WriteRemoteFile`), ohne den Fehlertext parsen zu
    /// müssen.
    SftpPermissionDenied(String),
    /// Spec 0069, Teil A3: der Server hat die TCP-Verbindung aktiv
    /// abgelehnt (`io::ErrorKind::ConnectionRefused`) — Port zu oder kein
    /// SSH-Dienst dort.
    ConnectionRefused(String),
    /// Spec 0069, Teil A3: der Hostname ließ sich nicht auflösen (nur beim
    /// ersten Hop). Gemäß Issue #51 (ADR 0110) erkennt das `ssh_transport`
    /// das direkt an seinem eigenen DNS-Schritt; die nachträgliche Diagnose
    /// bleibt für `ConnectionFailed` bestehen.
    HostNotFound(String),
    /// Spec 0069, Teil A3: `io::ErrorKind::HostUnreachable`/
    /// `NetworkUnreachable` — keine Route zum Ziel (z. B. fehlendes VPN).
    HostUnreachable(String),
    /// Spec 0069, Teil A3: die Verbindung wurde während des Aufbaus beendet
    /// (`ConnectionReset`/`ConnectionAborted`/`UnexpectedEof`, oder
    /// `russh::Error::Disconnect`) — z. B. ein Nicht-SSH-Dienst auf dem
    /// Port, oder ein Server, der zu viele Versuche abwehrt.
    ConnectionClosed(String),
    /// Spec 0069, Teil A3 (Issue #96): eine bereits **aufgebaute** Sitzung
    /// hat die Verbindung verloren — dieselben Ursachen wie
    /// [`Self::ConnectionClosed`] (`ConnectionReset`/`ConnectionAborted`/
    /// `UnexpectedEof`, `russh::Error::Disconnect`), aber bei einer
    /// Operation auf der laufenden Sitzung (Kommando, Shell, SFTP,
    /// Trennen). Eigene Variante, weil der Text von
    /// [`Self::ConnectionClosed`] vom Aufbau spricht und den Nutzer dann zum
    /// Port und SSH-Dienst schickt, obwohl die Sitzung schon lief.
    SessionClosed(String),
    /// Issue #570: Beim Anlegen einer Datei oder eines Ordners im
    /// Dateibrowser existiert der Zielname schon. Eigene Variante, damit die
    /// Oberfläche „Name existiert bereits" zeigen kann, ohne den Text zu
    /// lesen.
    SftpAlreadyExists(String),
    /// Spec 0054, part 3: a recursive delete/chmod/chown stopped because a
    /// path in the selected folder no longer leads to the same place (a
    /// folder on its way was replaced, e.g. by a link). Own variant so the
    /// file browser can say so instead of showing a generic channel error.
    SftpTreeChanged(String),
    /// Issue #1738: the backup before a file write was aborted because the
    /// file is larger than its reported size (a special file such as one
    /// under `/proc`, or one that is still growing). Own variant with its
    /// own code so that the chat card can say so (only `SftpPermissionDenied`
    /// starts the sudo fallback); the file was not changed.
    SftpBackupSizeMismatch(String),
    /// Issue #2365: `cause` happened and removing a privileged temporary
    /// copy failed too, so the entries in `paths` may still be on the server.
    /// The code is that of `cause`; the paths travel as a structured value so
    /// that the UI names them in its translated text.
    LeftoverOnServer {
        cause: Box<SshError>,
        paths: Vec<String>,
    },
    /// Issue #1790: the backup before a file write was aborted because the
    /// file changed while it was being copied (its content differs when read
    /// again, or its size or modification time differ afterwards; mode and
    /// owner are compared only with a held handle), or the attributes could
    /// not be checked after the copy because of a permission error. Own
    /// variant with its own code, so that the chat card names the cause and
    /// the sudo fallback does not start; the file was not written.
    SftpBackupChanged(String),
    /// Spec 0098, A4: Das Lesen eines Secrets aus dem `CredentialStore`
    /// ist mit [`crate::profiles::CredentialError::Backend`] gescheitert —
    /// der Secret-Speicher hat nicht geantwortet oder abgelehnt. Eigene
    /// Variante statt in [`Self::CredentialResolutionFailed`] verpackt, aus
    /// zwei Gründen:
    ///
    /// 1. **Der Aufrufer muss unterscheiden können** (A4), ohne den
    ///    Fehlertext zu lesen — dasselbe Argument wie bei
    ///    [`Self::SftpPermissionDenied`]. Spec 0101 A9.1: `core` entscheidet
    ///    den Code endgültig
    ///    ([`crate::profiles::SECRET_STORE_FAILED`]): Er hängt nicht
    ///    am Zustand des Schlüsselbunds, weil der Speicher hinter dieser
    ///    Variante die verschlüsselte Datenbank ist.
    /// 2. **Die Variante trägt keinen freien Text** (A5). Die Nutzlast der
    ///    Bibliothek bleibt dort liegen, wo sie entsteht
    ///    ([`super::resolve_auth`]); hierher kommt nur, welches Secret es war
    ///    und — sobald `ssh-transport` sie setzt — welcher Hop.
    ///
    /// Ein fehlender Eintrag (`NotFound`) führt **nicht** hierher: Er bleibt
    /// [`Self::CredentialResolutionFailed`], weil „kein Eintrag" eine
    /// fachliche Aussage ist und keine Störung des Schlüsselbunds (Spec 0071
    /// A14/I4).
    CredentialStoreFailed {
        secret: SecretKind,
        /// `None`, solange niemand den Hop benannt hat — gesetzt von
        /// `ssh_transport::auth::name_hop` (Spec 0076, A-8).
        hop: Option<HopLabel>,
    },
    /// Issue #667 (Spec 0076/0109 C3): Die Schlüsseldatei einer
    /// `IdentityFile`-Anmeldung gibt es auf diesem Gerät nicht (z. B. nach
    /// einem Backup-Import). Eigene Variante, damit die Oberfläche den
    /// Zustand „Schlüsseldatei auf diesem Gerät nicht gefunden“ mit dem Pfad
    /// zeigt und nicht „Credential-Auflösung fehlgeschlagen“. Kein
    /// Rückfall auf eine andere Anmeldeart.
    KeyFileNotFound {
        path: String,
        hop: Option<HopLabel>,
    },
    /// Issue #1173: client and server share no algorithm of one kind (for
    /// example a server that only offers `ssh-dss`). Raised during key
    /// exchange, so no credential has been sent.
    NoCommonAlgorithm {
        hop: HopLabel,
        kind: AlgorithmKind,
        /// What the server offered for `kind`; empty if unknown.
        server_offers: Vec<String>,
    },
}

impl fmt::Display for SshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SshError::ConnectionFailed(msg) => write!(f, "Verbindung fehlgeschlagen: {msg}"),
            SshError::AuthenticationFailed => write!(f, "Authentifizierung fehlgeschlagen"),
            SshError::AuthenticationMethodRequired { methods } => write!(
                f,
                "Authentifizierung fehlgeschlagen: The server requires {} login, which could not be completed",
                methods.join(" or ")
            ),
            SshError::HostKeyRejected => write!(f, "Host-Key abgelehnt"),
            SshError::ChannelError(msg)
            | SshError::SftpUnavailable(msg)
            | SshError::ExecChannelRefused(msg)
            | SshError::SftpNoSuchFile(msg)
            | SshError::SftpRefused(msg) => {
                write!(f, "Channel-Fehler: {msg}")
            }
            SshError::ShellUnavailable(msg) => write!(f, "Shell nicht verfügbar: {msg}"),
            SshError::ExecUnavailable(msg) => {
                write!(f, "Befehlsausführung nicht verfügbar: {msg}")
            }
            SshError::Timeout => write!(f, "Zeitüberschreitung"),
            SshError::JumpHostCycle => write!(f, "zyklische Jump-Host-Kette erkannt"),
            SshError::CredentialResolutionFailed(msg) => {
                write!(f, "Credential-Auflösung fehlgeschlagen: {msg}")
            }
            SshError::SftpPermissionDenied(msg) => write!(f, "Zugriff verweigert: {msg}"),
            SshError::SftpAlreadyExists(msg) => write!(f, "Name existiert bereits: {msg}"),
            SshError::SftpTreeChanged(path) => write!(
                f,
                "{path} führt nicht mehr an dieselbe Stelle im gewählten Ordner; die Aktion hat dort angehalten"
            ),
            SshError::SftpBackupSizeMismatch(msg) => {
                write!(f, "Sicherung abgebrochen, Datei unverändert: {msg}")
            }
            SshError::SftpNotSent(cause) => cause.fmt(f),
            SshError::LeftoverOnServer { cause, paths } => {
                write!(f, "{cause} (nicht entfernt: {})", paths.join(", "))
            }
            SshError::SftpBackupChanged(msg) => {
                write!(f, "Sicherung abgebrochen, Datei nicht geschrieben: {msg}")
            }
            SshError::ConnectionRefused(msg) => write!(f, "Verbindung abgelehnt: {msg}"),
            SshError::HostNotFound(msg) => write!(f, "Host nicht gefunden: {msg}"),
            SshError::HostUnreachable(msg) => write!(f, "Host nicht erreichbar: {msg}"),
            SshError::ConnectionClosed(msg) => {
                write!(f, "Verbindung während des Aufbaus beendet: {msg}")
            }
            SshError::SessionClosed(msg) => {
                write!(f, "Verbindung zum Server unterbrochen: {msg}")
            }
            // Spec 0098, A5: feste Texte, die Art des Secrets und die
            // Hop-Angabe — nichts sonst. Der Hop steht **vorn**, wie bei
            // jeder anderen benannten Meldung (Spec 0076, A-8), damit in
            // einer dreigliedrigen Kette als Erstes sichtbar ist, welcher
            // Rechner gemeint war.
            //
            // **Ohne das Wort „Schlüsselbund" (Spec 0101 A9.1).** Die
            // Secrets liegen in der verschlüsselten Datenbank; der
            // Schlüsselbund trägt nur noch K. Der Text darf einen Nutzer bei
            // einem Datenbankfehler nicht in die Systemeinstellungen schicken.
            SshError::CredentialStoreFailed { secret, hop } => {
                if let Some(hop) = hop {
                    write!(f, "{hop}: ")?;
                }
                write!(
                    f,
                    "Zugriff auf den Secret-Speicher fehlgeschlagen ({})",
                    secret.label()
                )
            }
            SshError::KeyFileNotFound { path, hop } => {
                if let Some(hop) = hop {
                    write!(f, "{hop}: ")?;
                }
                write!(f, "Schlüsseldatei auf diesem Gerät nicht gefunden: {path}")
            }
            SshError::NoCommonAlgorithm {
                hop,
                kind,
                server_offers,
            } => {
                write!(
                    f,
                    "{hop}: no common SSH {kind} algorithm; the server offers: {}",
                    if server_offers.is_empty() {
                        "(unknown)".to_string()
                    } else {
                        server_offers.join(", ")
                    }
                )
            }
        }
    }
}

impl crate::ipc_error::ErrorCode for SshError {
    fn code(&self) -> &'static str {
        SshError::code(self)
    }
}

impl SshError {
    /// Every code [`Self::code`] can return (uniqueness test in `app-logic`).
    pub const CODES: &'static [&'static str] = &[
        "SSH_CONNECTION_FAILED",
        "SSH_AUTH_FAILED",
        "SSH_HOST_KEY_REJECTED",
        "SSH_CHANNEL_ERROR",
        "SSH_SHELL_UNAVAILABLE",
        "SSH_EXEC_UNAVAILABLE",
        "SSH_TIMEOUT",
        "SSH_JUMP_HOST_CYCLE",
        "SSH_CREDENTIAL_RESOLUTION_FAILED",
        "SSH_SFTP_PERMISSION_DENIED",
        "SSH_SFTP_ALREADY_EXISTS",
        "SSH_SFTP_TREE_CHANGED",
        "SSH_SFTP_BACKUP_SIZE_MISMATCH",
        "SSH_SFTP_BACKUP_CHANGED",
        "SSH_CONNECTION_REFUSED",
        "SSH_HOST_NOT_FOUND",
        "SSH_HOST_UNREACHABLE",
        "SSH_CONNECTION_CLOSED",
        "SSH_SESSION_CLOSED",
        "KEY_FILE_NOT_FOUND_ON_DEVICE",
        "SSH_NO_COMMON_ALGORITHM",
        SECRET_STORE_FAILED,
    ];

    /// Issue #2365: entries a failed cleanup left on the server (empty for
    /// every other error).
    pub fn leftover_paths(&self) -> &[String] {
        match self {
            SshError::LeftoverOnServer { paths, .. } => paths,
            _ => &[],
        }
    }

    /// Marks this failure of an open for writing as one that happened before
    /// the request was sent (issue #2270).
    pub fn into_unsent_open(self) -> SshError {
        SshError::SftpNotSent(Box::new(self))
    }

    /// Whether the request of this open for writing never left the app
    /// (issue #2270).
    pub fn is_unsent_open(&self) -> bool {
        matches!(self, SshError::SftpNotSent(_))
    }

    /// Whether this error of an open for writing says that the server refused
    /// it (issue #2270). Any other error of a sent open (see
    /// [`SshError::is_unsent_open`]) may come after the server created or
    /// emptied the file.
    pub fn is_refused_open(&self) -> bool {
        matches!(
            self,
            SshError::SftpRefused(_)
                | SshError::SftpPermissionDenied(_)
                | SshError::SftpNoSuchFile(_)
                | SshError::SftpAlreadyExists(_)
        )
    }

    /// Stabiler, sprachunabhängiger Bezeichner je Fehlerart (Spec 0024,
    /// Abschnitt 5) — fürs Frontend-Mapping auf Übersetzungs-Keys. Bleibt
    /// über Code-Änderungen hinweg stabil, anders als der `Display`-Text
    /// oben (der unverändert bleibt und weiterhin als Fallback dient, falls
    /// das Frontend einen Code nicht kennt).
    pub fn code(&self) -> &'static str {
        match self {
            SshError::ConnectionFailed(_) => "SSH_CONNECTION_FAILED",
            SshError::AuthenticationFailed | SshError::AuthenticationMethodRequired { .. } => {
                "SSH_AUTH_FAILED"
            }
            SshError::HostKeyRejected => "SSH_HOST_KEY_REJECTED",
            SshError::ChannelError(_)
            | SshError::SftpUnavailable(_)
            | SshError::ExecChannelRefused(_)
            | SshError::SftpNoSuchFile(_)
            | SshError::SftpRefused(_) => "SSH_CHANNEL_ERROR",
            SshError::ShellUnavailable(_) => "SSH_SHELL_UNAVAILABLE",
            SshError::ExecUnavailable(_) => "SSH_EXEC_UNAVAILABLE",
            SshError::Timeout => "SSH_TIMEOUT",
            SshError::JumpHostCycle => "SSH_JUMP_HOST_CYCLE",
            SshError::CredentialResolutionFailed(_) => "SSH_CREDENTIAL_RESOLUTION_FAILED",
            SshError::SftpPermissionDenied(_) => "SSH_SFTP_PERMISSION_DENIED",
            SshError::SftpAlreadyExists(_) => "SSH_SFTP_ALREADY_EXISTS",
            SshError::SftpTreeChanged(_) => "SSH_SFTP_TREE_CHANGED",
            SshError::SftpBackupSizeMismatch(_) => "SSH_SFTP_BACKUP_SIZE_MISMATCH",
            SshError::SftpNotSent(cause) | SshError::LeftoverOnServer { cause, .. } => cause.code(),
            SshError::SftpBackupChanged(_) => "SSH_SFTP_BACKUP_CHANGED",
            SshError::ConnectionRefused(_) => "SSH_CONNECTION_REFUSED",
            SshError::HostNotFound(_) => "SSH_HOST_NOT_FOUND",
            SshError::HostUnreachable(_) => "SSH_HOST_UNREACHABLE",
            SshError::ConnectionClosed(_) => "SSH_CONNECTION_CLOSED",
            SshError::SessionClosed(_) => "SSH_SESSION_CLOSED",
            // Spec 0098, A4: **nicht** `SSH_`-präfigiert, weil es kein
            // SSH-Problem ist — der Nutzer soll den Secret-Speicher als
            // Ursache sehen, nicht „Netzwerkfehler" und nicht „Zugangsdaten
            // konnten nicht aufgelöst werden".
            //
            // **Spec 0101, A9.1: `SECRET_STORE_FAILED` statt
            // `KEYCHAIN_ACCESS_FAILED`.** Die Secrets liegen in der
            // verschlüsselten Datenbank, der Schlüsselbund trägt nur K.
            // Es gibt daher kein `KEYCHAIN_UNAVAILABLE` für diesen Fehler,
            // weil der Zustand des Schlüsselbunds für ihn ohne Bedeutung ist;
            // `app-logic` deutet ihn nicht um (Spec 0101, A9.1). `core` vergibt
            // den Code endgültig, keine Schicht darüber verändert ihn.
            SshError::CredentialStoreFailed { .. } => SECRET_STORE_FAILED,
            SshError::KeyFileNotFound { .. } => "KEY_FILE_NOT_FOUND_ON_DEVICE",
            SshError::NoCommonAlgorithm { .. } => "SSH_NO_COMMON_ALGORITHM",
        }
    }

    /// Spec 0076, A-8: **Die Meldung muss sagen, welcher Hop gescheitert
    /// ist.** Ein Fehler wie „Die Schlüsseldatei … wurde nicht gefunden" ist
    /// wertlos, wenn die Kette drei Rechner lang ist und offenbleibt, welcher
    /// gemeint war.
    ///
    /// Angereichert werden **nur** [`Self::CredentialResolutionFailed`] und
    /// (Spec 0098, A4) [`Self::CredentialStoreFailed`]: Jede andere
    /// Variante entsteht entweder gar nicht je Hop oder trägt keine Stelle,
    /// in die etwas passte. Der stabile [`Self::code`] bleibt unverändert —
    /// das Frontend-Mapping hängt nicht am Text (Spec 0024, Abschnitt 5).
    ///
    /// Benutzername, Host und Port sind keine Geheimnisse; Dateiinhalt oder
    /// Schlüsselmaterial kommen hier ohnehin nicht vorbei (Spec 0076, 5.2).
    ///
    /// **Wohnt in `core`, obwohl nur `ssh-transport` sie produktiv aufruft**
    /// (`auth::name_hop`): Der Verbindungstest braucht dieselbe Benennung für
    /// Hops ab dem zweiten, die gegen einen echten Server nicht erreichbar
    /// sind (ADR 0008, Spec 0098 §7 Ebene V1). Ein Nachbau im
    /// Test würde sich selbst prüfen, nicht die Produktion.
    pub fn named_for_hop(self, username: &str, host: &str, port: u16) -> SshError {
        match self {
            SshError::CredentialResolutionFailed(message) => {
                SshError::CredentialResolutionFailed(format!("{username}@{host}:{port}: {message}"))
            }
            // Strukturiert, weil die Variante keinen freien Meldungstext hat,
            // in den sich ein Präfix schreiben ließe (Spec 0098, A5).
            // `resolve_auth` liefert sie immer mit `hop: None`.
            //
            // **Ein schon benannter Hop bleibt stehen:** Der innerste Hop ist
            // der, der gescheitert ist. Die Benennung läuft je Hop und der
            // Fehler wandert sofort nach oben, der Fall tritt also heute nicht
            // ein — überschreiben wäre aber genau die Art stiller
            // Falschaussage, die hier nichts zu suchen hat.
            SshError::CredentialStoreFailed { secret, hop: None } => {
                SshError::CredentialStoreFailed {
                    secret,
                    hop: Some(HopLabel {
                        username: username.to_string(),
                        host: host.to_string(),
                        port,
                    }),
                }
            }
            SshError::KeyFileNotFound { path, hop: None } => SshError::KeyFileNotFound {
                path,
                hop: Some(HopLabel {
                    username: username.to_string(),
                    host: host.to_string(),
                    port,
                }),
            },
            other => other,
        }
    }
}

impl std::error::Error for SshError {}

#[cfg(test)]
mod code_tests {
    use super::*;

    /// Issue #2365: a leftover wrapper keeps the code of the error it wraps
    /// and hands out the paths; every other error has none.
    #[test]
    fn test_leftover_wrapper_keeps_the_code_and_names_the_paths() {
        let err = SshError::LeftoverOnServer {
            cause: Box::new(SshError::SftpBackupSizeMismatch("x".to_string())),
            paths: vec!["/etc/a.tmp".to_string(), "/etc/b".to_string()],
        };
        assert_eq!(err.code(), "SSH_SFTP_BACKUP_SIZE_MISMATCH");
        assert_eq!(err.leftover_paths(), ["/etc/a.tmp", "/etc/b"]);
        assert!(err.to_string().contains("/etc/a.tmp, /etc/b"), "{err}");
        assert!(SshError::HostKeyRejected.leftover_paths().is_empty());
    }

    /// Spec 0024, Abschnitt 5: Codes müssen stabil und eindeutig sein — kein
    /// Code darf für zwei unterschiedliche Fehlerarten doppelt vergeben sein.
    #[test]
    fn test_ssh_error_codes_are_unique() {
        let samples = [
            SshError::ConnectionFailed("x".to_string()),
            SshError::AuthenticationFailed,
            SshError::HostKeyRejected,
            SshError::ChannelError("x".to_string()),
            // Issue #1665.
            SshError::ShellUnavailable("x".to_string()),
            SshError::ExecUnavailable("x".to_string()),
            SshError::Timeout,
            SshError::JumpHostCycle,
            SshError::CredentialResolutionFailed("x".to_string()),
            SshError::SftpPermissionDenied("x".to_string()),
            SshError::SftpTreeChanged("x".to_string()),
            // Issue #1738.
            SshError::SftpBackupSizeMismatch("x".to_string()),
            // Issue #1790.
            SshError::SftpBackupChanged("x".to_string()),
            SshError::ConnectionRefused("x".to_string()),
            SshError::HostNotFound("x".to_string()),
            SshError::HostUnreachable("x".to_string()),
            SshError::ConnectionClosed("x".to_string()),
            // Issue #96.
            SshError::SessionClosed("x".to_string()),
            // Spec 0098, A4.
            SshError::CredentialStoreFailed {
                secret: SecretKind::Password,
                hop: None,
            },
            // Issue #667.
            SshError::KeyFileNotFound {
                path: "/x".to_string(),
                hop: None,
            },
            // Issue #1173.
            SshError::NoCommonAlgorithm {
                hop: HopLabel {
                    username: "u".to_string(),
                    host: "h".to_string(),
                    port: 22,
                },
                kind: AlgorithmKind::Cipher,
                server_offers: vec!["x".to_string()],
            },
        ];
        let codes: Vec<&'static str> = samples.iter().map(SshError::code).collect();
        let mut unique = codes.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            codes.len(),
            unique.len(),
            "doppelt vergebener SshError-Code: {codes:?}"
        );
    }

    /// Issue #96: der Text für eine verlorene, schon aufgebaute Sitzung
    /// spricht nicht vom Aufbau — und der Code ist nicht der des Aufbaus.
    #[test]
    fn test_session_closed_display_does_not_mention_setup() {
        let err = SshError::SessionClosed("connection reset".to_string());
        let message = err.to_string();
        assert!(
            !message.to_lowercase().contains("aufbau") && !message.to_lowercase().contains("setup"),
            "Sitzungsabbruch darf nicht vom Aufbau sprechen: {message}"
        );
        assert!(message.contains("connection reset"), "{message}");
        assert_eq!(err.code(), "SSH_SESSION_CLOSED");
        assert_ne!(
            err.code(),
            SshError::ConnectionClosed("connection reset".to_string()).code()
        );
    }

    #[test]
    fn test_ssh_error_code_stable_across_payload_variation() {
        assert_eq!(
            SshError::ConnectionFailed("a".to_string()).code(),
            SshError::ConnectionFailed("b".to_string()).code(),
        );
    }

    /// Spec 0098, A5: Der `Display`-Text dieser Variante besteht
    /// ausschließlich aus festem Text, der Secret-Art und der Hop-Angabe.
    /// Hier festgehalten, weil die Variante die einzige ist, deren Meldung
    /// eine Sicherheits-Invariante trägt: Hätte sie je ein freies
    /// Textfeld, stünde dort der Text der `keyring`-Bibliothek.
    #[test]
    fn test_spec_0098_a5_credential_store_failure_names_only_secret_kind_and_hop() {
        let named = SshError::CredentialStoreFailed {
            secret: SecretKind::Passphrase,
            hop: Some(HopLabel {
                username: "deploy".to_string(),
                host: "127.0.0.1".to_string(),
                port: 2222,
            }),
        };

        let message = named.to_string();
        assert!(
            message.starts_with("deploy@127.0.0.1:2222: "),
            "die Hop-Angabe gehört nach vorn (Spec 0076, A-8): {message}"
        );
        assert!(
            message.contains("Passphrase"),
            "die Art des Secrets gehört in die Meldung: {message}"
        );
        assert!(
            !message.contains("Netzwerk"),
            "es ist kein Netzwerkfehler (A4): {message}"
        );

        // Ohne Hop bleibt derselbe Satz, nur ohne Präfix — kein leeres
        // „: " und kein Platzhalter.
        let unnamed = SshError::CredentialStoreFailed {
            secret: SecretKind::Passphrase,
            hop: None,
        };
        assert_eq!(
            unnamed.to_string(),
            "Zugriff auf den Secret-Speicher fehlgeschlagen (Passphrase)"
        );

        // Spec 0101, A9.1: und das Wort „Schlüsselbund" steht auf diesem
        // Weg nicht im Text — der Speicher hinter dieser Variante ist die
        // verschlüsselte Datenbank.
        for message in [named.to_string(), unnamed.to_string()] {
            let lower = message.to_lowercase();
            assert!(
                !lower.contains("schlüsselbund") && !lower.contains("keychain"),
                "A9.1: kein Verweis auf den Schlüsselbund: {message}"
            );
        }
    }

    /// Spec 0098, A4: Der Code hängt an der Variante, nicht an Secret-Art
    /// oder Hop — sonst müsste das Frontend für jede Secret-Art eine eigene
    /// Übersetzung führen.
    #[test]
    fn test_spec_0098_credential_store_failure_code_is_the_same_for_every_secret_kind() {
        for secret in [
            SecretKind::Password,
            SecretKind::PrivateKey,
            SecretKind::Passphrase,
            SecretKind::Certificate,
            SecretKind::CertificateKey,
        ] {
            assert_eq!(
                SshError::CredentialStoreFailed { secret, hop: None }.code(),
                crate::profiles::SECRET_STORE_FAILED,
            );
        }
    }
}
