use crate::filter::{
    ambiguous_text_fragments, exceeds_command_length_limit, extract_shell_c_style_codes,
    overlong_parts, program_source, resolve_effective_command, resolved_forms, runner_commands,
    segment_command, strip_substitutions, ProgramSource, DEFAULT_MAX_COMMAND_LENGTH,
    MAX_SUBSTITUTION_DEPTH,
};

use super::patterns::{
    best_match, data_risk_patterns, secret_path_patterns, server_risk_patterns,
    SECRET_FILE_CANDIDATES, SECRET_PATH_HINTS, SECRET_READ_COMMANDS, SECRET_RELATIVE_PREFIXES,
    SFTP_SERVER_INVOCATION, SSH_KEY_GLOB_CANDIDATES,
};
use super::sftp_word_check::{quoted_sftp_server_invocation, sftp_server_word_check, WordCheck};
use super::sql_statement::{destructive_sql, SQL_DESTRUCTIVE_REASON};
use super::types::{RiskAssessment, RiskLevel};

/// Regelbasierter Klassifikator (Spec 0026, Abschnitt 2) —
/// zustandslos, hält keine eigenen Daten (die Musterlisten sind
/// modulweite `OnceLock`s, s. `patterns.rs`), deshalb kein Feld nötig.
#[derive(Debug, Default, Clone, Copy)]
pub struct RuleBasedRiskClassifier;

impl RuleBasedRiskClassifier {
    /// Zerlegt `command` mit derselben Logik wie die Filter-Engine
    /// (`crate::filter::segment_command`, Spec 0026 Abschnitt 2: "nutzt
    /// exakt dieselbe Logik wie die Filter-Engine"), klassifiziert jedes
    /// Teilkommando einzeln gegen beide Musterlisten und behält je Achse
    /// das höchste gefundene Level.
    pub fn classify(&self, command: &str) -> RiskAssessment {
        // Unabhängiger Review-Pass (Spec 0026): `segment_command` rekursiert
        // pro `$(...)`-Verschachtelungsebene ohne jede Tiefen-/Längenschranke
        // (anders als die Filter-Engine, die `DEFAULT_MAX_COMMAND_LENGTH`
        // bereits VOR jedem Parsing prüft, `filter::engine`) — ein
        // KI-vorgeschlagenes Kommando mit tausenden verschachtelten `$(`
        // bringt sonst den GESAMTEN Prozess per Stack-Overflow zum Absturz
        // (empirisch verifiziert), nicht nur die Session, noch bevor
        // überhaupt ein Bestätigungsdialog erscheint — erreichbar über einen
        // kompromittierten/prompt-injizierten KI-Provider oder MCP. Dieselbe
        // Schranke wie die Filter-Engine reicht laut Messung sicher aus; die
        // eigentliche Policy-Entscheidung für zu lange Kommandos trifft
        // ohnehin bereits die Filter-Engine (`FILTER_COMMAND_TOO_LONG`) —
        // hier zählt nur "nicht abstürzen", ein unklassifiziertes Ergebnis
        // ist ein akzeptabler Fail-safe.
        //
        // Over the limit the same parts are rated as the filter engine checks
        // against its Deny rules (`overlong_parts`): the text without
        // trailing blanks and comment if that fits, the pieces unparsed.
        let mut acc = RiskAccumulator::new();
        if exceeds_command_length_limit(command, DEFAULT_MAX_COMMAND_LENGTH) {
            let parts = overlong_parts(command, DEFAULT_MAX_COMMAND_LENGTH);
            if let Some(head) = parts.head {
                classify_into(head, 0, &mut acc);
            }
            let mut fragments = Vec::new();
            for fragment in parts.pieces {
                let lower = fragment.to_lowercase();
                fragments.push(fragment);
                fragments.push(lower);
            }
            let resolved = fragments
                .iter()
                .map(|fragment| resolve_effective_command(fragment))
                .collect();
            rate_segments(fragments, resolved, &mut acc);
        } else {
            classify_into(command, 0, &mut acc);
        }

        RiskAssessment {
            server_risk: acc.server_risk,
            server_risk_reason: acc.server_risk_reason.map(str::to_string),
            data_risk: acc.data_risk,
            data_risk_reason: acc.data_risk_reason.map(str::to_string),
            ai_reviewed: false,
        }
    }
}

/// Highest level found so far per axis, with the reason of the pattern
/// that set it.
pub(super) struct RiskAccumulator {
    pub(super) server_risk: RiskLevel,
    server_risk_reason: Option<&'static str>,
    pub(super) data_risk: RiskLevel,
    data_risk_reason: Option<&'static str>,
}

impl RiskAccumulator {
    pub(super) fn new() -> Self {
        Self {
            server_risk: RiskLevel::None,
            server_risk_reason: None,
            data_risk: RiskLevel::None,
            data_risk_reason: None,
        }
    }
}

