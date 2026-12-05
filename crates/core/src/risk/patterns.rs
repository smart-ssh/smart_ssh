//! Fest codierte Muster-Listen für die regelbasierte Risiko-Einschätzung
//! (Spec 0026, Abschnitt 2).
//!
//! **Startpunkte, kein Anspruch auf Vollständigkeit** (Spec, Abschnitt 2,
//! letzter Absatz vor "Für ReadRemoteFile/WriteRemoteFile"): anders als die
//! Hard-Blacklist der Filter-Engine (`crate::filter::hard_blacklist_patterns`)
//! blockieren diese Listen selbst nichts — eine Lücke hier ist kein Loch in
//! einer bestehenden Blockade. Nutzer-Erweiterbarkeit ist explizit nicht Teil
//! dieser Spec (Abschnitt 5).
//!
//! **Seit Spec 0092 aber sicherheitsrelevant für die dortige Eskalation:**
//! Die Einstellung „Bei rotem Risiko immer nachfragen"
//! (`app-logic::orchestration::action_exec`) verlangt eine Bestätigung nur
//! für ein Kommando, das eine dieser Listen tatsächlich trifft und deshalb
//! `Red` klassifiziert wird — ein hier fehlendes Muster lässt ein
//! inhaltlich rotes Kommando ohne diese zusätzliche Rückfrage automatisch
//! laufen (bei passender Allow-Regel). Das ist keine Lockerung der
//! Filter-Engine selbst (die Hard-Blacklist/Regel-Auswertung bleibt
//! unverändert davon), aber eine reale Grenze dieser zusätzlichen
//! Sicherheitsschicht. S. `docs/adr/0084-red-risk-requires-confirm.md`.
//!
//! Wie bei der Hard-Blacklist (s. `filter::blacklist`-Modul-Kommentar)
//! werden Kommandos vor dem Matching lowercased (`best_match`),
//! die Muster hier sind deshalb konsequent in Kleinschreibung formuliert.

use crate::filter::{CompiledPattern, Pattern};
use Pattern::{Exact, Glob, Regex};

use super::types::RiskLevel;

/// Liest-/schreibt-Kommandos, deren Ziel-Pfad Secrets enthalten könnte,
/// gemeinsam mit dem SFTP-Pseudokommando-Präfix (Spec 0020, Abschnitt 4.1 —
/// `sftp-read`/`sftp-write`, dieselbe Konvention wie die Filter-Engine).
/// Anders als z. B. `Glob("*.key*")` (würde auch auf `find -name *.key`
/// treffen, das nur nach Dateien *sucht*, ohne sie zu lesen) verlangt diese
/// Präfix-Alternation, dass tatsächlich ein Inhalt gelesen/geschrieben
/// wird — die Yellow-Muster unten (`find`/`ls`/`grep`) bleiben davon
/// unberührt.
const READ_COMMAND_PREFIX: &str = r"^(?:cat|less|head|tail|sftp-read|sftp-write)\b.*";

/// Issue #687: gemeinsame Quelle für „privater SSH-Schlüssel" — genutzt von
/// den Secret-Pfad-Mustern und den roten Datenrisiko-Mustern, damit beide
/// Listen nicht auseinanderlaufen. Die `regex`-Crate kennt kein Lookahead;
/// daher die ausbuchstabierte Alternation "Ende, anderes Zeichen, oder `.`
/// gefolgt von etwas anderem als genau `pub`" (`.pubx`/`.pub.bak` bleiben
/// privat, nur exakt `.pub` ist ausgenommen).
macro_rules! ssh_key_end {
    () => {
        r"(?:$|[^a-z0-9_.-]|\.(?:$|[^p]|p(?:$|[^u])|pu(?:$|[^b])|pub[a-z0-9_.-]))"
    };
}

/// Jede `id_<name>` (nicht `.pub`) sowie Dateinamen, die einen bekannten
/// Schlüsseltyp (`id_rsa`, `id_ed25519`, `id_ecdsa`, `id_dsa`, auch `-sk`)
/// mit beliebigem Präfix tragen (`backup_id_rsa`, Issue #1551): `_` ist ein
/// Wortzeichen, `\b` allein trifft dort nicht. Bewusst nur bekannte Typen,
/// damit `rapid_search` o. Ä. nicht treffen.
macro_rules! ssh_identity_key {
    () => {
        concat!(
            r"(?:\bid_[a-z0-9_-]+|id_(?:rsa|ed25519|ecdsa|dsa)[a-z0-9_-]*)",
            ssh_key_end!()
        )
    };
}

