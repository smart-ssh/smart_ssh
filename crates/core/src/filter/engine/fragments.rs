//! Deny rules and the hard blacklist for text the parser does not split
//! (ambiguous, Spec 0002 §4.4) or does not read at all (over the length
//! limit, §4.7). Both cases start at `Confirm`; the naive fragments of the
//! text (split at `;`, `&`, `|` and newlines, quotes not honoured) can only
//! make the result stricter.

use super::super::naive_split;
use super::*;

impl<S: PolicyStore> FilterEngine<S> {
    /// Evaluates text that [`parser::split_command`] rates as ambiguous.
    pub(super) fn evaluate_ambiguous_explained(
        &self,
        command: &str,
        reason: String,
        rules: &[Rule],
        depth: usize,
    ) -> EvaluationTrace {
        let baseline = Decision::Confirm {
            reason,
            code: FILTER_PARSE_AMBIGUOUS.to_string(),
        };
        // Unabhängiger Review-Pass (Spec 0002, Abschnitt 4.6, letzter
        // Satz): ein Nutzer-`Deny`/die Hard-Blacklist muss auch
        // greifen, wenn das eigentliche Kommando hinter einem
        // `bash -c "..."`/`python3 -c "..."`-Wrapper steckt, statt
        // dass der ganze Aufruf blind bei `Confirm` landet und die
        // Deny-Regel dadurch faktisch umgangen wird. Rekursion wie
        // bei Command-Substitution (`sub_command_traces` unten) —
        // kombiniert wird nur zum jeweils strengeren Ergebnis, der
        // Ambiguous-Baseline von mindestens `Confirm` wird also nie
        // unterschritten, nur ggf. auf `Deny` verschärft.
        //
        // Issue #53 (ADR 0128): the same for the code a shell reads
        // from a here-string (`bash <<< "..."`). The recursion
        // counts towards the depth cap like the `-c` path.
        let codes: Vec<String> = parser::extract_shell_c_style_codes(command)
            .into_iter()
            .chain(
                parser::extract_here_string_codes(command)
                    .into_iter()
                    .filter(|code| !code.trim().is_empty()),
            )
            .collect();
        let inner_traces: Vec<EvaluationTrace> = codes
            .iter()
            .map(|code| {
                as_kind(
                    self.evaluate_parsed_explained(code, rules, depth + 1),
                    TraceKind::EmbeddedCode,
                )
            })
            .collect();
        let decision = inner_traces
            .iter()
            .map(|trace| trace.decision.clone())
            .fold(baseline.clone(), combine);
        // The trace that decided the outcome supplies the matched
        // rule (the first one with the strictest decision).
        let deciding = inner_traces
            .iter()
            .find(|trace| trace.decision == decision)
            .or(inner_traces.first());
        let trace = match deciding {
            Some(inner_trace) => EvaluationTrace {
                decision,
                matched_rule: inner_trace.matched_rule.clone(),
                matched_rule_origin: inner_trace.matched_rule_origin,
                matched_hard_blacklist_entry: inner_trace.matched_hard_blacklist_entry.clone(),
                sub_command_traces: inner_traces.to_vec(),
                kind: TraceKind::Segment,
                segment_index: None,
                checks: vec![FILTER_PARSE_AMBIGUOUS.to_string()],
            },
            None => EvaluationTrace {
                decision: baseline,
                matched_rule: None,
                matched_rule_origin: None,
                matched_hard_blacklist_entry: None,
                sub_command_traces: Vec::new(),
                kind: TraceKind::Segment,
                segment_index: None,
                checks: vec![FILTER_PARSE_AMBIGUOUS.to_string()],
            },
        };
        // Spec 0002, §4.4: the text is also split naively at `;`, `&`, `|`
        // and newlines, and each fragment is evaluated like a segment. Only
        // a `Deny` or a hard-blacklist hit of a fragment is taken over;
        // anything else leaves the ambiguous `Confirm` unchanged.
        //
        // A fragment that is the whole text is matched against the rules,
        // and only what is not in the trace yet is evaluated: its
        // substitutions, and code that only shows in a further resolved
        // form of the call (next to a here-string). Code that is in the
        // trace is skipped, as evaluating it again would double the work at
        // every nesting level; so are the substitutions inside it.
        let whole = [
            parser::normalize_whitespace(command),
            parser::normalize_whitespace(&naive_split::join_line_continuations(command)),
        ];
        let in_codes: std::collections::HashSet<String> = codes
            .iter()
            .flat_map(|code| parser::strip_substitutions(code).1)
            .collect();
        let naive = naive_split::naive_text_fragments(command, usize::MAX, usize::MAX);
        let fragments = naive
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, fragment)| {
                if !codes.is_empty() && whole.contains(&fragment) {
                    let (literal, substitutions) = parser::strip_substitutions(&fragment);
                    let literal = parser::normalize_whitespace(&literal);
                    let forms = parser::resolved_segment_forms(&literal, &fragment);
                    let source = parser::program_source_in_forms(&literal, &forms);
                    let code_arguments = source.iter().flat_map(|source| source.codes());
                    let mut fragment_trace = matched_fragment_trace(&fragment, rules, index);
                    for inner in substitutions.iter().filter(|s| !in_codes.contains(*s)) {
                        let inner_trace = as_kind(
                            self.evaluate_parsed_explained(inner, rules, depth + 1),
                            TraceKind::Substitution,
                        );
                        take_stricter(&mut fragment_trace, inner_trace);
                    }
                    for code in code_arguments
                        .filter(|code| !code.trim().is_empty() && !codes.contains(code))
                    {
                        let inner_trace = as_kind(
                            self.evaluate_parsed_explained(code, rules, depth + 1),
                            TraceKind::EmbeddedCode,
                        );
                        take_stricter(&mut fragment_trace, inner_trace);
                    }
                    return fragment_trace;
                }
                let mut fragment_trace = self.evaluate_segment_explained(&fragment, rules, depth);
                fragment_trace.segment_index = Some(index);
                fragment_trace
            })
            .collect::<Vec<_>>();
        // The same text split the way the shell reads it, without what made
        // it ambiguous: a separator inside quotes does not cut a word there.
        let naive: std::collections::HashSet<String> = naive.into_iter().collect();
        let quoted = naive_split::with_inner_pieces(
            naive_split::quoted_split_segments(command)
                .into_iter()
                .filter(|segment| !naive.contains(segment)),
            usize::MAX,
            usize::MAX,
            false,
        );
        let start = fragments.len();
        let quoted = quoted
            .iter()
            .enumerate()
            .map(|(index, piece)| matched_fragment_trace(piece, rules, start + index));
        escalate_by_fragments(trace, fragments.into_iter().chain(quoted))
    }

    /// Text over the length limit (Spec 0002, test case 11) is not parsed as
    /// a whole. What is checked ([`naive_split::overlong_parts`]): the text
    /// without trailing blanks and comment, evaluated like any command if it
    /// fits the limit, and pieces of the rest matched against the rules and
    /// the hard blacklist. Only a `Deny` or a blacklist hit is taken over.
    /// `rules_unavailable` adds the check for an unreadable rule set.
    pub(super) fn evaluate_overlong_explained(
        &self,
        command: &str,
        rules: &[Rule],
        rules_unavailable: bool,
    ) -> EvaluationTrace {
        let limit = self.max_command_length;
        let trace = EvaluationTrace {
            decision: Decision::Confirm {
                reason: format!("Kommando überschreitet Längenlimit von {limit} Bytes"),
                code: FILTER_COMMAND_TOO_LONG.to_string(),
            },
            matched_rule: None,
            matched_rule_origin: None,
            matched_hard_blacklist_entry: None,
            sub_command_traces: Vec::new(),
            kind: TraceKind::Segment,
            segment_index: None,
            checks: Vec::new(),
        };
        let parts = naive_split::overlong_parts(command, limit);
        let head = parts
            .head
            .map(|head| self.evaluate_parsed_explained(head, rules, 0));
        let offset = usize::from(head.is_some());
        let pieces = parts
            .pieces
            .iter()
            .enumerate()
            .map(|(index, piece)| matched_fragment_trace(piece, rules, offset + index));
        let mut trace = escalate_by_fragments(trace, head.into_iter().chain(pieces));
        // An unreadable rule set is reported here too, not only on the parsed path.
        if rules_unavailable {
            push_check(&mut trace.checks, FILTER_RULES_UNAVAILABLE);
        }
        trace
    }
}