/// Classifies `command` into `acc` (keeping the highest level per axis) and
/// then, issue #88, the code argument(s) of every shell/interpreter `-c`
/// call found in it — `bash -c 'shutdown now'`, `sudo sh -c "cat
/// /etc/shadow"`, `env bash -c '…'` — with the same segmenting,
/// normalisation and patterns. Without this the start-anchored patterns
/// never see the wrapped command, and a red command was shown as "no risk".
///
/// The extraction is the filter engine's own, so both consumers agree on
/// what counts as `-c` code: the union of `extract_shell_c_style_codes`
/// (whole-command path) and, issue #126, the code `program_source` finds
/// (the engine's per-segment path), which knows every shell family the
/// engine does — `ksh -c`, `fish --command`, `tcsh -c`, versioned names
/// such as `bash5`/`zsh-5.9` and unknown `*sh` names. Nested calls
/// (`bash -c "sh -c 'reboot'"`) are unwrapped level by level up to
/// [`MAX_SUBSTITUTION_DEPTH`], the same cap the filter engine and
/// `segment_command` use; beyond it the remaining code is not unwrapped
/// further (no unbounded recursion). The outer levels are still rated, so
/// the result is never lower than without the unwrapping.
pub(super) fn classify_into(command: &str, depth: usize, acc: &mut RiskAccumulator) {
    let mut segments = segment_command(command);
    // Zusätzlich das unzerlegte Gesamtkommando prüfen: `scan_top_level_
    // segments` (`filter::parser`) verfolgt nur `(`/`)`, keine `{`/`}` —
    // ein Muster wie die klassische Fork-Bombe `:(){ :|:& };:`, dessen
    // `|`/`;` innerhalb der `{}`-Klammern liegen, wird deshalb an
    // genau diesen Zeichen mit-aufgetrennt, obwohl es fachlich ein
    // einzelnes Kommando ist. Ein per-Segment-Match allein würde ein
    // extra/exakt formuliertes Muster für so einen Fall daher nie
    // treffen; das volle Kommando zusätzlich zu prüfen fängt das aber
    // ohne eine (hier nicht gewollte) Änderung an `filter::parser`
    // selbst auf.
    // Issue #1208: also in its original case, since `sudo` options are
    // case-sensitive (`-H` takes no value, `-h` does).
    segments.push(command.to_string());
    segments.push(command.to_lowercase());
    // Issue #433: unsplittable text (here-doc operator, unbalanced quotes)
    // is one block above; also rate its naive fragments so `rm;<<` is never
    // lower than `rm`.
    // The shell still runs the command substitutions of such text; they
    // are rated below like `-c` code, as the filter engine evaluates them.
    let mut substitutions = Vec::new();
    for fragment in ambiguous_text_fragments(command) {
        substitutions.extend(strip_substitutions(&fragment).1);
        let lower = fragment.to_lowercase();
        segments.extend([fragment, lower]);
    }
    let resolved = resolved_forms(command, &segments);
    let segments = rate_segments(segments, resolved, acc);
    if acc.server_risk < RiskLevel::Red && dd_writes_relative_device(command, &segments) {
        acc.server_risk = RiskLevel::Red;
        acc.server_risk_reason = Some(DD_DEVICE_REASON);
    }

    // Issue #1232: the whitespace-based resolver above cannot see through
    // quoted wrapper arguments; the quote-aware walk can (escalation only).
    if depth == 0
        && acc.server_risk < RiskLevel::Red
        && command.to_lowercase().contains("sftp-server")
        && quoted_sftp_server_invocation(command)
    {
        acc.server_risk = RiskLevel::Red;
        acc.server_risk_reason = Some(SFTP_SERVER_RED_REASON);
    }

    if depth >= MAX_SUBSTITUTION_DEPTH {
        return;
    }
    // De-duplicated (ignoring case) before recursing: the raw segment, the
    // whole command and their resolved forms usually yield the same code,
    // and recursing once per copy would multiply the work at every nesting
    // level. Issue #1208: taken from the original text first, so the copy
    // kept resolves `sudo -H reboot` with its real options; the lower-cased
    // text still adds what only it yields (`BASH -C …`).
    let mut codes: Vec<String> = Vec::new();
    for code in substitutions {
        if !code.trim().is_empty() && !codes.contains(&code) {
            codes.push(code);
        }
    }
    let texts: Vec<String> = segments
        .iter()
        .flat_map(|s| [s.clone(), s.to_lowercase()])
        .collect();
    let found = texts.iter().flat_map(|text| {
        let from_segment_path = match program_source(text) {
            Some(ProgramSource::Code(found)) => found,
            _ => Vec::new(),
        };
        extract_shell_c_style_codes(text)
            .into_iter()
            .chain(from_segment_path)
    });
    // Also the command lines of `watch`, `su -c`, `ssh host …` and the like.
    for code in found.chain(runner_commands(&texts).codes) {
        let lower = code.to_lowercase();
        if !code.trim().is_empty() && !codes.iter().any(|c| c.to_lowercase() == lower) {
            codes.push(code);
        }
    }
    for code in &codes {
        classify_into(code, depth + 1, acc);
    }
}

/// Rates `segments` plus `resolved` (their resolved forms) and the
/// trailing-space forms of both against both pattern lists into `acc`;
/// returns all forms that were rated.
fn rate_segments(
    mut segments: Vec<String>,
    resolved: Vec<String>,
    acc: &mut RiskAccumulator,
) -> Vec<String> {
    // Unabhängiger Review-Pass (Spec 0026): ohne dieselbe Normalisierung,
    // die die Filter-Engine für ihre eigene Hard-Blacklist anwendet
    // (`resolve_effective_command` — wiederholtes Entfernen von
    // `sudo`/`doas`/Wrapper-Präfixen und Variablen-Zuweisungen), sind
    // fast alle Risiko-Muster durch ein vorangestelltes `sudo`/`env`/
    // `bash -c` wirkungslos, weil sie am Anfang verankert sind (z. B.
    // die Daten-Risiko-Regexes `^(?:cat|less|head|tail|...)`,
    // Server-Risiko-Muster wie `shutdown*`/`kill *`) — empirisch
    // verifiziert: `sudo cat /etc/shadow` klassifizierte zuvor als "kein
    // Risiko" statt "Daten Rot", obwohl genau das die praktisch
    // häufigere UND gefährlichere Form ist. Zusätzlich zum rohen Segment
    // auch die aufgelöste Form prüfen — dasselbe Dual-Text-Muster wie
    // ADR 0002, hier für die Risiko-Einschätzung statt für Regeln.
    segments.extend(resolved);
    // Issue #1725 (ADR 0167): quote- and escape-free forms (with their
    // wrapper-resolved forms), rated for the server axis only (a match can
    // only raise the rating). They catch `fi"nd" . -delete`,
    // `zfs des\troy` and `drop\ table t`, which the quote-sensitive
    // patterns miss. A set, because the raw, lower-case, resolved and
    // whole-command forms mostly strip to the same text.
    let unquoted: std::collections::BTreeSet<String> = segments
        .iter()
        .filter(|segment| segment.contains(['\'', '"', '\\']))
        .map(|segment| strip_quotes(&segment.to_lowercase()))
        .flat_map(|stripped| [resolve_effective_command(&stripped), stripped])
        .collect();
    // Trailing-space form (issue #374): `segment_command` trims every
    // segment, so `rm  ` inside a chain reaches the patterns as `rm`,
    // while the same text classified alone matches the `rm *` glob. Also
    // match each segment with exactly one trailing space so chaining can
    // never rate a command lower than the command on its own.
    let padded: Vec<String> = segments
        .iter()
        .filter(|segment| !segment.is_empty() && !segment.ends_with(char::is_whitespace))
        .map(|segment| format!("{segment} "))
        .collect();
    segments.extend(padded);

    for stripped in &unquoted {
        if let Some((level, reason)) = best_match(server_risk_patterns(), stripped) {
            if level > acc.server_risk {
                acc.server_risk = level;
                acc.server_risk_reason = Some(reason);
            }
        }
        if acc.server_risk < RiskLevel::Red && destructive_sql(stripped) {
            acc.server_risk = RiskLevel::Red;
            acc.server_risk_reason = Some(SQL_DESTRUCTIVE_REASON);
        }
    }

    for segment in &segments {
        // Wie die Hard-Blacklist der Filter-Engine (s.
        // `filter::blacklist`-Modul-Kommentar) case-insensitiv über
        // Lowercasing statt eines `case_insensitive`-Glob-Builders —
        // dieselbe, bereits etablierte Konvention.
        let lower = segment.to_lowercase();

        if let Some((level, reason)) = best_match(server_risk_patterns(), &lower) {
            if level > acc.server_risk {
                acc.server_risk = level;
                acc.server_risk_reason = Some(reason);
            }
        }
        if let Some((level, reason)) = best_match(data_risk_patterns(), &lower) {
            if level > acc.data_risk {
                acc.data_risk = level;
                acc.data_risk_reason = Some(reason);
            }
        }
        if acc.server_risk < RiskLevel::Red && destructive_sql(&lower) {
            acc.server_risk = RiskLevel::Red;
            acc.server_risk_reason = Some(SQL_DESTRUCTIVE_REASON);
        }
        if acc.data_risk < RiskLevel::Red && glob_reads_private_key(&lower) {
            acc.data_risk = RiskLevel::Red;
            acc.data_risk_reason =
                Some("Zugriff auf eine SSH-Private-Key-Datei per Platzhalter (id_*)");
        }
    }
    segments
}