/// Jeder `ssh_host_<name>_key` (nicht `.pub`).
macro_rules! ssh_host_key {
    () => {
        concat!(r"\bssh_host_[a-z0-9_]+_key", ssh_key_end!())
    };
}

/// Spec 0068, Teil 2: Befehle, die Dateiinhalt in die Ausgabe bringen (und
/// damit in Chat/KI-Kontext bzw. zum MCP-Client), plus die Datei-Lese-
/// Aktion als `sftp-read`-Pseudokommando. Bewusst NICHT enthalten: `cp`,
/// `install`, `mv` — genau die Wege, die die Prompt-Regel aus Spec 0066
/// empfiehlt, weil der Inhalt dabei nie in einer Ausgabe landet.
///
/// spec-reviewer-Fund (Spec 0068, ERHÖHT): erweitert um weitere Programme,
/// die Dateiinhalt ausgeben (jq, sort, diff, dd, zcat, Editoren, …), sowie
/// um `curl`/`wget`/`scp`/`rsync` — die bringen einen Secret-Pfad zwar
/// nicht in den Chat, aber vom Server weg (strenger ist die sichere
/// Richtung).
pub(super) const SECRET_READ_COMMANDS: &str = r"(?:cat|less|more|head|tail|bat|batcat|tac|nl|grep|egrep|fgrep|zgrep|rgrep|ugrep|rg|ag|ack|sed|awk|gawk|mawk|nawk|xxd|od|hexdump|strings|base64|base32|openssl|jq|yq|sort|uniq|cut|paste|diff|cmp|comm|column|rev|fold|iconv|tr|pr|fmt|expand|look|dd|tee|zcat|bzcat|xzcat|zless|zmore|gzip|bzip2|xz|view|vim|vi|nano|ex|ed|emacs|curl|wget|scp|rsync|tar|zip|cpio|7z|getent|perl|python|python3|ruby|php|node|sftp-read)";

/// Issue #1564: the private-key subset of [`SECRET_FILE_CANDIDATES`] used for
/// the red data-risk rating of glob reads.
pub(super) const SSH_KEY_GLOB_CANDIDATES: &[&str] = &[
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "id_dsa",
    "x_id_rsa",
    "x_id_ed25519",
    "x_id_ecdsa",
    "x_id_dsa",
];

/// Spec 0068, Teil 2 (Review-Fund): Dateinamen, gegen die ein Platzhalter
/// im letzten Pfadteil geprüft wird (`cat /etc/sha*` trifft `shadow`).
/// Für Muster, die nur eine Endung verlangen, steht ein Stellvertreter
/// (`x.pem`).
pub(super) const SECRET_FILE_CANDIDATES: &[&str] = &[
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "id_dsa",
    // Renamed private keys (`backup_id_rsa`, issue #1564): a glob such as
    // `backup_id_*` or `*_id_*` must be able to hit them.
    "x_id_rsa",
    "x_id_ed25519",
    "x_id_ecdsa",
    "x_id_dsa",
    "shadow",
    "gshadow",
    "credentials",
    "credentials.json",
    "config",
    "config.json",
    "hosts.yml",
    ".env",
    ".envrc",
    ".netrc",
    ".pgpass",
    ".git-credentials",
    ".my.cnf",
    ".npmrc",
    ".pypirc",
    ".vault-token",
    "x.pem",
    "x.key",
    "x.p12",
    "x.pfx",
    "x.jks",
    // Issue #1725
    "x.tfstate",
    "x.kdbx",
    ".s3cfg",
    "application_default_credentials.json",
    "credentials.tfrc.json",
    "ssh_host_ed25519_key",
    "ssh_host_rsa_key",
    "ssh_host_ecdsa_key",
];

/// Spec 0068, Teil 2 (Review-Fund): Verzeichnisse, in denen ein relativer
/// Pfad ohne bekanntes Arbeitsverzeichnis liegen könnte (`cat *`).
pub(super) const SECRET_RELATIVE_PREFIXES: &[&str] = &[
    "",
    "/etc/",
    "~/",
    "~/.ssh/",
    "~/.aws/",
    "~/.kube/",
    "~/.docker/",
    "~/.config/gh/",
    "~/.azure/",
    "~/.terraform.d/",
    "/etc/ssh/",
    "/etc/ssl/private/",
];