/// Adds `inner` to `trace`: its decision combined into the trace's, its rule
/// taken over when it made the decision stricter.
fn take_stricter(trace: &mut EvaluationTrace, inner: EvaluationTrace) {
    if severity(&inner.decision) > severity(&trace.decision) {
        trace.matched_rule = inner.matched_rule.clone();
        trace.matched_rule_origin = inner.matched_rule_origin;
    }
    trace.decision = combine(trace.decision.clone(), inner.decision.clone());
    trace.sub_command_traces.push(inner);
}

/// Rules and hard blacklist for one fragment, with the same three text forms
/// as a segment (original, without `sudo`/`doas`, wrappers resolved), but
/// without parsing it further.
fn matched_fragment_trace(fragment: &str, rules: &[Rule], index: usize) -> EvaluationTrace {
    let (_elevated, stripped) = parser::detect_elevation(fragment);
    let resolved = parser::resolve_effective_command_readings(fragment);
    let (decision, matched_rule, matched_rule_origin) =
        evaluate_rules_explained(rules, fragment, &stripped, &resolved);
    EvaluationTrace {
        decision,
        matched_rule,
        matched_rule_origin,
        matched_hard_blacklist_entry: blacklist::matching_entry(fragment)
            .or_else(|| blacklist::matching_entry(&stripped))
            .or_else(|| blacklist::first_matching_entry(&resolved)),
        sub_command_traces: Vec::new(),
        kind: TraceKind::Segment,
        segment_index: Some(index),
        checks: Vec::new(),
    }
}

/// Takes over a `Deny` of a fragment (combined into the decision, the
/// fragment kept as a sub-trace) and the first hard-blacklist hit (reported
/// on the trace; the blacklist itself only asks for `Confirm`, which the
/// trace already has). Every other fragment result is dropped: it cannot be
/// stricter than the `Confirm` the trace starts from.
fn escalate_by_fragments(
    mut trace: EvaluationTrace,
    fragments: impl IntoIterator<Item = EvaluationTrace>,
) -> EvaluationTrace {
    fn blacklist_hit(trace: &EvaluationTrace) -> Option<String> {
        trace
            .matched_hard_blacklist_entry
            .clone()
            .or_else(|| trace.sub_command_traces.iter().find_map(blacklist_hit))
    }
    for fragment in fragments {
        if let Some(entry) = blacklist_hit(&fragment) {
            trace.matched_hard_blacklist_entry.get_or_insert(entry);
            push_check(&mut trace.checks, FILTER_HARD_BLACKLIST);
        }
        if matches!(fragment.decision, Decision::Deny { .. }) {
            if !matches!(trace.decision, Decision::Deny { .. }) {
                trace.matched_rule = fragment.matched_rule.clone();
                trace.matched_rule_origin = fragment.matched_rule_origin;
            }
            trace.decision = combine(trace.decision, fragment.decision.clone());
            trace.sub_command_traces.push(fragment);
        }
    }
    trace
}