const DD_DEVICE_REASON: &str = "Direktes Schreiben auf ein Blockgerät (dd of=/dev/...)";

/// Issue #1725: `cd /dev && dd if=x of=sdb` writes a block device through a
/// relative path. Rated when a `cd` of the command leads into a `dev`
/// directory (any path component named `dev`, `..` is not resolved) and a
/// `dd` segment has a relative `of=` target. A `cd` whose target cannot be
/// determined does not count here (it would rate every `dd of=file` after
/// `cd "$dir"`); the absolute form is covered by the `dd` pattern.
fn dd_writes_relative_device(command: &str, segments: &[String]) -> bool {
    static DD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let dd = DD.get_or_init(|| {
        regex::Regex::new(r#"^(?:\S*/)?dd[\s<>](?:.*\s)?["']?of=["']?[^/~\s"'$]"#)
            .expect("builtin dd pattern is valid")
    });
    segments
        .iter()
        .any(|segment| dd.is_match(&segment.to_lowercase()))
        && cd_prefixes(command)
            .is_some_and(|prefixes| prefixes.iter().any(|p| p.split('/').any(|c| c == "dev")))
}

/// Ergebnis der Secret-Pfad- bzw. `sftp-server`-Prüfung (Issue #109).
/// Beide Varianten eskalieren gleich (`AutoExec` → `Confirm`); sie
/// unterscheiden nur den Grund, den der Bestätigungsdialog nennt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandCheckFinding {
    /// Die Prüfung hat einen Treffer gefunden.
    Match(&'static str),
    /// Das Kommando ließ sich nicht prüfen (Längen- oder
    /// Verschachtelungsgrenze) — fail-safe wie ein Treffer behandelt.
    NotAssessable(&'static str),
}

impl CommandCheckFinding {
    /// Die deutsche Begründung, unabhängig von der Variante.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Match(reason) | Self::NotAssessable(reason) => reason,
        }
    }

    /// `true`, wenn das Kommando nicht geprüft werden konnte.
    pub fn is_not_assessable(&self) -> bool {
        matches!(self, Self::NotAssessable(_))
    }
}

const SFTP_SERVER_RED_REASON: &str =
    "Startet sftp-server (mit sudo: Dateizugriff mit Root-Rechten)";

/// ADR 0058 §8 (Entscheidung, 2026-09-21): liefert eine Begründung,
/// wenn `command` `sftp-server` aufruft. Der Aufrufer
/// (`app-shell::orchestration::handle_action_proposed`) macht aus
/// `AutoExec` dann immer `Confirm` — auch gegen eine Allow-Regel.
///
/// Wie bei [`secret_path_read_reason`] als ODER aufgebaut: (a) das
/// Rot-Muster des Risiko-Klassifizierers, unverändert, pro Teilkommando und
/// in der aufgelösten Form; ODER (b) eine breitere Wort-Prüfung —
/// quote-bewusst, auch hinter Wrappern (`env`, `timeout`, `nohup` …), in
/// Code-Strings einer weiteren Shell (`sh -c '…'`, `ssh h '…'`) und bei
/// Übergabe per Pipe an eine Shell. Die Erweiterung kann so nie weniger
/// erkennen als das Rot-Muster. Bloße Erwähnungen (`ls`, `grep`, `which`,
/// `cat` auf den Pfad) lösen nichts aus.
pub fn sftp_server_invocation_reason(command: &str) -> Option<CommandCheckFinding> {
    const REASON: &str = SFTP_SERVER_RED_REASON;
    if exceeds_command_length_limit(command, DEFAULT_MAX_COMMAND_LENGTH) {
        return Some(CommandCheckFinding::NotAssessable(
            "Kommando zu lang für eine Prüfung auf sftp-server-Aufrufe",
        ));
    }
    static INVOCATION: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let invocation = INVOCATION.get_or_init(|| {
        regex::Regex::new(SFTP_SERVER_INVOCATION)
            .expect("eingebautes sftp-server-Muster ist gültig")
    });
    // (a) Rot-Muster, wie der Klassifizierer es anwendet.
    let mut segments = segment_command(command);
    segments.push(command.to_string());
    // The resolved form splits on whitespace and so cannot tell a quoted
    // sudo option argument (`sudo -p 'sftp-server' ls`) from the command.
    // Quoted segments are covered by the quote-aware word check (b) instead
    // (Issue #1208).
    let resolved: Vec<String> = segments
        .iter()
        .filter(|segment| !segment.contains(['\'', '"']))
        .map(|segment| resolve_effective_command(segment))
        .collect();
    segments.extend(resolved);
    if segments
        .iter()
        .any(|segment| invocation.is_match(&segment.to_lowercase()))
    {
        return Some(CommandCheckFinding::Match(REASON));
    }
    // Quoted commands: the quote-aware walk finds the effective command
    // (Issue #1232).
    if quoted_sftp_server_invocation(command) {
        return Some(CommandCheckFinding::Match(REASON));
    }
    // (b) Wort-Prüfung.
    match sftp_server_word_check(command, 0) {
        WordCheck::Found => Some(CommandCheckFinding::Match(REASON)),
        WordCheck::TooDeep => Some(CommandCheckFinding::NotAssessable(
            "Zu tief verschachtelte Shell-Aufrufe für eine Prüfung auf sftp-server-Aufrufe",
        )),
        WordCheck::Clean => None,
    }
}

