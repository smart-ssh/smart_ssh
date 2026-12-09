//! The segments of a command for consumers that need each command on its own
//! (the risk rating, the resolved forms): the top-level split and, for each
//! segment, the commands in its substitutions and behind shell syntax.

use super::parser::{
    normalize_whitespace, resolve_effective_command, split_command, strip_substitutions,
    ParseResult, MAX_SUBSTITUTION_DEPTH,
};
use super::prefix_strip::resolve_segment_command;
use super::prefix_words::normalize_blanks;

/// Zerlegt `command` vollständig in einzeln klassifizierbare Teilstücke —
/// Top-Level-Verkettungen (`split_command`) UND, pro Teilkommando,
/// rekursiv jede darin enthaltene Command-Substitution (`strip_substitutions`,
/// gleiche Rekursionstiefe wie `engine::evaluate_segment_explained`) und
/// jedes Kommando hinter Shell-Syntax (`compound::inner_commands`).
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
    segment_command_with(command, super::compound::within_analysis_limit(command))
}

/// [`segment_command`] with the choice whether the commands behind shell
/// syntax are read (`compound_analysis`) made by the caller, who decides it
/// once for the whole command, not per nested piece (Spec 0002, 4.9).
pub(crate) fn segment_command_with(command: &str, compound_analysis: bool) -> Vec<String> {
    segment_command_at_depth(command, 0, false, &[], compound_analysis)
}

/// With `keep_substitutions`, each segment keeps its command substitutions
/// and non-ASCII spaces (for [`resolved_forms`]). `read`: the substitutions
/// the caller already descended into (the segment's own, for a command read
/// out of it: twice doubles the work per level). One the segment did not see
/// (a `case` pattern) is descended into. Without `compound_analysis` the
/// commands behind reserved words, openers and redirections are not read.
pub(super) fn segment_command_at_depth(
    command: &str,
    depth: usize,
    keep_substitutions: bool,
    read: &[String],
    compound_analysis: bool,
) -> Vec<String> {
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
                // The commands behind reserved words, openers and
                // redirections count as segments of their own.
                let inner_commands = if compound_analysis {
                    super::compound::inner_commands(&segment).forms
                } else {
                    Vec::new()
                };
                for inner in inner_commands {
                    result.extend(segment_command_at_depth(
                        &inner.text,
                        depth + 1,
                        keep_substitutions,
                        &inner_contents,
                        compound_analysis,
                    ));
                }
                for inner in inner_contents.iter().filter(|inner| !read.contains(inner)) {
                    result.extend(segment_command_at_depth(
                        inner,
                        depth + 1,
                        keep_substitutions,
                        &[],
                        compound_analysis,
                    ));
                }
            }
            result
        }
    }
}
