use std::sync::OnceLock;

use regex::Regex;

use super::command_runners::runner_commands;
use super::prefix_strip::{resolve_segment_command, strip_prefix_readings, strip_prefixes};
use super::prefix_words::normalize_blanks;
use super::shell_lexer;
use super::wrapper_options::PASSTHROUGH_WRAPPERS;

mod builtin_code;
mod program_options;

#[cfg(test)]
pub(super) use builtin_code::DeferredCode;
pub(super) use builtin_code::{deferred_code, eval_code, eval_codes, DeferredCodeKind};
use program_options::is_shell_program;
pub(crate) use program_options::{program_source, program_source_in_forms, ProgramSource};

/// Maximale Verschachtelungstiefe für `$(...)`/`<(...)`/`>(...)`/Backtick-
/// Command-Substitution (Spec 0043, Fund B) — Filter-Engine
/// (`filter::engine::evaluate_parsed_explained`) und Risiko-Klassifizierer
/// (dieses Moduls [`segment_command`]) nutzen denselben Wert, damit kein
/// Konsument tiefer absteigt als der andere (Spec 0043, Abschnitt 5).
/// Großzügig genug für jeden legitimen Fall, weit unter jeder
/// Stack-Overflow-Schwelle für den rekursiven Abstieg in beiden
/// Konsumenten.
pub const MAX_SUBSTITUTION_DEPTH: usize = 32;

/// Ergebnis von [`split_command`] (Spec 0002, Abschnitt 4).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum ParseResult {
    /// Leere/reine Whitespace-Eingabe — kein sinnvolles Kommando.
    Empty,
    /// Konnte nicht sicher zerlegt werden (unausgeglichene Quotes/Klammern,
    /// Here-Doc, komplexes `bash -c "..."`). Nie automatisch AutoExec.
    Ambiguous { reason: String },
    /// Erfolgreich an `&&`, `||`, `;`, `|` in Teilkommandos zerlegt.
    Segments(Vec<String>),
}

/// Zerlegt ein Shell-Kommando in Teilkommandos (Spec 0002, Abschnitt 4.1).
///
/// Lexes the command first (`shell_lexer`: backslash escapes, comments,
/// line continuations, quote balance) and splits the resulting text at the
/// operators (`&&`, `||`, `;`, `|`, `&`, newlines). Here-docs and complex
/// `bash -c` calls are recognised before that, on the raw and the lexed
/// text.
pub(super) fn split_command(cmd: &str) -> ParseResult {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return ParseResult::Empty;
    }

    if cmd.chars().any(|c| {
        matches!(
            c,
            '\0' | '\x1b' | '\x00'..='\x08' | '\x0b'..='\x1f' | '\x7f'
        )
    }) {
        return ParseResult::Ambiguous {
            reason: "Kommando enthält nicht-druckbare Steuerzeichen".to_string(),
        };
    }

    if looks_like_heredoc_or_complex_shell_c(trimmed)
        || shell_lexer::lex(trimmed, shell_lexer::CommentMode::Strip)
            .is_some_and(|lexed| looks_like_heredoc_or_complex_shell_c(&lexed.canonical))
    {
        return ParseResult::Ambiguous {
            reason: "mehrzeiliges Skript (Here-Doc oder `... -c \"...\"`) wird als \
                     Ganzes behandelt, kein Sub-Parsing (Spec 0002, Abschnitt 8)"
                .to_string(),
        };
    }

    // Split what the shell reads: escapes, comments and line continuations
    // are resolved first (`shell_lexer`), so none of them can hide a segment
    // or fake a quote. Unbalanced quotes, checked on that text, are the "not
    // safely analysable" case of Abschnitt 4.4.
    match shell_lexer::lexed_segments(trimmed) {
        Some(segments) if !segments.is_empty() => ParseResult::Segments(segments),
        _ => ParseResult::Ambiguous {
            reason: "Kommando konnte nicht sicher analysiert werden \
                     (unausgeglichene Klammern/Anführungszeichen oder keine \
                     auswertbaren Teilkommandos)"
                .to_string(),
        },
    }
}

/// Öffentlicher, schreibgeschützter Zugriff auf dieselbe Zerlegung wie die
/// Filter-Engine (Spec 0011, Abschnitt 2): die Teilkommandos von `cmd` an
/// `|`, `&&`, `||`, `;`. `None`, wenn `cmd` leer ist oder nicht sicher
/// zerlegt werden kann — der Aufrufer darf dann keine Teilkommando-Muster
/// ableiten. Kein zweiter Shell-Parser: delegiert an [`split_command`].
pub fn split_top_level_segments(cmd: &str) -> Option<Vec<String>> {
    match split_command(cmd) {
        ParseResult::Segments(segments) => Some(segments),
        ParseResult::Empty | ParseResult::Ambiguous { .. } => None,
    }
}