/// Spec 0068, Teil 2: liefert eine Begründung, wenn `command` den Inhalt
/// eines Secret-Pfads in die Ausgabe bringt (oder vom Server wegträgt). Der
/// Aufrufer (`app-shell::orchestration::handle_action_proposed`) macht aus
/// `AutoExec` dann **immer** `Confirm` — auch wenn eine Allow-Regel greift
/// —, reine Eskalation wie bei Spec 0039. Eine `Deny`-Entscheidung bleibt
/// unberührt.
///
/// **Nie schwächer als die erste Fassung** (zweite Review-Runde, ERHÖHT):
/// die erste Fassung ([`first_version_secret_read_reason`]) läuft
/// unverändert weiter; die erweiterte Prüfung
/// ([`extended_secret_read_reason`]) kommt nur hinzu. Eine Umstellung der
/// erweiterten Prüfung kann so nie etwas durchlassen, das vorher
/// eskaliert wurde.
pub fn secret_path_read_reason(command: &str) -> Option<CommandCheckFinding> {
    first_version_secret_read_reason(command).or_else(|| extended_secret_read_reason(command))
}

/// Erste Fassung (Commit `8817a6f`), wörtlich: Lesebefehl am Anfang eines
/// Teilkommandos + Secret-Pfad, `-exec`/`xargs` mit Secret-Hinweis,
/// Platzhalter auf Punktdateien/Secret-Hinweise.
fn first_version_secret_read_reason(command: &str) -> Option<CommandCheckFinding> {
    if exceeds_command_length_limit(command, DEFAULT_MAX_COMMAND_LENGTH) {
        return Some(CommandCheckFinding::NotAssessable(
            "Kommando zu lang für eine Prüfung auf Secret-Pfade",
        ));
    }

    let mut segments = segment_command(command);
    segments.push(command.to_string());
    let resolved = resolved_forms(command, &segments);
    segments.extend(resolved);

    static READ_START: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static EXEC_READ: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let read_start = READ_START.get_or_init(|| {
        regex::Regex::new(&format!(r"^\s*{SECRET_READ_COMMANDS}\b"))
            .expect("eingebautes Lesebefehl-Muster ist gültig")
    });
    let exec_read = EXEC_READ.get_or_init(|| {
        regex::Regex::new(&format!(
            r"(?:-exec|-execdir|xargs)(?:\s+-\S+)*\s+(?:sudo\s+)?{SECRET_READ_COMMANDS}\b"
        ))
        .expect("eingebautes exec-/xargs-Muster ist gültig")
    });

    let normalize = |text: &str| -> String {
        text.to_lowercase()
            .chars()
            .filter(|c| !matches!(c, '\'' | '"' | '\\'))
            .collect()
    };
    let full = normalize(command);

    for segment in &segments {
        let normalized = normalize(segment);
        if exec_read.is_match(&normalized) && SECRET_PATH_HINTS.iter().any(|h| full.contains(h)) {
            return Some(CommandCheckFinding::Match(
                "Liest Dateien per -exec/xargs aus einem Secret-Pfad",
            ));
        }
        if !read_start.is_match(&normalized) {
            continue;
        }
        if let Some((_, reason)) = secret_path_patterns()
            .iter()
            .find(|(pattern, _)| pattern.is_match(&normalized))
        {
            return Some(CommandCheckFinding::Match(reason));
        }
        let globbed_secret = normalized.split_whitespace().skip(1).any(|arg| {
            let has_glob = arg.contains(['*', '?', '[', '{']);
            let last = arg.rsplit('/').next().unwrap_or(arg);
            has_glob
                && (last.starts_with('.')
                    || arg.starts_with('~')
                    || arg.starts_with("$home")
                    || arg.starts_with("/root")
                    || SECRET_PATH_HINTS.iter().any(|h| arg.contains(h)))
        });
        if globbed_secret {
            return Some(CommandCheckFinding::Match(
                "Lesebefehl mit Platzhalter auf einen möglichen Secret-Pfad",
            ));
        }
    }
    None
}

/// Erweiterte Prüfung (spec-reviewer-Funde, ERHÖHT). Pro Teilkommando
/// (dieselbe Zerlegung wie die erste Fassung), auf quote-bewusst zerlegten
/// Wörtern mit lexikalisch normalisierten Pfaden (`//`, `/./`, `x/../`).
/// Eskaliert, wenn:
/// - ein Lesebefehl an **beliebiger** Stelle steht (hinter `docker exec`,
///   `sudo -iu`, `timeout -s`, als `/bin/cat`, `(cat …)`) und ein
///   Secret-Pfad vorkommt;
/// - ein Secret-Pfad (auch per Platzhalter) per `<` umgeleitet oder nach
///   `/dev/stdout`, `/dev/fd/…`, `/dev/pts/…`, `/proc/…/fd/…`, `/dev/tty`
///   geschrieben wird — bei jedem Befehl (`cp ~/.ssh/id_rsa /dev/stdout`);
/// - massenhaft gelesen wird (rekursives `grep` auch mit abgekürzten
///   Langoptionen, `rg`/`ag`/`ack`/`rgrep`, `-exec`/`xargs`, `xargs -a`);
/// - ein Wort eine nicht in einfachen Quotes stehende Variable oder
///   Kommando-Substitution enthält, oder ein `cd`-Ziel nicht prüfbar ist;
/// - ein **ungequoteter** Platzhalter im Verzeichnisteil steht oder den
///   letzten Pfadteil auf einen bekannten Secret-Dateinamen abbilden kann
///   (gequotete Platzhalter expandiert die Shell nicht — `sed 's/a.*/b/'`
///   bleibt unbehelligt);
/// - ein relativer Pfad zusammen mit einem `cd`-Ziel einen Secret-Pfad
///   ergibt (`cd /etc && cat shadow`);
/// - das Kommando zu lang für die Prüfung ist.
///
/// **Grenzen (ehrlich, bewusst)**: rein lexikalisch und pro Aktion — ein
/// Arbeitsverzeichnis aus einer früheren Aktion ist unbekannt. Nicht
/// erkannt werden Symlinks (`ln -s ~/.ssh/id_rsa x; cat x`), Programme
/// außerhalb der Liste (Skriptsprachen mit Dateinamen, `tar`), Kodierungen
/// und Umwege über eine zuvor unverdächtig kopierte Datei. Inline-Code
/// (`python -c`, `bash -c`, `$(…)`) setzt die Filter-Engine ohnehin auf
/// Bestätigung; Redaction bleibt die weitere Schicht.
fn extended_secret_read_reason(command: &str) -> Option<CommandCheckFinding> {
    extended_secret_read_reason_in(command, &[], 0, &NestedBudget::default())
}