/// Spec 0068, Teil 2: Secret-Pfade, deren Lesen immer eine Bestätigung
/// verlangt (s. `classifier::secret_path_read_reason`). Geprüft wird auf
/// dem kleingeschriebenen, von Quotes/Backslashes befreiten Teilkommando.
///
/// Grenzfälle, begründet entschieden (strenger ist die sichere Richtung):
/// - `~/.ssh/id_*` ohne `*.pub` — öffentliche Schlüssel sind nicht geheim.
///   `id_*` trifft jeden privaten Schlüssel mit eigenem Namen
///   (`id_deploy`), auch Sicherungskopien (`id_rsa.bak`).
/// - `.env.example` wird MIT eskaliert: Beispieldateien enthalten in der
///   Praxis immer wieder echte Werte, und eine Bestätigung kostet wenig.
/// - `*.pem` trifft auch öffentliche Zertifikate — lieber eine Rückfrage
///   zu viel als einen privaten Schlüssel im Chat.
pub(super) fn secret_path_patterns() -> &'static [(regex::Regex, &'static str)] {
    static PATTERNS: std::sync::OnceLock<Vec<(regex::Regex, &'static str)>> =
        std::sync::OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            // `id_<name>`, aber nicht `id_<name>.pub` (die `regex`-Crate
            // kennt kein Lookahead — daher die ausbuchstabierte Alternation
            // "Ende, anderes Zeichen, oder `.` gefolgt von etwas anderem als
            // `pub`").
            (
                ssh_identity_key!(),
                "Liest einen privaten SSH-Schlüssel (id_*)",
            ),
            // Host-Private-Keys (`/etc/ssh/ssh_host_*_key`, nicht `.pub`) —
            // Review-Fund, `\.key\b` trifft `_key` nicht.
            (ssh_host_key!(), "Liest einen privaten SSH-Host-Schlüssel"),
            (r"\.pem\b", "Liest eine Zertifikat-/Schlüsseldatei (.pem)"),
            (r"\.key\b", "Liest eine Schlüsseldatei (.key)"),
            (
                r"\.(?:p12|pfx|jks|keystore)\b",
                "Liest einen Schlüsselspeicher (.p12/.pfx/.jks)",
            ),
            // `.env`, `.envrc`, `.env.local`, `.env_local` — nicht
            // `.environment` (Review-Fund: `\b` griff vor `rc`/`_` nicht).
            (r"\.env(?:rc)?(?:$|[^a-z0-9])", "Liest eine .env-Datei"),
            // Wie die Anzeige (`data_risk`) als Teilwort, nicht nur unter
            // `/etc/` — sonst wäre die Eskalation enger als das Badge.
            // Muster der ersten Fassung (Präfix, ohne Wortgrenze — trifft
            // auch `/etc/shadow_old`) zusätzlich zur Wort-Form.
            (r"/etc/g?shadow", "Liest /etc/shadow bzw. /etc/gshadow"),
            (r"\bg?shadow\b", "Liest /etc/shadow bzw. /etc/gshadow"),
            (
                r"/etc/mysql/debian\.cnf",
                "Liest MySQL-Wartungszugangsdaten (debian.cnf)",
            ),
            (r"\.aws/credentials", "Liest AWS-Zugangsdaten"),
            // Before the generic entry, which would otherwise win the reason.
            (
                r"credentials\.tfrc\.json",
                "Liest Terraform-Zugangsdaten (credentials.tfrc.json)",
            ),
            (
                r"\bcredentials\b",
                "Liest eine Zugangsdaten-Datei (credentials)",
            ),
            (r"\.gnupg/", "Liest den GnuPG-Schlüsselbund"),
            (r"/etc/ssl/private/", "Liest private TLS-Schlüssel"),
            (r"\.config/gh/hosts\.yml", "Liest GitHub-CLI-Zugangsdaten"),
            (r"\.my\.cnf\b", "Liest MySQL-Zugangsdaten (~/.my.cnf)"),
            (r"\.npmrc\b", "Liest npm-Zugangsdaten (~/.npmrc)"),
            (r"\.pypirc\b", "Liest PyPI-Zugangsdaten (~/.pypirc)"),
            (r"\.vault-token\b", "Liest ein Vault-Token"),
            (
                r"/proc/[^/\s]+/environ",
                "Liest die Umgebungsvariablen eines Prozesses",
            ),
            (
                r"\.(?:bash|zsh|sh|mysql|psql)_history\b",
                "Liest eine Shell-/Client-Historie (kann Passwörter enthalten)",
            ),
            (
                r"/etc/kubernetes/[a-z0-9_-]+\.conf",
                "Liest eine Kubernetes-Admin-Konfiguration",
            ),
            (
                r"\bwp-config\.php\b",
                "Liest WordPress-Zugangsdaten (wp-config.php)",
            ),
            (
                r"\.docker/config\.json",
                "Liest Docker-Registry-Zugangsdaten",
            ),
            (
                r"\.kube/config",
                "Liest eine Kubernetes-Konfiguration mit Zugangsdaten",
            ),
            (r"\.netrc\b", "Liest ~/.netrc (Zugangsdaten)"),
            (r"\.pgpass\b", "Liest ~/.pgpass (Datenbank-Passwörter)"),
            (r"\.git-credentials\b", "Liest ~/.git-credentials"),
            // Issue #1725
            (
                r"\.tfstate\b",
                "Liest einen Terraform-State (.tfstate, enthält Secrets im Klartext)",
            ),
            (r"\.kdbx\b", "Liest eine KeePass-Datenbank (.kdbx)"),
            (r"\.s3cfg\b", "Liest s3cmd-Zugangsdaten (~/.s3cfg)"),
            (
                r"\.azure/",
                "Liest Azure-CLI-Zugangsdaten/Token (~/.azure/)",
            ),
            (
                r"application_default_credentials\.json",
                "Liest gcloud-Zugangsdaten (application_default_credentials.json)",
            ),
            (
                r"legacy_credentials/",
                "Liest gcloud-Zugangsdaten (legacy_credentials/)",
            ),
        ]
        .into_iter()
        .map(|(pattern, reason)| {
            (
                regex::Regex::new(pattern).expect("eingebautes Secret-Pfad-Muster ist gültig"),
                reason,
            )
        })
        .collect()
    })
}

