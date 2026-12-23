use crate::filter::{
    ambiguous_text_fragments, exceeds_command_length_limit, extract_shell_c_style_codes,
    overlong_parts, program_source, resolve_effective_command, resolved_forms, runner_commands,
    segment_command, strip_substitutions, ProgramSource, DEFAULT_MAX_COMMAND_LENGTH,
    MAX_SUBSTITUTION_DEPTH,
};

use super::patterns::{
    best_match, data_risk_patterns, server_risk_patterns, DD_DEVICE_REASON, SFTP_SERVER_INVOCATION,
};
use super::secret_read::glob_reads_private_key;
use super::sftp_word_check::{quoted_sftp_server_invocation, sftp_server_word_check, WordCheck};
use super::sql_statement::{destructive_sql, SQL_DESTRUCTIVE_REASON};
use super::types::{RiskAssessment, RiskLevel};
use super::unquoted_forms::{cd_into_dev, dd_writes_relative_device, unquoted_server_risk};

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
        // Two separate protections: `segment_command` caps `$(...)` nesting
        // at `MAX_SUBSTITUTION_DEPTH`, and the command length is capped here
        // with `DEFAULT_MAX_COMMAND_LENGTH` (as the filter engine does before
        // any parsing, `filter::engine`). Both guard against a crash of the
        // whole process before any confirmation dialog appears, via a
        // compromised or prompt-injected AI provider or MCP. The policy
        // decision for too-long commands is the filter engine's
        // (`FILTER_COMMAND_TOO_LONG`); here an over-long command is still
        // rated, without being parsed as a whole.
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
            // Identical and case-only-different pieces are rated once.
            let mut fragments = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for fragment in parts.pieces {
                let lower = fragment.to_lowercase();
                for text in [fragment, lower] {
                    if seen.insert(text.clone()) {
                        fragments.push(text);
                    }
                }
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
    /// An enclosing command (of nested `-c`/runner code) has a `cd` into a
    /// `dev` directory, so a relative `dd of=` target there may be a device.
    cd_into_dev: bool,
}

impl RiskAccumulator {
    pub(super) fn new() -> Self {
        Self {
            server_risk: RiskLevel::None,
            server_risk_reason: None,
            data_risk: RiskLevel::None,
            data_risk_reason: None,
            cd_into_dev: false,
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
    // Issue #433: unsplittable text (here-doc operator, unbalanced quotes) is
    // one block above, and a comment hiding code that does not lex
    // (`a;#;rm ;${`, #2380) has no second view; also rate its naive fragments so `rm;<<` is never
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
    if acc.server_risk < RiskLevel::Red
        && dd_writes_relative_device(command, &segments, acc.cd_into_dev)
    {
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
    // The nested code runs in the working directory of the enclosing command.
    let outer_cd_into_dev = acc.cd_into_dev;
    acc.cd_into_dev |= cd_into_dev(command);
    for code in &codes {
        classify_into(code, depth + 1, acc);
    }
    acc.cd_into_dev = outer_cd_into_dev;
}

/// Rates `segments` plus `resolved` (their resolved forms) and the
/// trailing-space forms of both against both pattern lists into `acc`;
/// returns all forms that were rated.
fn rate_segments(
    mut segments: Vec<String>,
    resolved: Vec<String>,
    acc: &mut RiskAccumulator,
) -> Vec<String> {
    // Without the normalisation the filter engine applies for its own
    // hard blacklist (`resolve_effective_command` — repeatedly stripping
    // `sudo`/`doas`/wrapper prefixes and variable assignments), almost all
    // risk patterns are defeated by a leading `sudo`/`env`/`bash -c`,
    // because they are anchored at the start (e.g. the data-risk regexes
    // `^(?:cat|less|head|tail|...)`, server-risk patterns such as
    // `shutdown*`/`kill *`): `sudo cat /etc/shadow` would rate as "no risk"
    // instead of "data red". So the resolved form is checked in addition to
    // the raw segment — the same dual-text pattern as ADR 0002, here for
    // risk rating instead of rules.
    segments.extend(resolved);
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
    // Identical texts rate identically; a long input with repeating pieces
    // would otherwise be matched against every pattern once per copy.
    let mut seen = std::collections::HashSet::new();
    segments.retain(|segment| seen.insert(segment.clone()));
    if let Some((level, reason)) = unquoted_server_risk(&segments) {
        if level > acc.server_risk {
            acc.server_risk = level;
            acc.server_risk_reason = Some(reason);
        }
    }

    // The patterns only see the lower-cased text, so segments that differ in
    // case alone are rated once.
    let mut rated = std::collections::HashSet::new();
    for segment in &segments {
        // Wie die Hard-Blacklist der Filter-Engine (s.
        // `filter::blacklist`-Modul-Kommentar) case-insensitiv über
        // Lowercasing statt eines `case_insensitive`-Glob-Builders —
        // dieselbe, bereits etablierte Konvention.
        let lower = segment.to_lowercase();
        if !rated.insert(lower.clone()) {
            continue;
        }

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
/// (`app-logic::orchestration::action_exec::handle_action_proposed`) macht aus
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