/// Laufzeitschutz für die Rekursion in Code-Strings: jeder Code-String
/// wird nur einmal geprüft (er taucht im Teilkommando, im Gesamtkommando
/// und in der aufgelösten Form auf), die Gesamtzahl ist begrenzt.
#[derive(Default)]
struct NestedBudget {
    checks: std::cell::Cell<usize>,
    seen: std::cell::RefCell<std::collections::HashSet<String>>,
}

/// Obergrenze für rekursive Prüfungen von Code-Strings je Kommando — darüber
/// wird eskaliert statt weiter zu zerlegen (Laufzeitschutz, fail-safe).
const MAX_NESTED_CHECKS: usize = 64;

/// Programme, die ihre Argumente (auch gequotete) an eine weitere Shell
/// geben — dort expandieren Platzhalter doch (dritte Review-Runde:
/// `watch 'cat /etc/sha*'`, `ssh h cat '/etc/sha*'`).
pub(super) const RESHELL_COMMANDS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "eval",
    "watch",
    "ssh",
    "su",
    "runuser",
    "script",
    "tmux",
    "screen",
    "kubectl",
    "docker",
    "podman",
    "flock",
    "parallel",
    "nsenter",
    "chroot",
    "systemd-run",
    // vierte Review-Runde
    "csh",
    "tcsh",
    "ash",
    "mksh",
    "pdsh",
    "ansible",
    "machinectl",
    "mosh",
    "at",
    "batch",
];

/// Archivierer/Kopierer, die ein ganzes Verzeichnis einpacken bzw.
/// übertragen können (`tar cf - ~/.ssh | base64`).
const ARCHIVE_COMMANDS: &[&str] = &["tar", "zip", "cpio", "7z", "rsync", "scp"];

/// Wie [`extended_secret_read_reason`], mit geerbten `cd`-Präfixen und
/// Rekursionstiefe für Code-Strings einer weiteren Shell.
fn extended_secret_read_reason_in(
    command: &str,
    inherited_prefixes: &[String],
    depth: usize,
    budget: &NestedBudget,
) -> Option<CommandCheckFinding> {
    if exceeds_command_length_limit(command, DEFAULT_MAX_COMMAND_LENGTH) {
        return Some(CommandCheckFinding::NotAssessable(
            "Kommando zu lang für eine Prüfung auf Secret-Pfade",
        ));
    }
    budget.checks.set(budget.checks.get() + 1);
    if depth > 3 || budget.checks.get() > MAX_NESTED_CHECKS {
        return Some(CommandCheckFinding::NotAssessable(
            "Zu tief verschachtelte Shell-Aufrufe für eine Prüfung auf Secret-Pfade",
        ));
    }

    let mut segments = segment_command(command);
    segments.push(command.to_string());
    let resolved = resolved_forms(command, &segments);
    segments.extend(resolved);

    let cd_prefixes = cd_prefixes(command).map(|mut prefixes| {
        prefixes.extend(inherited_prefixes.iter().cloned());
        prefixes.sort();
        prefixes.dedup();
        prefixes
    });

    for segment in &segments {
        let lower = segment.to_lowercase();
        let stripped = strip_quotes(&lower);
        let concrete =
            secret_path_match(&normalize_path(&stripped)).or_else(|| secret_path_match(&stripped));
        let mut words = shell_words(&lower);
        // In einer weiteren Shell expandieren auch gequotete Platzhalter —
        // aber nur für die Wörter NACH dem weitergebenden Programm in
        // derselben Pipeline-Stufe (vierte Review-Runde: `docker logs web |
        // sed 's/.*x//'` ist kein Fall). Ein mehrwortiger Code-String ist
        // selbst ein Kommando; er wird im ganzen Teilkommando geprüft, damit
        // auch `echo '…' | sh` erfasst bleibt.
        let is_reshell = |word: &ShellWord| {
            RESHELL_COMMANDS.contains(&word.text.rsplit('/').next().unwrap_or(&word.text))
        };
        if words.iter().any(is_reshell) {
            let mut in_scope = false;
            for word in &mut words {
                if word.stage_start {
                    in_scope = false;
                }
                if is_reshell(word) {
                    in_scope = true;
                    continue;
                }
                if in_scope && word.text.contains(['*', '?', '[', '{']) {
                    word.unquoted_glob = true;
                }
            }
            for word in words
                .iter()
                .filter(|word| word.text.contains(char::is_whitespace))
            {
                if !budget.seen.borrow_mut().insert(word.text.clone()) {
                    continue;
                }
                if let Some(reason) = extended_secret_read_reason_in(
                    &word.text,
                    cd_prefixes.as_deref().unwrap_or(&[]),
                    depth + 1,
                    budget,
                )
                .or_else(|| first_version_secret_read_reason(&word.text))
                {
                    return Some(reason);
                }
            }
        }

        // Ohne bestimmbare `cd`-Präfixe trotzdem prüfen (vierte Runde): mit
        // den festen Stellvertreter-Verzeichnissen.
        let prefixes_for_globs = cd_prefixes.as_deref().unwrap_or(&[]);
        let globbed = words.iter().find_map(|word| {
            word.unquoted_glob
                .then(|| glob_may_hit_secret(word_value(&word.text), prefixes_for_globs))
                .flatten()
        });
        let outputs = lower.contains('<')
            || STDOUT_TARGETS
                .iter()
                .any(|target| stripped.contains(target));
        if let Some(reason) = concrete.or(globbed) {
            if outputs {
                return Some(CommandCheckFinding::Match(reason));
            }
        }
        if outputs && cd_prefixes.is_none() && words.iter().any(|word| word.unquoted_glob) {
            return Some(CommandCheckFinding::Match(
                "Umleitung mit Platzhalter nach nicht prüfbarem Verzeichniswechsel",
            ));
        }
        if reads_file_via_xargs(&words) {
            return Some(CommandCheckFinding::Match(
                "xargs liest Argumente aus einer Datei – Inhalt nicht vorab prüfbar",
            ));
        }

        let Some(reader) = words.iter().position(|word| is_read_command(&word.text)) else {
            continue;
        };
        if let Some(reason) = concrete {
            return Some(CommandCheckFinding::Match(reason));
        }
        let reader_name = words[reader].text.rsplit('/').next().unwrap_or("");
        if ARCHIVE_COMMANDS.contains(&reader_name)
            && words
                .iter()
                .any(|word| is_secret_directory(&normalize_path(&word.text)))
        {
            return Some(CommandCheckFinding::Match(
                "Packt oder überträgt ein Verzeichnis mit Zugangsdaten",
            ));
        }
        if is_bulk_read(&words, reader) {
            return Some(CommandCheckFinding::Match(
                "Liest Dateien rekursiv bzw. per -exec/xargs – Inhalt nicht vorab prüfbar",
            ));
        }
        let Some(cd_prefixes) = cd_prefixes.as_deref() else {
            return Some(CommandCheckFinding::Match(
                "Lesebefehl nach Verzeichniswechsel in ein nicht prüfbares Ziel",
            ));
        };
        for (index, word) in words.iter().enumerate() {
            if index == reader {
                continue;
            }
            if word.expands || word.text.contains('`') {
                return Some(CommandCheckFinding::Match(
                    "Lesebefehl mit Variable im Pfad – Ziel nicht prüfbar",
                ));
            }
            if word.text.starts_with('-') && !word.text.contains('=') {
                continue;
            }
            let arg = word_value(&word.text);
            if arg.is_empty() {
                continue;
            }
            if word.unquoted_glob {
                if let Some(reason) = glob_may_hit_secret(arg, cd_prefixes) {
                    return Some(CommandCheckFinding::Match(reason));
                }
            }
            if !arg.starts_with(['/', '~']) {
                for prefix in cd_prefixes {
                    let joined = normalize_path(&format!("{prefix}{arg}"));
                    if let Some(reason) = secret_path_match(&joined) {
                        return Some(CommandCheckFinding::Match(reason));
                    }
                }
            }
        }
    }
    None
}