/// Spec 0068, Teil 2: Fragmente, bei denen ein Platzhalter (`*`, `?`,
/// `[`, `{`) oder ein `-exec`/`xargs`-Lesen im Zweifel eskaliert wird.
pub(super) const SECRET_PATH_HINTS: &[&str] = &[
    ".ssh",
    ".aws",
    ".docker",
    ".kube",
    "/etc/",
    ".env",
    ".pem",
    ".key",
    "netrc",
    "pgpass",
    "git-credentials",
    "id_",
    "shadow",
    "credentials",
    ".gnupg",
    "ssh_host",
    "/etc/ssl/private",
    "npmrc",
    "pypirc",
    "my.cnf",
    "vault-token",
    ".p12",
    ".pfx",
    ".jks",
    // Issue #1725 (the credential names are covered by "credentials")
    "tfstate",
    ".kdbx",
    "s3cfg",
    ".azure",
];

/// Aufruf von `sftp-server` am Anfang eines Teilkommandos, direkt oder per
/// `sudo`/`doas` mit beliebigen Optionen (ADR 0058 §8). Gemeinsam genutzt
/// vom Rot-Muster und von `classifier::sftp_server_invocation_reason`.
pub(super) const SFTP_SERVER_INVOCATION: &str = concat!(
    r"^\s*(?:(?:sudo|doas)",
    // An option (attached arguments may be quoted: `-p'x y'`, `--prompt='x'`)
    // with an optional separate argument (word or quoted text, Issue #1208).
    r#"(?:\s+-(?:[^\s'"]|'[^']*'|"[^"]*"|\S)+"#,
    r#"(?:\s+(?:[a-z_][a-z0-9_.-]*|'[^']*'|"[^"]*"))?)*\s+)?"#,
    r"(?:\S*/)?sftp-server(?:\s|$)"
);

/// Issue #1725 (ADR 0167): a data-destroying SQL statement anywhere in a
/// command. SQL comments may stand in for whitespace (`DROP/**/DATABASE`).
/// The statement is matched without regard to a SQL client, so unknown
/// clients are covered too; `SQL_READ_TOOL` is the only exemption.
pub(super) const SQL_DESTRUCTIVE: &str = concat!(
    r"(?s)\b(?:drop(?:\s|/\*.*?\*/)+(?:database|schema|table)",
    r"|truncate(?:\s|/\*.*?\*/)+table)\b"
);

