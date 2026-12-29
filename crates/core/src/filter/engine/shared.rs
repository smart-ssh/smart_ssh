//! What the command evaluation and the file-action evaluation both use: the
//! order in which rules are tried, the decision of a matching rule and the log
//! lines of one evaluation.

use super::*;

/// The rules with `action` in the order in which they are tried.
pub(super) fn bucket<'a>(rules: &'a [Rule], action: &RuleAction) -> Vec<&'a Rule> {
    let mut bucket: Vec<&Rule> = rules.iter().filter(|r| r.action == *action).collect();
    bucket.sort_by(|a, b| {
        a.origin
            .cmp(&b.origin)
            .then_with(|| scope_rank(&b.scope).cmp(&scope_rank(&a.scope)))
            .then_with(|| b.priority.cmp(&a.priority))
    });
    bucket
}

/// The decision of a matching rule.
pub(super) fn rule_decision(rule: &Rule) -> Decision {
    match rule.action {
        RuleAction::Deny => Decision::Deny {
            reason: format!("Regel '{}' (Deny)", rule.id),
            code: FILTER_RULE_DENY.to_string(),
        },
        RuleAction::Confirm => Decision::Confirm {
            reason: format!("Regel '{}' (Confirm)", rule.id),
            code: FILTER_RULE_CONFIRM.to_string(),
        },
        RuleAction::Allow => Decision::AutoExec,
    }
}

/// The log lines of one evaluation.
pub(super) fn log_decision(command: &str, trace: &EvaluationTrace) {
    // Spec 0094, A1.1: `command` stand hier bis dahin **roh** auf `info`
    // — die schwerste der von BL-0029 gemeldeten Stellen, denn diese
    // Zeile entsteht für jedes Kommando, das überhaupt ausgewertet wird
    // (auch für abgelehnte und für die aus der „Testen"-Ansicht). Statt
    // des Textes nur noch seine Länge.
    //
    // `decision`/`matched_rule`/`matched_hard_blacklist_entry` bleiben:
    // A1.1 nennt sie ausdrücklich, und keines der drei trägt
    // Kommandotext. Nachgesehen statt angenommen — jede `reason`, die
    // `evaluate_explained_inner` erzeugt, ist entweder ein fester Text,
    // enthält das Längenlimit (`self.max_command_length`) oder eine
    // `RuleId`; `matched_rule` ist eine `RuleId`, nicht die `Rule` samt
    // `pattern`; `matched_hard_blacklist_entry` ist der Anzeigetext
    // eines eingebauten Musters. `sub_command_traces` wird bewusst
    // weiterhin nicht geloggt.
    //
    // Nur die Gesamtlänge in Bytes, nicht je Teilkommando oder je
    // Wort: eine Längenreihe verrät die Struktur des Kommandos und damit
    // mittelbar seinen Inhalt. Bytes wie in der Längenprüfung von
    // `evaluate_explained_inner` (Issue #110), damit beide Zahlen
    // dieselbe Einheit haben.
    tracing::info!(
        command_len = command.len(),
        decision = ?trace.decision,
        matched_rule = ?trace.matched_rule,
        matched_hard_blacklist_entry = ?trace.matched_hard_blacklist_entry,
        segments = %segment_summary(trace),
        "filter engine decision",
    );
    // Spec 0094, A2: Inhalt auf `debug` und durch den Redactor. `debug` ist ohne `RUST_LOG` aus (A3).
    //
    // Die Redaction läuft nur, wenn diese Zeile tatsächlich
    // aufgezeichnet wird: `tracing`s Ereignis-Makros werten ihre
    // Feldausdrücke erst innerhalb des `if enabled`-Zweigs aus, den sie
    // selbst erzeugen. Der `redact_text`-Aufruf kostet im Standardfall
    // (kein `debug`) also nichts — genau das verlangt A2.
    tracing::debug!(
        command = %default_log_redactor().redact_text(command),
        "filter engine decision (command text)",
    );
}