/// Ausgabe-Ziele, über die auch ein reines Kopieren den Inhalt ausgibt.
const STDOUT_TARGETS: &[&str] = &[
    "/dev/stdout",
    "/dev/stderr",
    "/dev/fd/",
    "/dev/pts/",
    "/dev/tty",
    "/proc/",
];

/// Ein Shell-Wort nach Quote-Auflösung (kleingeschrieben).
#[derive(Default)]
pub(super) struct ShellWord {
    pub(super) text: String,
    /// Ein Platzhalter außerhalb von Quotes — nur dann expandiert die Shell.
    unquoted_glob: bool,
    /// `$` außerhalb einfacher Quotes — Variable/Substitution.
    expands: bool,
    /// Erstes Wort nach `|`, `;`, `&`, `(`, `)` bzw. am Anfang.
    pub(super) stage_start: bool,
}

/// Ein ganzes Verzeichnis mit Zugangsdaten (`~/.ssh`, `.gnupg`, `.aws`,
/// `.kube`, `.docker`, `.azure`, `.terraform.d`, `.config/gcloud`,
/// `/etc/ssl/private`).
fn is_secret_directory(word: &str) -> bool {
    let trimmed = word.trim_end_matches('/');
    [
        ".ssh",
        ".gnupg",
        ".aws",
        ".kube",
        ".docker",
        ".azure",
        ".terraform.d",
        ".config/gcloud",
    ]
    .iter()
    .any(|dir| trimmed == *dir || trimmed.ends_with(&format!("/{dir}")))
        || trimmed.ends_with("/etc/ssl/private")
}

/// Beginnt ein neues Wort (erstes Zeichen nach einem Trenner): übernimmt,
/// ob es eine neue Pipeline-Stufe eröffnet.
fn start_word(current: &mut ShellWord, in_word: &mut bool, next_stage: &mut bool) {
    if !*in_word {
        current.stage_start = *next_stage;
        *next_stage = false;
        *in_word = true;
    }
}

/// Zerlegt ein (kleingeschriebenes) Teilkommando in Wörter wie die Shell:
/// Quotes und Backslashes werden aufgelöst, Trenner sind ungequotete
/// Leerzeichen und `< > | ; & ( )`.
pub(super) fn shell_words(segment: &str) -> Vec<ShellWord> {
    let mut words = Vec::new();
    let mut current = ShellWord::default();
    let mut in_word = false;
    let mut next_stage = true;
    let mut quote: Option<char> = None;
    let mut chars = segment.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    current.text.push(c);
                }
            }
            Some(_) => match c {
                '"' => quote = None,
                '\\' => {
                    if let Some(next) = chars.next() {
                        current.text.push(next);
                    }
                }
                _ => {
                    if c == '$' || c == '`' {
                        current.expands = true;
                    }
                    current.text.push(c);
                }
            },
            None => match c {
                '\'' | '"' => {
                    start_word(&mut current, &mut in_word, &mut next_stage);
                    quote = Some(c);
                }
                '\\' => {
                    start_word(&mut current, &mut in_word, &mut next_stage);
                    if let Some(next) = chars.next() {
                        current.text.push(next);
                    }
                }
                c if c.is_whitespace() || matches!(c, '<' | '>' | '|' | ';' | '&' | '(' | ')') => {
                    if in_word {
                        words.push(std::mem::take(&mut current));
                        in_word = false;
                    }
                    if matches!(c, '|' | ';' | '&' | '(' | ')') {
                        next_stage = true;
                    }
                }
                _ => {
                    start_word(&mut current, &mut in_word, &mut next_stage);
                    if matches!(c, '*' | '?' | '[' | '{') {
                        current.unquoted_glob = true;
                    }
                    if c == '$' || c == '`' {
                        current.expands = true;
                    }
                    current.text.push(c);
                }
            },
        }
    }
    if in_word {
        words.push(current);
    }
    words
}

/// Wert eines Worts: `--opt=wert`/`if=wert` → `wert`, Pfad normalisiert.
fn word_value(text: &str) -> &str {
    text.split_once('=').map_or(text, |(_, value)| value)
}

fn strip_quotes(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\'))
        .collect()
}