/// Issue #1725 (ADR 0167): first command word of a segment that only
/// searches or reads text (`grep -i "drop table" x.sql`); such a segment is
/// not rated for the SQL statement it mentions. `sed` counts only with `-n`.
pub(super) const SQL_READ_TOOL: &str = concat!(
    r"^(?:\S*/)?(?:grep|egrep|fgrep|zgrep|rg|ag|ack|less|more|cat|zcat|head|tail|bat|awk|gawk",
    r"|sed\s+(?:-[a-z]*n[a-z]*|--quiet|--silent))(?:\s|$)"
);

/// Reason shown for `SQL_DESTRUCTIVE`.
pub(super) const SQL_DESTRUCTIVE_REASON: &str =
    "SQL-Anweisung löscht Daten (drop database/schema/table, truncate table)";

pub(super) fn server_risk_patterns() -> &'static [(Pattern, RiskLevel, &'static str)] {
    static PATTERNS: std::sync::OnceLock<Vec<(Pattern, RiskLevel, &'static str)>> =
        std::sync::OnceLock::new();
    PATTERNS.get_or_init(|| {
        vec![
            // --- Rot: destruktiv/irreversibel/dienstunterbrechend ---------
            // Spec 0067 / ADR 0058 §8, Entscheidung (2026-09-21): ein
            // AUFRUF von `sftp-server` (direkt oder per `sudo`/`doas`, mit
            // beliebigen Optionen) gilt fest als Rot — mit der
            // NOPASSWD-Regel für den erhöhten Dateibrowser ist das
            // passwortloser Root-Dateizugriff, auch für KI-Vorschläge. Nur
            // Aufrufe, keine bloßen Erwähnungen (`ls …/sftp-server`, `grep
            // sftp-server sshd_config`).
            (
                Regex(SFTP_SERVER_INVOCATION.to_string()),
                RiskLevel::Red,
                "Startet sftp-server (mit sudo: Dateizugriff mit Root-Rechten)",
            ),
            (
                Glob("*rm*-rf*".to_string()),
                RiskLevel::Red,
                "Rekursives, erzwungenes Löschen (rm -rf)",
            ),
            (
                Glob("*rm*-fr*".to_string()),
                RiskLevel::Red,
                "Rekursives, erzwungenes Löschen (rm -fr)",
            ),
            (
                Glob("*dd*if=**of=/dev/*".to_string()),
                RiskLevel::Red,
                "Direktes Schreiben auf ein Blockgerät (dd ... of=/dev/...)",
            ),
            (
                Glob("*mkfs*".to_string()),
                RiskLevel::Red,
                "Dateisystem neu erstellen (mkfs)",
            ),
            (
                Exact(":(){ :|:& };:".to_string()),
                RiskLevel::Red,
                "Fork-Bombe",
            ),
            // Issue #255: the exact form above only matches a command that
            // is nothing but the fork bomb. Chained (`…;:(){ :|:& };:`),
            // substituted (`$(…)`) or wrapped (`sudo …`) it slipped through
            // as "no risk"; the unanchored pattern also catches it inside a
            // longer command and with varying whitespace. Additive: the
            // exact entry stays.
            (
                Regex(r":\(\)\s*\{\s*:\s*\|\s*:\s*&\s*\}\s*;\s*:".to_string()),
                RiskLevel::Red,
                "Fork-Bombe",
            ),
            // Issue #318: the same bomb under any function name. The `regex`
            // crate has no backreferences, so "same name" is not enforced:
            // the body must be `ident | ident &` (a pipe followed by a
            // background `&`) and be followed by a call. Benign definitions
            // (`f(){ g | h; }`, no trailing `&`) don't match.
            (
                Regex(
                    r"[A-Za-z_][A-Za-z0-9_]*\s*\(\)\s*\{\s*[A-Za-z_][A-Za-z0-9_]*\s*\|\s*[A-Za-z_][A-Za-z0-9_]*\s*&\s*\}\s*;?\s*[A-Za-z_]".to_string(),
                ),
                RiskLevel::Red,
                "Fork-Bombe",
            ),
            (
                Glob("shutdown*".to_string()),
                RiskLevel::Red,
                "Server wird heruntergefahren",
            ),
            (
                Glob("reboot*".to_string()),
                RiskLevel::Red,
                "Server wird neu gestartet",
            ),
            (
                Glob("poweroff*".to_string()),
                RiskLevel::Red,
                "Server wird ausgeschaltet",
            ),
            (
                Glob("halt*".to_string()),
                RiskLevel::Red,
                "Server wird angehalten",
            ),
            (
                Glob("iptables*-f*".to_string()),
                RiskLevel::Red,
                "Firewall-Regeln werden vollständig geleert (iptables -F)",
            ),
            (
                Glob("chmod*-r*777*/*".to_string()),
                RiskLevel::Red,
                "Rechte werden rekursiv auf 777 gesetzt",
            ),
            // Issue #1725: further destructive families. The regexes start
            // at the command word (optionally path-qualified) and, where a
            // family has sub-commands or options, look for them later in
            // the segment; the classifier tries every segment and its
            // sudo/wrapper-resolved form, so `sudo shred x`,
            // `bash -c "shred x"` and chained segments are covered.
            (
                Regex(r"^(?:\S*/)?shred(?:\s|$)".to_string()),
                RiskLevel::Red,
                "Überschreibt Dateien/Geräte unwiederbringlich (shred)",
            ),
            (
                Regex(r"^(?:\S*/)?wipefs(?:\s|$)".to_string()),
                RiskLevel::Red,
                "Löscht Dateisystem-Signaturen (wipefs)",
            ),
            (
                Regex(
                    r"^(?:\S*/)?truncate\s(?:.*\s)?(?:-[a-z]*s|--s(?:i(?:ze?)?)?)(?:[^a-z]|$)"
                        .to_string(),
                ),
                RiskLevel::Red,
                "Setzt die Dateigröße und verwirft Inhalt (truncate -s)",
            ),
            (
                Regex(r"^(?:\S*/)?find\s(?:.*\s)?-delete(?:\s|$)".to_string()),
                RiskLevel::Red,
                "Löscht alle Treffer von find (find -delete)",
            ),
            (
                Regex(r"^(?:\S*/)?blkdiscard(?:\s|$)".to_string()),
                RiskLevel::Red,
                "Verwirft Blöcke eines Geräts (blkdiscard)",
            ),
            (
                Regex(
                    r"^(?:\S*/)?sgdisk\s(?:.*\s)?(?:--zap(?:-all)?|-[a-z]*z[a-z]*)(?:\s|$)".to_string(),
                ),
                RiskLevel::Red,
                "Zerstört die Partitionstabelle (sgdisk --zap)",
            ),
            (
                Regex(r"^(?:\S*/)?mke2fs(?:\s|$)".to_string()),
                RiskLevel::Red,
                "Dateisystem neu erstellen (mke2fs)",
            ),
            (
                Regex(r"^(?:\S*/)?mkswap(?:\s|$)".to_string()),
                RiskLevel::Red,
                "Überschreibt ein Gerät mit Swap-Signatur (mkswap)",
            ),
            (
                Regex(r"^(?:\S*/)?(?:lvm\s+)?(?:lv|vg|pv)remove(?:\s|$)".to_string()),
                RiskLevel::Red,
                "Entfernt LVM-Volumes/-Gruppen/-Geräte (lvremove/vgremove/pvremove)",
            ),
            (
                Regex(r"^(?:\S*/)?zpool\s(?:.*\s)?destroy(?:\s|$)".to_string()),
                RiskLevel::Red,
                "Zerstört einen ZFS-Pool (zpool destroy)",
            ),
            (
                Regex(r"^(?:\S*/)?zfs\s(?:.*\s)?destroy(?:\s|$)".to_string()),
                RiskLevel::Red,
                "Zerstört ein ZFS-Dataset (zfs destroy)",
            ),
            // `dd` with the target before the source (`dd of=/dev/sdb if=…`);
            // the glob above only knows `if=` first.
            (
                Regex(r#"^(?:\S*/)?dd\s(?:.*\s)?["']?of=["']?/dev/"#.to_string()),
                RiskLevel::Red,
                "Direktes Schreiben auf ein Blockgerät (dd of=/dev/...)",
            ),
            // --- Gelb: potenziell destruktiv, aber üblicherweise gezielt --
            (
                Glob("rm *".to_string()),
                RiskLevel::Yellow,
                "Löscht Dateien (rm)",
            ),
            (
                Glob("systemctl*stop*".to_string()),
                RiskLevel::Yellow,
                "Dienst wird gestoppt (systemctl stop)",
            ),
            (
                Glob("systemctl*restart*".to_string()),
                RiskLevel::Yellow,
                "Dienst wird neu gestartet (systemctl restart)",
            ),
            (
                Glob("apt*remove*".to_string()),
                RiskLevel::Yellow,
                "Paket wird entfernt (apt remove)",
            ),
            (
                Glob("yum*remove*".to_string()),
                RiskLevel::Yellow,
                "Paket wird entfernt (yum remove)",
            ),
            (
                Glob("git*reset*--hard*".to_string()),
                RiskLevel::Yellow,
                "Lokale Änderungen werden verworfen (git reset --hard)",
            ),
            (
                Glob("kill *".to_string()),
                RiskLevel::Yellow,
                "Prozess wird beendet (kill)",
            ),
            (
                Glob("kill*-9*".to_string()),
                RiskLevel::Yellow,
                "Prozess wird hart beendet (kill -9)",
            ),
        ]
    })
}

/// Red data-risk entries: files that very likely hold secrets.
fn data_risk_red_patterns() -> Vec<(Pattern, RiskLevel, &'static str)> {
    vec![
        // --- Rot: enthält mit hoher Wahrscheinlichkeit Secrets --------
        (
            Regex(format!(
                concat!("{}", ssh_identity_key!()),
                READ_COMMAND_PREFIX
            )),
            RiskLevel::Red,
            "Zugriff auf eine SSH-Private-Key-Datei (id_*)",
        ),
        (
            Regex(format!(concat!("{}", ssh_host_key!()), READ_COMMAND_PREFIX)),
            RiskLevel::Red,
            "Zugriff auf einen SSH-Host-Private-Key (ssh_host_*_key)",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.pem\b")),
            RiskLevel::Red,
            "Zugriff auf eine Zertifikat-/Key-Datei (.pem)",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.key\b")),
            RiskLevel::Red,
            "Zugriff auf eine Key-Datei (.key)",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.env\b")),
            RiskLevel::Red,
            "Zugriff auf eine .env-Datei",
        ),
        (
            Regex(format!("{READ_COMMAND_PREFIX}credentials")),
            RiskLevel::Red,
            "Zugriff auf eine Datei/einen Pfad namens \"credentials\"",
        ),
        (
            Regex(format!("{READ_COMMAND_PREFIX}shadow")),
            RiskLevel::Red,
            "Zugriff auf /etc/shadow",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.aws/credentials")),
            RiskLevel::Red,
            "Zugriff auf AWS-Zugangsdaten",
        ),
        (
            Exact("env".to_string()),
            RiskLevel::Red,
            "Gibt alle Umgebungsvariablen aus (env)",
        ),
        (
            Glob("env *".to_string()),
            RiskLevel::Red,
            "Gibt alle Umgebungsvariablen aus (env)",
        ),
        (
            Exact("printenv".to_string()),
            RiskLevel::Red,
            "Gibt alle Umgebungsvariablen aus (printenv)",
        ),
        (
            Glob("printenv *".to_string()),
            RiskLevel::Red,
            "Gibt Umgebungsvariablen aus (printenv)",
        ),
        (
            Glob("mysqldump*".to_string()),
            RiskLevel::Red,
            "Datenbank-Export ohne erkennbare Redaction (mysqldump)",
        ),
        (
            Glob("pg_dump*".to_string()),
            RiskLevel::Red,
            "Datenbank-Export ohne erkennbare Redaction (pg_dump)",
        ),
        (
            Glob("*select*from*user*".to_string()),
            RiskLevel::Red,
            "SQL-Abfrage auf eine user-Tabelle",
        ),
        (
            Glob("*select*from*password*".to_string()),
            RiskLevel::Red,
            "SQL-Abfrage auf eine password-Spalte/-Tabelle",
        ),
        // Spec 0068, Teil 2: weitere Secret-Pfade auch in der Anzeige
        // (die eigentliche Eskalation macht `secret_path_read_reason`).
        (
            Regex(format!("{READ_COMMAND_PREFIX}/etc/gshadow")),
            RiskLevel::Red,
            "Zugriff auf /etc/gshadow",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.docker/config\.json")),
            RiskLevel::Red,
            "Zugriff auf Docker-Registry-Zugangsdaten",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.kube/config")),
            RiskLevel::Red,
            "Zugriff auf eine Kubernetes-Konfiguration",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.netrc\b")),
            RiskLevel::Red,
            "Zugriff auf ~/.netrc",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.pgpass\b")),
            RiskLevel::Red,
            "Zugriff auf ~/.pgpass",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.git-credentials\b")),
            RiskLevel::Red,
            "Zugriff auf ~/.git-credentials",
        ),
        // Issue #1725
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.tfstate\b")),
            RiskLevel::Red,
            "Zugriff auf einen Terraform-State (.tfstate)",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.kdbx\b")),
            RiskLevel::Red,
            "Zugriff auf eine KeePass-Datenbank (.kdbx)",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.s3cfg\b")),
            RiskLevel::Red,
            "Zugriff auf ~/.s3cfg",
        ),
        (
            Regex(format!(
                "{READ_COMMAND_PREFIX}application_default_credentials\\.json"
            )),
            RiskLevel::Red,
            "Zugriff auf gcloud-Zugangsdaten",
        ),
        (
            Regex(format!(r"{READ_COMMAND_PREFIX}\.azure/")),
            RiskLevel::Red,
            "Zugriff auf Azure-CLI-Zugangsdaten (~/.azure/)",
        ),
    ]
}

/// Yellow data-risk entries: may point to secrets, but not certain.
fn data_risk_yellow_patterns() -> Vec<(Pattern, RiskLevel, &'static str)> {
    vec![
        // --- Gelb: könnte auf Secrets hindeuten, aber nicht sicher ----
        (
            Glob("find*-name*.key*".to_string()),
            RiskLevel::Yellow,
            "Sucht gezielt nach Key-Dateien (find -name *.key)",
        ),
        (
            Glob("ls*.ssh*".to_string()),
            RiskLevel::Yellow,
            "Listet den .ssh-Ordner auf",
        ),
        (
            Glob("ls*/etc*".to_string()),
            RiskLevel::Yellow,
            "Listet /etc auf",
        ),
        (
            Glob("grep*password*".to_string()),
            RiskLevel::Yellow,
            "Sucht nach dem Begriff \"password\" in Dateien",
        ),
        (
            Glob("grep*secret*".to_string()),
            RiskLevel::Yellow,
            "Sucht nach dem Begriff \"secret\" in Dateien",
        ),
        (
            Glob("grep*token*".to_string()),
            RiskLevel::Yellow,
            "Sucht nach dem Begriff \"token\" in Dateien",
        ),
    ]
}

pub(super) fn data_risk_patterns() -> &'static [(Pattern, RiskLevel, &'static str)] {
    static PATTERNS: std::sync::OnceLock<Vec<(Pattern, RiskLevel, &'static str)>> =
        std::sync::OnceLock::new();
    PATTERNS.get_or_init(|| {
        let mut all = data_risk_red_patterns();
        all.extend(data_risk_yellow_patterns());
        all
    })
}

/// Höchstes unter allen zutreffenden Mustern — ein Teilkommando kann
/// gleichzeitig ein Rot- und ein Gelb-Muster treffen (z. B. `rm -rf
/// /etc/shadow` träfe sowohl "rm -rf" als auch "shadow"), das strengere
/// Ergebnis soll gewinnen, nicht das zuerst in der Liste stehende.
pub(super) fn best_match(
    patterns: &[(Pattern, RiskLevel, &'static str)],
    lower_segment: &str,
) -> Option<(RiskLevel, &'static str)> {
    compiled_for(patterns)
        .iter()
        .filter(|(pattern, _, _)| pattern.matches(lower_segment))
        .map(|(_, level, reason)| (*level, *reason))
        .max_by_key(|(level, _)| *level)
}

type CompiledList = Vec<(CompiledPattern, RiskLevel, &'static str)>;

/// Die eingebauten Listen einmal kompilieren statt je Aufruf (reine
/// Performance-Maßnahme, gleiche Semantik wie `Pattern::matches`). Die
/// Listen sind `'static`; die Zuordnung läuft über die Slice-Adresse.
fn compiled_for(patterns: &[(Pattern, RiskLevel, &'static str)]) -> &'static CompiledList {
    static SERVER: std::sync::OnceLock<CompiledList> = std::sync::OnceLock::new();
    static DATA: std::sync::OnceLock<CompiledList> = std::sync::OnceLock::new();
    let compile = |list: &[(Pattern, RiskLevel, &'static str)]| -> CompiledList {
        list.iter()
            .map(|(p, l, r)| (CompiledPattern::new(p), *l, *r))
            .collect()
    };
    if std::ptr::eq(patterns, server_risk_patterns()) {
        SERVER.get_or_init(|| compile(patterns))
    } else {
        debug_assert!(std::ptr::eq(patterns, data_risk_patterns()));
        DATA.get_or_init(|| compile(patterns))
    }
}