/// Kollabiert Whitespace-Läufe (Leerzeichen, Tabs, ...) zu je einem
/// Leerzeichen und trimmt die Enden, damit Muster unabhängig von
/// Whitespace-Varianten in der Eingabe zuverlässig matchen.
pub(super) fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Zerlegt `command` vollständig in einzeln klassifizierbare Teilstücke —
/// Top-Level-Verkettungen (`split_command`) UND, pro Teilkommando,
/// rekursiv jede darin enthaltene Command-Substitution (`strip_substitutions`,
/// gleiche Rekursionstiefe wie `engine::evaluate_segment_explained`).
///
/// `pub(crate)` statt `pub(super)` wie die übrigen Parser-Bausteine (Spec
/// 0026, Abschnitt 2: "Wiederverwende die bestehende Kommando-
/// Segmentierungsfunktion ... falls sie aktuell nicht öffentlich/
/// wiederverwendbar ist, mache sie das") — `crate::risk` braucht exakt
/// dieselbe Zerlegung wie die Filter-Engine, nur ohne deren
/// Decision-Aggregation (Hard-Blacklist/Regeln/Confirm-Eskalation bleiben
/// reine `filter`-Interna). Bei `Empty`/`Ambiguous` wird das (normalisierte)
/// Gesamtkommando als einzelnes Element zurückgegeben, statt nichts zu
/// liefern — ein Risiko-Klassifizierer soll auch bei nicht sicher
/// zerlegbaren Eingaben noch gegen die Muster prüfen können, nur eben ohne
/// Teilkommando-Auflösung.
pub(crate) fn segment_command(command: &str) -> Vec<String> {
    segment_command_at_depth(command, 0, false)
}

/// The resolved forms of `segments` and, Issue #1208, of the segments of
/// `command` with their command substitutions and non-ASCII spaces kept:
/// with the substitutions removed, `sudo -p $(x) reboot` reads as `sudo -p
/// reboot`, and the option takes `reboot` as its value; a no-break space
/// does not separate words for the shell. Used by `crate::risk`, next to
/// [`segment_command`].
pub(crate) fn resolved_forms(command: &str, segments: &[String]) -> Vec<String> {
    let mut resolved: Vec<String> = segments
        .iter()
        .map(|segment| resolve_effective_command(segment))
        .collect();
    let raw_segments = segment_command_at_depth(command, 0, true);
    for form in raw_segments
        .iter()
        .flat_map(|segment| resolve_effective_command_readings(segment))
    {
        if !resolved.contains(&form) {
            resolved.push(form);
        }
    }
    resolved
}

/// The resolved forms of one segment for the filter engine: from its
/// `literal` text (substitutions removed) and, Issue #1208, from the `raw`
/// segment that keeps them (see [`resolved_forms`], and
/// [`resolve_segment_command`]). With an expansion in an option word of a
/// prefix, every reading of it counts (see
/// [`resolve_effective_command_readings`]).
pub(super) fn resolved_segment_forms(literal: &str, raw: &str) -> Vec<String> {
    let mut forms = resolve_effective_command_readings(literal);
    let from_raw = resolve_effective_command_readings(&normalize_blanks(raw));
    for form in from_raw.into_iter().chain([resolve_segment_command(raw)]) {
        if !forms.contains(&form) {
            forms.push(form);
        }
    }
    forms
}

/// Issue #1208: whether an option word of a `sudo`/`doas` or wrapper prefix
/// of the `raw` segment has an expansion in it, so the command behind the
/// prefix depends on its value (`sudo -"$X" /tmp reboot`).
pub(super) fn prefix_option_expands(raw: &str) -> bool {
    super::prefix_strip::prefix_option_expands(&normalize_blanks(raw))
}

/// Tiefenbegrenzter Abstieg hinter [`segment_command`] (Spec 0043, Fund B):
/// bricht die Rekursion ab, SOBALD `depth` den Cap erreicht — geprüft VOR
/// jedem weiteren rekursiven Aufruf, nicht erst nachdem vollständig
/// geparst wurde (das hätte dasselbe Zu-spät-Problem wie Fund A). Ab
/// `MAX_SUBSTITUTION_DEPTH` wird nicht weiter in die verbleibenden inneren
/// Substitutionen abgestiegen — dasselbe Fail-safe wie beim Längen-Cap
/// oben in [`FilterEngine`](super::engine::FilterEngine) (ein
/// unklassifiziertes/unvollständig zerlegtes Ergebnis ist hier
/// hinnehmbar, weil die eigentliche Sicherheitsentscheidung über die
/// Filter-Engine läuft, die bei Tiefenüberschreitung separat auf
/// `Confirm` eskaliert, s. `engine::evaluate_parsed_explained`).
/// Conservative extra fragments for text the parser rates as one unsplit
/// block (issue #433), or whose comment hides code the lexer cannot read
/// (issue #2380): a here-doc operator, unbalanced quotes etc. make
/// [`split_command`] return `Ambiguous`, and the whole text is then matched
/// against start-anchored patterns only — so `rm;<<` rated lower than `rm`.
/// For such text this splits naively at `;`, `&`, `|` and newlines (quotes
/// are NOT honoured, on purpose: more fragments can only raise a risk
/// rating, never lower it). Returns an empty list for text the parser
/// can split itself, except text with a comment that hides code the lexer
/// cannot read.
pub(crate) fn ambiguous_text_fragments(command: &str) -> Vec<String> {
    // A comment whose text does not lex as code has no second view in
    // `split_command`, so its fragments are rated naively as well: the
    // risk of `a;#;rm ` must not drop when more text follows the comment.
    if !matches!(split_command(command), ParseResult::Ambiguous { .. })
        // `split_command` parses the trimmed text, so the check must too.
        && !shell_lexer::comment_hides_unlexable_code(command.trim())
    {
        return Vec::new();
    }
    super::naive_split::naive_text_fragments(command, usize::MAX, usize::MAX)
}