/// Normalises path-like parts inside whole command text (regex based, stops
/// at shell separators). Deliberately separate from the path normaliser of the
/// filter/execution path, `filter::normalize_lexical_path`, which takes one
/// path string.
///
/// `//` → `/`, `/./` → `/`, `x/../` → `` (wiederholt, rein lexikalisch).
/// Pfadteile enthalten keine Shell-Trenner (`credentials</../dev/null`
/// darf `credentials` nicht wegkürzen — zweite Review-Runde).
fn normalize_path(text: &str) -> String {
    static PARENT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let parent = PARENT.get_or_init(|| {
        regex::Regex::new(r"(?P<keep>^|/)(?P<name>[^/\s<>|&;()]+)/\.\.(?:/|$)")
            .expect("eingebautes Pfad-Muster ist gültig")
    });
    let mut current = text.to_string();
    loop {
        let mut next = current.replace("//", "/").replace("/./", "/");
        if let Some(caps) = parent
            .captures_iter(&next)
            .find(|caps| &caps["name"] != "..")
        {
            let whole = caps.get(0).expect("Gesamttreffer existiert");
            let keep = caps["keep"].to_string();
            next = format!("{}{keep}{}", &next[..whole.start()], &next[whole.end()..]);
        }
        if next == current {
            return current;
        }
        current = next;
    }
}

/// Konkreter Secret-Pfad im Text (Musterliste + Dateien in `~/.ssh`).
fn secret_path_match(text: &str) -> Option<&'static str> {
    if let Some((_, reason)) = secret_path_patterns()
        .iter()
        .find(|(pattern, _)| pattern.is_match(text))
    {
        return Some(reason);
    }
    // Private Schlüssel in `~/.ssh` heißen nicht immer `id_*` (`deploy_key`,
    // `github_ed25519`) — jede Datei dort außer den bekannt öffentlichen.
    text.match_indices(".ssh/").find_map(|(index, _)| {
        let rest = &text[index + ".ssh/".len()..];
        let name: String = rest
            .chars()
            .take_while(|c| {
                !c.is_whitespace() && !matches!(c, ';' | '|' | '&' | ')' | '<' | '>' | '\'' | '"')
            })
            .collect();
        let harmless = name.is_empty()
            || name.contains(['*', '?', '[', '{'])
            || name.ends_with(".pub")
            || matches!(
                name.as_str(),
                "known_hosts"
                    | "known_hosts.old"
                    | "authorized_keys"
                    | "authorized_keys2"
                    | "config"
            );
        (!harmless).then_some("Liest eine Datei aus ~/.ssh (möglicher privater Schlüssel)")
    })
}

fn is_read_command(word: &str) -> bool {
    static READ: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let read = READ.get_or_init(|| {
        regex::Regex::new(&format!(r"^{SECRET_READ_COMMANDS}$"))
            .expect("eingebautes Lesebefehl-Muster ist gültig")
    });
    let trimmed = word.trim_start_matches(['{', '!']);
    let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
    read.is_match(name)
}

/// `xargs -a datei` / `--arg-file=datei` liest eine Datei.
fn reads_file_via_xargs(words: &[ShellWord]) -> bool {
    words
        .iter()
        .any(|word| word.text.rsplit('/').next() == Some("xargs"))
        && words.iter().any(|word| {
            word.text == "-a"
                || word.text.starts_with("--arg")
                || (word.text.starts_with("-a") && !word.text.starts_with("--"))
        })
}

/// Rekursives oder per `-exec`/`xargs` verteiltes Lesen.
fn is_bulk_read(words: &[ShellWord], reader: usize) -> bool {
    if words.iter().any(|word| {
        matches!(
            word.text.rsplit('/').next(),
            Some("xargs" | "-exec" | "-execdir" | "-ok" | "-okdir" | "parallel")
        )
    }) {
        return true;
    }
    // `fd … -x/-X/--exec cat`
    if words
        .iter()
        .any(|word| matches!(word.text.rsplit('/').next(), Some("fd" | "fdfind")))
        && words
            .iter()
            .any(|word| matches!(word.text.as_str(), "-x" | "-X" | "--exec" | "--exec-batch"))
    {
        return true;
    }
    let text = &words[reader].text;
    let name = text.rsplit('/').next().unwrap_or(text);
    if matches!(name, "rg" | "ag" | "ack" | "rgrep") {
        return true;
    }
    matches!(name, "grep" | "egrep" | "fgrep" | "zgrep" | "ugrep")
        && words[reader + 1..]
            .iter()
            .enumerate()
            .any(|(offset, word)| {
                let token = word.text.as_str();
                // getopt akzeptiert eindeutige Präfixe (`--rec`, `--dir=rec`,
                // `--deref`) — im Zweifel als rekursiv werten.
                token.starts_with("--rec")
                    || token.starts_with("--der")
                    || token.starts_with("--dir")
                    // `-d recurse`, auch kombiniert (`-hd recurse`, `-drecurse`)
                    || (token.starts_with('-')
                        && !token.starts_with("--")
                        && (token.contains("drec")
                            || (token.ends_with('d')
                                && words
                                    .get(reader + 2 + offset)
                                    .is_some_and(|next| next.text.starts_with("rec")))))
                    || (token.starts_with('-')
                        && !token.starts_with("--")
                        && token[1..].chars().all(|c| c.is_ascii_alphanumeric())
                        && token.contains('r'))
            })
}

/// Platzhalter in einem Pfad: im Verzeichnisteil immer verdächtig; im
/// letzten Teil, wenn er einen bekannten Secret-Dateinamen trifft.
fn glob_may_hit_secret(arg: &str, cd_prefixes: &[String]) -> Option<&'static str> {
    const GLOB: [char; 4] = ['*', '?', '[', '{'];
    if !arg.contains(GLOB) {
        return None;
    }
    let arg_owned = normalize_path(arg);
    let arg = arg_owned.as_str();
    let (dir, last) = match arg.rsplit_once('/') {
        Some((dir, last)) => (Some(dir), last),
        None => (None, arg),
    };
    if glob_has_secret_hint(arg) {
        return Some("Lesebefehl mit Platzhalter auf einen möglichen Secret-Pfad");
    }
    if dir.is_some_and(|dir| dir.contains(GLOB)) {
        return Some("Lesebefehl mit Platzhalter im Verzeichnispfad");
    }
    let Some(last_regex) = glob_to_regex(last) else {
        return Some("Lesebefehl mit nicht prüfbarem Platzhalter");
    };
    let dir_part = dir.map(|dir| format!("{dir}/")).unwrap_or_default();
    let prefixes: Vec<String> = if arg.starts_with('/') {
        vec![dir_part]
    } else {
        cd_prefixes
            .iter()
            .map(String::as_str)
            .chain(SECRET_RELATIVE_PREFIXES.iter().copied())
            .map(|prefix| format!("{prefix}{dir_part}"))
            .collect()
    };
    SECRET_FILE_CANDIDATES
        .iter()
        .filter(|candidate| last_regex.is_match(candidate))
        .find_map(|candidate| {
            prefixes.iter().find_map(|prefix| {
                secret_path_match(&normalize_path(&format!("{prefix}{candidate}")))
            })
        })
}