/// With `keep_substitutions`, each segment keeps its command substitutions
/// and non-ASCII spaces (for [`resolved_forms`]).
fn segment_command_at_depth(command: &str, depth: usize, keep_substitutions: bool) -> Vec<String> {
    match split_command(command) {
        ParseResult::Empty => Vec::new(),
        ParseResult::Ambiguous { .. } if keep_substitutions => vec![normalize_blanks(command)],
        ParseResult::Ambiguous { .. } => vec![normalize_whitespace(command)],
        ParseResult::Segments(segments) => {
            let mut result = Vec::new();
            for segment in segments {
                let (literal, inner_contents) = strip_substitutions(&segment);
                if keep_substitutions {
                    result.push(normalize_blanks(&segment));
                } else {
                    let literal = normalize_whitespace(&literal);
                    // A substitution can be the value of a wrapper option
                    // (`sudo -D $(…) cmd`), which the stripped text no longer
                    // shows; add the command resolved with it.
                    let resolved = (!inner_contents.is_empty())
                        .then(|| resolve_segment_command(&segment))
                        .filter(|resolved| *resolved != resolve_effective_command(&literal));
                    result.push(literal);
                    result.extend(resolved);
                }
                if depth >= MAX_SUBSTITUTION_DEPTH {
                    continue;
                }
                for inner in inner_contents {
                    result.extend(segment_command_at_depth(
                        &inner,
                        depth + 1,
                        keep_substitutions,
                    ));
                }
            }
            result
        }
    }
}

fn elevation_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:sudo|doas)\s+(.+)$").expect("elevation regex ist valide"))
}

/// Erkennt ein `sudo`/`doas`-Präfix und entfernt es (Spec 0002, Abschnitt
/// 4.6). `normalized` muss bereits whitespace-normalisiert sein. Gibt
/// `(elevated, rest)` zurück; `rest` ist ebenfalls whitespace-normalisiert.
pub(super) fn detect_elevation(normalized: &str) -> (bool, String) {
    match elevation_regex().captures(normalized) {
        Some(caps) => (true, normalize_whitespace(&caps[1])),
        None => (false, normalized.to_string()),
    }
}

/// Ersetzt jede Command-Substitution in `text` (`$(...)`, `<(...)`,
/// `>(...)`, Backticks, bash 5.3 `${ ...; }` und `${| ...; }`, auch in
/// doppelten Anführungszeichen oder einer Parameter-Expansion) durch ein
/// einzelnes Leerzeichen und gibt zusätzlich die extrahierten inneren
/// Kommandos zurück (zur rekursiven Auswertung, Spec Abschnitt 4.5, Spec 0013
/// Abschnitt 2.3). Verschachtelte Substitutionen bleiben Teil des inneren
/// Kommandos und werden beim rekursiven Aufruf erneut aufgelöst.
///
/// Wo eine Substitution endet, liest [`shell_lexer::lex`] wie die Shell
/// (Quotes, Kommentare und Klammern innerhalb der Substitution). Aufrufer
/// übergeben das Teilkommando, wie es zerlegt wurde, nicht
/// whitespace-normalisiert: Ein Zeilenumbruch in einer Substitution trennt
/// Kommandos. In
/// einfachen Anführungszeichen führt die Shell nichts aus; Substitutionen
/// dort werden trotzdem extrahiert — im Zweifel lieber zu viel als zu wenig,
/// passend zu den Fail-safe-defaults der Spec. Text, der sich nicht lexen
/// lässt, bleibt unverändert: [`split_command`] lehnt solche Eingaben schon
/// als nicht sicher analysierbar ab.
pub(crate) fn strip_substitutions(text: &str) -> (String, Vec<String>) {
    strip_substitutions_with(text, " ")
}

/// [`strip_substitutions`] with `filler` in place of each substitution.
pub(super) fn strip_substitutions_with(text: &str, filler: &str) -> (String, Vec<String>) {
    let Some(lexed) = shell_lexer::lex(text, shell_lexer::CommentMode::Strip) else {
        return (text.to_string(), Vec::new());
    };
    let chars: Vec<char> = lexed.canonical.chars().collect();
    let mut result = String::with_capacity(text.len());
    let mut inner_contents = Vec::new();
    let mut quoted = lexed.single_quoted.iter().peekable();
    let mut i = 0usize;

    for substitution in lexed.substitutions.iter().map(Some).chain([None]) {
        let until = substitution.map_or(chars.len(), |found| found.whole.start);
        while let Some(range) = quoted.next_if(|range| range.start < until) {
            result.extend(&chars[i..range.start]);
            let content: String = chars[range.clone()].iter().collect();
            if may_hold_substitution(&content) {
                let (literal, inner) = strip_substitutions_with(&content, filler);
                result.push_str(&literal);
                inner_contents.extend(inner);
            } else {
                result.push_str(&content);
            }
            i = range.end;
        }
        result.extend(&chars[i..until]);
        if let Some(found) = substitution {
            inner_contents.push(chars[found.inner.clone()].iter().collect());
            result.push_str(filler);
            i = found.whole.end;
        }
    }

    (result, inner_contents)
}

fn may_hold_substitution(text: &str) -> bool {
    ["$(", "<(", ">(", "`", "${ ", "${\t", "${\n", "${|"]
        .iter()
        .any(|opener| text.contains(opener))
}

/// Here-Docs und `bash -c "..."`-artige Aufrufe komplett als einen Block
/// behandeln statt zu versuchen sie zu parsen, siehe
/// `docs/adr/0001-mehrzeilige-skripte-als-block.md`. Prüft sowohl den
/// unveränderten Text als auch die um `sudo`/Wrapper-Präfixe bereinigte
/// Fassung (`resolve_effective_command`) — sonst umgeht z. B. `sudo bash -c
/// "rm -rf /"` diese Prüfung komplett, weil das erste Wort "sudo" statt
/// "bash" ist (unabhängiger Review-Pass, Spec 0002).
fn looks_like_heredoc_or_complex_shell_c(cmd: &str) -> bool {
    if cmd.contains("<<") {
        return true;
    }
    if is_complex_shell_c_invocation(cmd) {
        return true;
    }
    let resolved = resolve_effective_command(cmd);
    resolved != cmd && is_complex_shell_c_invocation(&resolved)
}

/// Extrahiert das eigentliche `-c`/`-e`/`-r`-Code-Argument aus einem von
/// [`looks_like_heredoc_or_complex_shell_c`] als Shell-/Interpreter-`-c`-
/// Aufruf erkannten Kommando (nicht für Here-Docs — deren Inhalt steht nicht
/// in einem einzelnen Token). Unabhängiger Review-Pass, Spec 0002, Abschnitt
/// 4.6, letzter Satz: "Der Inhalt des `-c`-Arguments wird als eigenes
/// Kommando ... geprüft, nicht als undurchsichtiges Argument durchgewunken"
/// — ADR 0001 behandelt den ganzen Aufruf zwar weiterhin als einen Block
/// (kein Sub-Parsing in mehrere Kommandos), aber ohne diese Funktion wäre
/// selbst eine explizite Nutzer-`Deny`-Regel oder die Hard-Blacklist über
/// `bash -c "docker rm -f prod"` bzw. `bash -c "rm -rf /"` vollständig
/// umgehbar (landet sonst blind bei `Confirm`, nie bei `Deny`) — das würde
/// die Spec-3-Garantie "Deny wird gar nicht erst zur Bestätigung angeboten"
/// verletzen. Nutzt `shell_words::split` (bereits als sicher zerlegbar
/// vorausgesetzt, s. Aufrufer) statt eigenem Tokenizing, damit Quotes/
/// Escapes im Code-Argument korrekt aufgelöst werden — dasselbe Argument,
/// das eine echte Shell auch tatsächlich als Code-String sähe.
///
/// Issue #13: besides that third token, the code found by [`program_source`]
/// is returned as well (`sh -c -- CODE`, `bash -c -o x CODE`, `perl -w -e
/// CODE -e CODE2`). Both are evaluated, so the result can only get
/// stricter than with the third token alone.
pub(crate) fn extract_shell_c_style_codes(cmd: &str) -> Vec<String> {
    let mut codes: Vec<String> = extract_shell_c_style_code(cmd).into_iter().collect();
    if codes.is_empty() {
        return codes;
    }
    if let Some(ProgramSource::Code(found)) = program_source(&normalize_whitespace(cmd)) {
        // With the shell commands the code of an interpreter passes to
        // `system()` and the like (`command_runners`).
        let resolved = [resolve_effective_command(&normalize_whitespace(cmd))];
        for code in found.into_iter().chain(runner_commands(&resolved).codes) {
            if !codes.contains(&code) {
                codes.push(code);
            }
        }
    }
    codes
}

fn extract_shell_c_style_code(cmd: &str) -> Option<String> {
    if cmd.contains("<<") {
        return None;
    }
    let candidate = if is_complex_shell_c_invocation(cmd) {
        cmd.to_string()
    } else {
        let resolved = resolve_effective_command(cmd);
        if resolved != cmd && is_complex_shell_c_invocation(&resolved) {
            resolved
        } else {
            return None;
        }
    };
    let tokens = shell_words::split(&candidate).ok()?;
    // tokens[0] = Programm, tokens[1] = Code-Flag, tokens[2] = Code-String
    // — gilt unabhängig davon, ob das Flag exakt "-c" oder eine kombinierte
    // Kurzform wie "-xc" ist (s. `is_complex_shell_c_invocation`).
    tokens.into_iter().nth(2)
}

/// Issue #53 (ADR 0128): the code a shell reads from a here-string
/// (`bash <<< "CODE"`, `sudo sh <<< 'CODE'`, `bash<<<'CODE'`), so the engine
/// can evaluate it like the code behind `bash -c`. Returns at most one code.
///
/// Only an unambiguous case is extracted; everything else returns an empty
/// list and stays at the `Confirm` the here-doc detection (ADR 0001) gives
/// the whole command:
///
/// - the command must split into segments (balanced quotes, see
///   [`shell_lexer::lexed_segments`]), and exactly one unquoted `<` run must
///   occur in the whole command, and it must be exactly `<<<` — here-docs
///   (`<<`, `<<-`), several here-strings and any other input redirection or
///   process substitution are left alone;
/// - the here-string word must not contain `$` or a backtick, or start with
///   `~` (the shell would expand it, the engine cannot), and must unquote to
///   exactly one word with the same quoting rules as `-c` extraction
///   (`shell_words`);
/// - the command left after removing `<<< WORD` must be a shell (or
///   `source`/`.`) that reads its program from stdin, resolved through
///   wrappers and `sudo` like every other check ([`program_source`]).
///
/// The caller combines the result with its `Confirm` baseline, so this can
/// only escalate a decision.
pub(crate) fn extract_here_string_codes(cmd: &str) -> Vec<String> {
    extract_here_string_code(cmd).into_iter().collect()
}