/// Issue #1564: a read command whose last path part is a wildcard that can
/// match a private SSH key name (`id_*`, `backup_id_*`, `*_id_*`) is red data
/// risk. The pattern must name part of a key (`id_` or a key type) literally,
/// so `*`, `*.pub` and `known_hosts*` stay as they were. Input is lowercased.
fn glob_reads_private_key(segment: &str) -> bool {
    const GLOB: [char; 4] = ['*', '?', '[', '{'];
    let mut words = segment.split_whitespace();
    let Some(cmd) = words.next() else {
        return false;
    };
    if !matches!(
        cmd.rsplit('/').next().unwrap_or(cmd),
        "cat" | "less" | "head" | "tail" | "sftp-read" | "sftp-write"
    ) {
        return false;
    }
    words.flat_map(split_at_redirects).any(|word| {
        let word = word.trim_matches(|c| c == '"' || c == '\'' || c == ')' || c == '`');
        let last = word.rsplit('/').next().unwrap_or(word);
        if !last.contains(GLOB)
            || !["id_", "rsa", "ed25519", "ecdsa", "dsa"]
                .iter()
                .any(|lit| last.contains(lit))
        {
            return false;
        }
        let Some(re) = glob_to_regex(last) else {
            return false;
        };
        if SSH_KEY_GLOB_CANDIDATES.iter().any(|c| re.is_match(c)) {
            return true;
        }
        // Positional rule: a literal `id_` at the start of the last path part,
        // after `_`/`-`/`.`, or right after a glob construct (`*?]}`), whose
        // remainder can match `id_<key type>` (`backup_id_*`, `[!bx]_id_*`).
        last.match_indices("id_").any(|(i, _)| {
            let ok =
                last[..i].is_empty() || last[..i].ends_with(['_', '-', '.', '*', '?', ']', '}']);
            ok && glob_to_regex(&last[i..]).is_some_and(|rest| {
                ["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"]
                    .iter()
                    .any(|n| rest.is_match(n))
            })
        })
    })
}

/// Issue #1593: splits a word at every unquoted redirect operator (`<`, `>`)
/// and returns the non-empty parts, so `backup_id_*>/tmp/x` and
/// `<~/.ssh/backup_id_*` each judge the path part on its own.
fn split_at_redirects(word: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quote: Option<char> = None;
    let mut start = 0;
    for (i, c) in word.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '<' | '>') => {
                parts.push(&word[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&word[start..]);
    parts.retain(|p| !p.is_empty());
    parts
}

/// Heuristik der ersten Fassung: Platzhalter in einem Wort, das auf eine
/// Punktdatei, ein Home-Verzeichnis oder einen Secret-Hinweis zeigt.
fn glob_has_secret_hint(word: &str) -> bool {
    let last = word.rsplit('/').next().unwrap_or(word);
    word.contains(['*', '?', '[', '{'])
        && (last.starts_with('.')
            || word.starts_with('~')
            || word.starts_with("$home")
            || word.starts_with("/root")
            || SECRET_PATH_HINTS.iter().any(|hint| word.contains(hint)))
}

/// Shell-Glob eines Pfadteils als verankerte Regex (`*`, `?`, `[…]`,
/// `{a,b}`); `None` bei nicht auswertbarer Syntax (→ Aufrufer eskaliert).
fn glob_to_regex(glob: &str) -> Option<regex::Regex> {
    let mut pattern = String::from("^");
    let mut chars = glob.chars().peekable();
    let mut brace_depth = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '*' => pattern.push_str("[^/]*"),
            '?' => pattern.push_str("[^/]"),
            '[' => {
                pattern.push('[');
                if matches!(chars.peek(), Some('!' | '^')) {
                    chars.next();
                    pattern.push('^');
                }
                let mut closed = false;
                for inner in chars.by_ref() {
                    if inner == ']' {
                        closed = true;
                        break;
                    }
                    if matches!(inner, '\\' | '[' | '&' | '~') {
                        pattern.push('\\');
                    }
                    pattern.push(inner);
                }
                if !closed {
                    return None;
                }
                pattern.push(']');
            }
            '{' => {
                brace_depth += 1;
                pattern.push_str("(?:");
            }
            ',' if brace_depth > 0 => pattern.push('|'),
            '}' if brace_depth > 0 => {
                brace_depth -= 1;
                pattern.push(')');
            }
            other => pattern.push_str(&regex::escape(&other.to_string())),
        }
    }
    if brace_depth > 0 {
        return None;
    }
    pattern.push('$');
    regex::Regex::new(&pattern).ok()
}

/// Ziele von `cd`/`pushd` als Präfixe (`"/etc/"`), je Teilkommando; ohne
/// Ziel bzw. `~` das Home-Verzeichnis. `None`, wenn ein Ziel nicht prüfbar
/// ist (Variable, Platzhalter, Kommando-Substitution).
fn cd_prefixes(command: &str) -> Option<Vec<String>> {
    let mut prefixes = Vec::new();
    for segment in segment_command(command) {
        let words = shell_words(&segment.to_lowercase());
        let Some(first) = words.first() else { continue };
        if !matches!(first.text.as_str(), "cd" | "pushd") {
            continue;
        }
        let target = words[1..]
            .iter()
            .find(|word| !word.text.starts_with('-') || word.text == "-");
        match target {
            None => prefixes.push("~/".to_string()),
            Some(word) if word.expands || word.unquoted_glob || word.text.contains('`') => {
                return None;
            }
            Some(word) if word.text == "~" => prefixes.push("~/".to_string()),
            Some(word) if word.text == "-" => {}
            Some(word) => {
                let target = normalize_path(word.text.trim_end_matches('/'));
                // Mehrstufig: `cd /etc/ssl && cd private` → auch
                // `/etc/ssl/private/` (dritte Review-Runde).
                if !target.starts_with(['/', '~']) {
                    let chained: Vec<String> = prefixes
                        .iter()
                        .map(|prefix| format!("{prefix}{target}/"))
                        .collect();
                    prefixes.extend(chained);
                }
                prefixes.push(format!("{target}/"));
            }
        }
        prefixes.sort();
        prefixes.dedup();
        if prefixes.len() > 64 {
            return None;
        }
    }
    Some(prefixes)
}