fn extract_here_string_code(cmd: &str) -> Option<String> {
    let runs = unquoted_input_redirection_runs(cmd)?;
    if runs.len() != 1 || runs[0].1 != 3 {
        return None;
    }
    let segments = shell_lexer::lexed_segments(cmd)?;
    let mut candidates = segments.iter().filter_map(|segment| {
        let runs = unquoted_input_redirection_runs(segment)?;
        (runs.len() == 1 && runs[0].1 == 3).then(|| (segment, runs[0].0))
    });
    let (segment, start) = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }

    let chars: Vec<char> = segment.chars().collect();
    let prefix: String = chars[..start].iter().collect();
    let after: Vec<char> = chars[start + 3..].to_vec();
    let word_start = after.iter().position(|c| !c.is_whitespace())?;
    let word_end = word_start + unquoted_word_len(&after[word_start..])?;
    let word_raw: String = after[word_start..word_end].iter().collect();
    let rest: String = after[word_end..].iter().collect();

    if word_raw.contains(['$', '`']) || word_raw.starts_with('~') {
        return None;
    }
    let mut words = shell_words::split(&word_raw).ok()?;
    if words.len() != 1 {
        return None;
    }
    let code = words.pop()?;

    let target = normalize_whitespace(&format!("{prefix} {rest}"));
    if !is_shell_program(&target) {
        return None;
    }
    match program_source(&target) {
        Some(ProgramSource::Stdin) => Some(code),
        _ => None,
    }
}

/// Every run of unquoted `<` characters in `text` as `(char index, length)`.
/// Quoting as in a POSIX shell: single quotes, double quotes with backslash
/// escapes, and an unquoted backslash escaping the next character. `None` if
/// a quote is left open.
fn unquoted_input_redirection_runs(text: &str) -> Option<Vec<(usize, usize)>> {
    let chars: Vec<char> = text.chars().collect();
    let mut runs = Vec::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if in_single {
            in_single = c != '\'';
            i += 1;
            continue;
        }
        if in_double {
            if c == '\\' {
                i += 2;
                continue;
            }
            in_double = c != '"';
            i += 1;
            continue;
        }
        match c {
            '\\' => i += 2,
            '\'' => {
                in_single = true;
                i += 1;
            }
            '"' => {
                in_double = true;
                i += 1;
            }
            '<' => {
                let len = chars[i..].iter().take_while(|&&c| c == '<').count();
                runs.push((i, len));
                i += len;
            }
            _ => i += 1,
        }
    }
    (!in_single && !in_double).then_some(runs)
}

/// Length in chars of the shell word at the start of `chars` (up to the
/// first unquoted whitespace), quoting as in
/// [`unquoted_input_redirection_runs`]. `None` if a quote is left open or
/// the word is empty.
fn unquoted_word_len(chars: &[char]) -> Option<usize> {
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if in_single {
            in_single = c != '\'';
        } else if in_double {
            if c == '\\' {
                i += 1;
            } else {
                in_double = c != '"';
            }
        } else if c.is_whitespace() {
            break;
        } else if c == '\\' {
            i += 1;
        } else if c == '\'' {
            in_single = true;
        } else if c == '"' {
            in_double = true;
        }
        i += 1;
    }
    let len = i.min(chars.len());
    (!in_single && !in_double && len > 0).then_some(len)
}

/// Skript-Interpreter mit einem `-c`/`-e`-artigen "führe diesen String als
/// Code aus"-Flag — dieselbe Umgehungsklasse wie `bash -c`/`sh -c`, nur mit
/// einer anderen Sprache (unabhängiger Review-Pass, Spec 0002: `python3 -c
/// "..."`/`perl -e "..."`/`ruby -e "..."`/`node -e "..."` unter einer
/// harmlosen `Allow: python3 *`-Regel wären sonst AutoExec-fähig, obwohl
/// beliebiger Code im `-c`/`-e`-Argument steht). `("python3", "-c")` heißt:
/// Interpreter `python3` erkennt das Code-Flag `-c`.
const SCRIPT_INTERPRETER_CODE_FLAGS: &[(&str, &str)] = &[
    ("python", "-c"),
    ("python3", "-c"),
    ("perl", "-e"),
    ("ruby", "-e"),
    ("node", "-e"),
    ("php", "-r"),
];

fn is_complex_shell_c_invocation(cmd: &str) -> bool {
    let mut words = cmd.split_whitespace();
    if let (Some(prog), Some(flag)) = (words.next(), words.next()) {
        // Case-insensitive (issue #13): on a case-insensitive file system
        // `BASH -c "..."` runs bash. Only widens what counts as a script
        // block, i.e. only escalates.
        let prog = prog.rsplit('/').next().unwrap_or(prog).to_ascii_lowercase();
        let prog = prog.as_str();
        if matches!(prog, "bash" | "sh" | "zsh" | "dash") {
            // Nicht nur das exakte "-c", sondern auch kombinierte
            // Kurz-Flags, die ein "c" enthalten (`-xc`, `-lc`, `-ec`, ...)
            // — `bash -xc "..."` ist derselbe "ganzes Skript als ein Block"-
            // Fall wie `bash -c "..."`.
            let is_c_flag = flag == "-c"
                || (flag.starts_with('-') && !flag.starts_with("--") && flag.contains('c'));
            if is_c_flag {
                return true;
            }
        }
        if SCRIPT_INTERPRETER_CODE_FLAGS
            .iter()
            .any(|&(interpreter, code_flag)| prog == interpreter && flag == code_flag)
        {
            return true;
        }
    }
    false
}

/// Löst den tatsächlich auszuführenden Kommandokern heraus: entfernt
/// wiederholt (bis zum Fixpunkt, deckt z. B. `sudo sudo rm -rf /` oder
/// `FOO=1 sudo env BAR=2 rm -rf /` ab) führende
/// `NAME=wert`-Variablenzuweisungen, `sudo`/`doas`-Präfixe samt ihrer
/// Optionen und deren Werte (`-u root`, `-D /tmp`, `--prompt x`; s.
/// [`super::classify_sudo_option`]) sowie bekannte durchreichende
/// Wrapper-Kommandos (s. [`PASSTHROUGH_WRAPPERS`]) samt der Zuweisungen, die
/// `env` und `sudo` aus ihren Argumenten nehmen, und entfernt abschließend Anführungszeichen/
/// Escapes aus dem ersten verbleibenden Wort (`"rm" -rf /`, `r"m" -rf /`,
/// `r\m -rf /`, `$'rm' -rf /` → jeweils `rm -rf /`).
///
/// Bewusst kein vollständiger Shell-/CLI-Parser — ein Best-effort-
/// Normalisierungsschritt gegen die in der Praxis üblichen
/// Verschleierungsversuche, zusätzlich zum bisherigen einfachen
/// `detect_elevation` (das für das Dual-Text-Regel-Matching aus ADR 0002
/// unverändert bleibt — hier geht es ausschließlich um die Hard-Blacklist-
/// Prüfung, s. `engine::evaluate_segment_explained`).
pub(crate) fn resolve_effective_command(normalized: &str) -> String {
    strip_path_prefix_from_first_word(&unquote_first_word(&strip_prefixes(normalized)))
}

/// [`resolve_effective_command`] in every reading of an option word with an
/// expansion (Issue #1208, see [`strip_prefix_readings`]), the main one
/// first.
pub(crate) fn resolve_effective_command_readings(normalized: &str) -> Vec<String> {
    let mut forms: Vec<String> = Vec::new();
    for rest in strip_prefix_readings(normalized) {
        let form = strip_path_prefix_from_first_word(&unquote_first_word(&rest));
        if !forms.contains(&form) {
            forms.push(form);
        }
    }
    forms
}

/// Ersetzt das erste Wort durch seinen Basename (`/usr/bin/docker` bzw.
/// `./docker` → `docker`), Rest des Kommandos unverändert. Unabhängiger
/// Review-Pass (Spec 0002): ohne diesen Schritt umgeht ein absoluter oder
/// relativer Pfad zum selben Programm eine Nutzer-`Deny`-Regel wie
/// `Deny "docker *"` (`/usr/bin/docker rm -f prod` landete zuvor im
/// Default-`Confirm` statt `Deny`), obwohl die Hard-Blacklist genau diesen
/// Fall über ihre eigene Pfad-Alternation bereits abdeckt (`blacklist.rs`)
/// — Abschnitt 4.6 verlangt ausdrücklich, dass `resolve_effective_command`
/// „die Basis für jede Prüfung" ist, also keine schwächere Sicht als die
/// Blacklist haben darf.
fn strip_path_prefix_from_first_word(cmd: &str) -> String {
    let trimmed = cmd.trim_start();
    let rest_start = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let (first, rest) = trimmed.split_at(rest_start);
    let basename = first.rsplit('/').next().unwrap_or(first);
    if basename == first {
        return cmd.to_string();
    }
    format!("{basename}{rest}")
}

/// `NAME=wert`-Präfix wie bei `FOO=1 rm -rf /` — ein Shell-typisches Muster,
/// eine Umgebungsvariable direkt vor einem einzelnen Kommando zu setzen,
/// ganz ohne Wrapper-Kommando. `name` muss mit Buchstabe/Unterstrich
/// beginnen und nur aus Alnum/Unterstrich bestehen (POSIX-Bezeichnerregel
/// für Shell-Variablen) — verhindert, dass z. B. ein Datei-Pfad mit `=`
/// darin (selten, aber möglich) fälschlich als Zuweisung erkannt wird.
pub(super) fn is_var_assignment(word: &str) -> bool {
    let Some((name, _value)) = word.split_once('=') else {
        return false;
    };
    // Bash also takes `NAME+=value` (append) in front of a command.
    let name = name.strip_suffix('+').unwrap_or(name);
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Ob `token` (das erste Wort eines Kommandos) eine Elevation
/// (`sudo`/`doas`) oder ein bekanntes durchreichendes Wrapper-Kommando (s.
/// [`PASSTHROUGH_WRAPPERS`]) ist. Öffentlich, damit Aufrufer außerhalb der
/// Blacklist-Prüfung (z. B. `crate::rule_suggestions` in `app-shell`s
/// Regel-Schnellvorschlag, Spec 0011) dieselbe Erkennung nutzen können,
/// statt eine eigene, potenziell abweichende Liste zu pflegen — unabhängiger
/// Review-Pass, Spec 0011: die Schnellvorschlag-Heuristik schlug bislang
/// unbesehen `sudo *` als Regel vor, was jedes sudo-Kommando AutoExec-fähig
/// macht.
pub fn is_elevation_or_passthrough_wrapper(token: &str) -> bool {
    token == "sudo" || token == "doas" || PASSTHROUGH_WRAPPERS.contains(&token)
}

/// Entfernt Anführungszeichen/Escapes aus dem ERSTEN Wort (`"rm" -rf /`,
/// `r"m" -rf /`, `r''m -rf /`, `r\m -rf /` → jeweils `rm -rf /`) — eine
/// reine Textzerlegung wie diese Engine sie betreibt (kein echtes
/// Shell-Tokenizing für die Blacklist-Prüfung) würde das Blacklist-Muster
/// sonst nie am literal quotierten/escapten ersten Wort matchen lassen,
/// obwohl eine echte Shell die Quotes/Escapes selbst entfernen und schlicht
/// `rm -rf /` ausführen würde. Entfernt bewusst JEDES `'`/`"`/`\` im ersten
/// Wort, nicht nur ein exakt umschließendes Quote-Paar (die vorherige
/// Fassung) — sonst entgeht ihr eine teilweise/versetzte Quotierung wie
/// `r"m"` oder `r''m` (unabhängiger Review-Pass, Spec 0013).
fn unquote_first_word(cmd: &str) -> String {
    let trimmed = cmd.trim_start();
    let rest_start = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let (first, rest) = trimmed.split_at(rest_start);

    // `$'...'`/`$"..."` (ANSI-C- bzw. lokalisierte Shell-Quotierung): das
    // `$` ist Teil der Quotierungssyntax selbst, kein
    // Variablen-Expansions-Präfix — ohne diesen Schritt bliebe nach dem
    // Entfernen der Anführungszeichen ein irreführendes `$rm` stehen.
    let first = if first.starts_with("$'") || first.starts_with("$\"") {
        &first[1..]
    } else {
        first
    };

    let cleaned_first: String = first
        .chars()
        .filter(|&c| !matches!(c, '\'' | '"' | '\\'))
        .collect();

    if rest.is_empty() {
        cleaned_first
    } else {
        format!("{cleaned_first}{rest}")
    }
}

/// Erkennt eine nicht in Anführungszeichen stehende Ausgabe-Umleitung (`>`,
/// `>>`, `2>`, `&>`, ...) auf Top-Level. Die Engine kannte Umleitungsziele
/// bislang überhaupt nicht — eine Allow-Regel für z. B. `ls *` ließ dadurch
/// auch `ls -la > /etc/passwd` unbestätigt durchgehen (unabhängiger
/// Review-Pass, Spec 0002 — arbiträres Datei-Überschreiben über die
/// harmloseste denkbare Whitelist-Regel). Ein `>` direkt vor `(` ist
/// Process-Substitution (`>(...)`, bereits separat über
/// [`strip_substitutions`] behandelt), keine Umleitung.
pub(super) fn contains_unquoted_output_redirection(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if c == '\\' && i + 1 < chars.len() {
                i += 2;
                continue;
            }
            if c == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' => in_single = true,
            '"' => in_double = true,
            '>' if chars.get(i + 1) != Some(&'(') => match non_writing_redirection_len(&chars, i) {
                // Skip the rest of the allowed form (it contains no quotes).
                Some(len) => {
                    i += len;
                    continue;
                }
                None => return true,
            },
            _ => {}
        }
        i += 1;
    }
    false
}

/// True if `c` ends a shell word at top level (whitespace or an operator).
fn is_word_end(c: Option<&char>) -> bool {
    match c {
        None => true,
        Some(c) => c.is_whitespace() || matches!(c, '|' | ';' | '&' | ')'),
    }
}

/// If the `>` at `chars[i]` is one of the exact non-writing redirections
/// (`>/dev/null`, `1>`/`2>`/`&>` `/dev/null`, `2>&1`, `>&2`, `1>&2`), returns
/// how many chars from `i` it consumes; otherwise `None` (= output
/// redirection). Everything not listed stays a redirection (Spec 0002).
pub(super) fn non_writing_redirection_len(chars: &[char], i: usize) -> Option<usize> {
    // The char before `>` selects the form; a digit other than 1/2, `<`
    // (`<>`) and anything else unknown is not allowed.
    let prev = if i == 0 { None } else { Some(chars[i - 1]) };
    if matches!(prev, Some('<'))
        || matches!(prev, Some(d) if d.is_ascii_digit() && d != '1' && d != '2')
    {
        return None;
    }
    match chars.get(i + 1) {
        Some('&') => {
            let fd = *chars.get(i + 2)?;
            let ok = match (prev, fd) {
                (Some('2'), '1') => true,
                (Some('2'), _) => false,
                (_, '2') => prev != Some('&'),
                _ => false,
            };
            (ok && is_word_end(chars.get(i + 3))).then_some(3)
        }
        _ => {
            let mut j = i + 1;
            while matches!(chars.get(j), Some(' ' | '\t')) {
                j += 1;
            }
            let target: Vec<char> = "/dev/null".chars().collect();
            let end = j + target.len();
            (chars.get(j..end) == Some(&target[..]) && is_word_end(chars.get(end)))
                .then_some(end - i)
        }
    }
}

// --- Fail-closed checks for opaque input (issue #13) -----------------------
//
// Each check below answers "can the engine see what the shell will run?".
// When the answer is no, the engine escalates the decision to at least
// `Confirm` (code `FILTER_PARSE_AMBIGUOUS`) — it never lowers a decision and
// it never replaces the regular evaluation, which still runs so a matching
// `Deny` rule keeps winning.

/// Unicode characters that make the displayed command differ from the
/// executed one: C1 controls (U+0080–U+009F, the C0 range is already
/// rejected in [`split_command`]), whitespace outside ASCII (a separator for
/// [`normalize_whitespace`] but part of a word for the shell, so the engine
/// would judge a different command than the one that runs), and invisible
/// format characters (zero-width characters, bidi embeddings/overrides/
/// isolates, word joiner, BOM, soft hyphen, variation selectors, tags, the
/// shorthand format characters U+1BCA0–U+1BCA3, the prepended concatenation
/// marks and Egyptian hieroglyph format controls), and the characters that
/// render blank without being default-ignorable: the braille pattern blank
/// U+2800, the object replacement character U+FFFC, the Khitan small script
/// filler U+16FE4 and the musical null notehead U+1D159. The set is kept equal
/// to the frontend's `HIDDEN_CHARS` by `tests/fixtures/hidden_code_points.txt`.
pub fn is_deceptive_unicode(c: char) -> bool {
    if c.is_ascii() {
        return false;
    }
    if c.is_whitespace() || c.is_control() {
        return true;
    }
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFFC}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{16FE4}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D159}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// Whether `text` contains an ANSI-C quoted string (`$'...'`) with a
/// backslash escape. The shell decodes those escapes (`$'\x72m'` is `rm`),
/// the engine does not, so it cannot know which word results. An ANSI-C
/// string without a backslash is a plain literal and handled by
/// [`unquote_first_word`]. Scans without quote context on purpose: a `$'`
/// inside double quotes is a false positive, which only costs a
/// confirmation.
fn contains_ansi_c_escape(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i + 1 < chars.len() {
        if chars[i] == '$' && chars[i + 1] == '\'' {
            let mut j = i + 2;
            while j < chars.len() && chars[j] != '\'' {
                if chars[j] == '\\' {
                    return true;
                }
                j += 1;
            }
            i = j + 1;
            continue;
        }
        i += 1;
    }
    false
}

/// Checks the whole raw command for encodings the engine cannot see through
/// (Unicode tricks, ANSI-C escapes). Returns the reason, or `None`.
pub(super) fn opaque_encoding_reason(cmd: &str) -> Option<&'static str> {
    if let Some(reason) = shell_lexer::opaque_syntax_reason(cmd) {
        return Some(reason);
    }
    if cmd.chars().any(is_deceptive_unicode) {
        return Some(
            "Kommando enthält unsichtbare Unicode-Zeichen, Unicode-Leerraum oder \
             C1-Steuerzeichen und konnte nicht sicher analysiert werden",
        );
    }
    if contains_ansi_c_escape(cmd) {
        return Some(
            "Kommando enthält ANSI-C-Quoting mit Escape-Sequenzen ($'\\x..') und \
             konnte nicht sicher analysiert werden",
        );
    }
    None
}

/// Shell reserved words: a segment starting with one of them is part of a
/// compound command (`if ...; then rm -rf /; fi`), whose real command the
/// segment-wise view does not resolve.
const SHELL_RESERVED_WORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "do", "done", "while", "until", "for", "in", "case",
    "esac", "select", "function", "coproc",
];

/// The command word of `normalized` as the shell resolves it: after the
/// same wrapper/elevation/assignment stripping and first-word unquoting as
/// [`resolve_effective_command`], but before the path prefix is cut off, so
/// glob characters in a directory part stay visible.
fn effective_command_word(normalized: &str) -> String {
    if let Some(word) = super::prefix_strip::unknown_prefix_word(normalized) {
        return word;
    }
    unquote_first_word(&strip_prefixes(normalized))
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string()
}

/// Checks whether the command word of one segment is a plain name the
/// engine can match rules against. `literal` is the whitespace-normalised
/// segment with command substitutions already removed. Opaque are:
/// non-ASCII names (fullwidth forms, homoglyphs), parameter expansion
/// (`$x`, `${IFS}`), glob and brace expansion (`/bin/r?`, `{rm,-rf,/}`),
/// subshell/group/negation syntax (`(rm`, `{`, `!`), a `=` (a quoted
/// assignment is the command name: `'A=1 2' rm`) and shell reserved words.
/// Returns the reason, or `None`.
pub(super) fn opaque_command_word_reason(literal: &str) -> Option<&'static str> {
    let word = effective_command_word(literal);
    if word.is_empty() {
        return None;
    }
    let plain = word.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '_' | '.' | '-' | '+' | ':' | '@' | '%' | ',' | '/' | '~' | '^'
            )
    });
    if !plain {
        return Some(
            "Kommandoname enthält Expansion, Shell-Syntax oder Nicht-ASCII-Zeichen und \
             konnte nicht sicher bestimmt werden",
        );
    }
    if SHELL_RESERVED_WORDS.contains(&word.to_ascii_lowercase().as_str()) {
        return Some("zusammengesetztes Shell-Konstrukt (if/for/while/case ...)");
    }
    None
}
