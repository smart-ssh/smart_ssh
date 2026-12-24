//! DTOs: rules.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use persistence_sqlite::StoredRule;
use ssh_manager_core::filter::{
    Decision, EvalContext, EvaluationTrace, Pattern, RuleAction, RuleId, Scope,
};
use ssh_manager_core::shared::ServerId;

/// Getrennt von `pattern_value` statt eines verschachtelten `Pattern` (Spec
/// 0009, Abschnitt 3 nennt `pattern_type`/`pattern_value` als eigene Felder
/// in `RuleInput`) — passt zum Formular aus Abschnitt 6: eine
/// Typ-Auswahl bestimmt, welches einzelne Eingabefeld angezeigt wird, zwei
/// flache Felder bilden das direkter ab als ein getaggtes Enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum PatternType {
    Glob,
    Regex,
    Exact,
}

impl From<&Pattern> for PatternType {
    fn from(pattern: &Pattern) -> Self {
        match pattern {
            Pattern::Glob(_) => PatternType::Glob,
            Pattern::Regex(_) => PatternType::Regex,
            Pattern::Exact(_) => PatternType::Exact,
        }
    }
}

/// Formular-Eingabe für `create_rule`/`update_rule` (Spec 0009, Abschnitt
/// 3). `action`/`scope` sind bewusst direkt `core::filter::{RuleAction,
/// Scope}` statt separater `ScopeInput`-artiger Typen, wie die Spec-Skizze
/// nahelegt: beide sind bereits `Serialize + Deserialize` und werden
/// bereits unverändert über dieselbe IPC-Grenze gereicht (z. B. `Decision`
/// in `chat-action-proposed`) — ein strukturell identischer Zweit-Typ hätte
/// hier keinen Mehrwert. Ebenso wird die in der Spec-Skizze separat
/// benannte `ScopeFilter` (mit zusätzlichem `All`-Wert) nicht eingeführt:
/// `list_rules(scope_filter: Option<Scope>)` deckt "alle Regeln" bereits
/// über `None` ab, ein zusätzlicher `All`-Wert wäre redundant. Siehe
/// ADR-Vorschlag am Ende der Aufgabe.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct RuleInput {
    pub pattern_type: PatternType,
    pub pattern_value: String,
    pub action: RuleAction,
    pub scope: Scope,
    pub priority: i32,
}

impl RuleInput {
    /// Macht aus der Eingabe eine gespeicherte Regel mit der übergebenen ID und
    /// den übergebenen Zeitstempeln.
    pub fn into_stored_rule(
        self,
        id: RuleId,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> StoredRule {
        StoredRule {
            id,
            pattern: crate::filter_rules::pattern_from_parts(self.pattern_type, self.pattern_value),
            action: self.action,
            scope: self.scope,
            priority: self.priority,
            created_at,
            updated_at,
        }
    }
}

/// Sicht auf eine gespeicherte Regel für Liste und Bearbeiten-Formular
/// (Spec 0009, Abschnitt 3/6) — spiegelt `RuleInput`s Feldaufteilung
/// (`pattern_type`/`pattern_value` statt `pattern`), damit sich eine
/// `RuleDto` ohne Umformung direkt als Formular-Vorbefüllung eignet.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct RuleDto {
    pub id: RuleId,
    pub pattern_type: PatternType,
    pub pattern_value: String,
    pub action: RuleAction,
    pub scope: Scope,
    pub priority: i32,
    /// Spec 0077, 3.2.3: Fehlertext, wenn sich das Muster dieser Regel
    /// nicht übersetzen lässt — sonst `None`. Eine solche Regel kann bei
    /// der Auswertung nicht greifen, soweit ihr Muster nicht übersetzt;
    /// die Liste macht das sichtbar, statt sie wie eine wirksame Regel
    /// anzuzeigen.
    ///
    /// Bewusst **kein** `skip_serializing_if`: Das Frontend soll das Feld
    /// immer sehen (`null` statt fehlend), damit ein vergessenes Befüllen
    /// nicht wie „Muster in Ordnung" aussieht.
    pub pattern_error: Option<String>,
}

impl From<&StoredRule> for RuleDto {
    fn from(rule: &StoredRule) -> Self {
        Self {
            id: rule.id.clone(),
            pattern_type: PatternType::from(&rule.pattern),
            pattern_value: rule.pattern.display_text().to_string(),
            action: rule.action.clone(),
            scope: rule.scope.clone(),
            priority: rule.priority,
            // Spec 0077, 3.2.3: aus derselben Prüfung wie Schicht 1 —
            // eine Regel, die heute nicht mehr gespeichert werden könnte,
            // wird in der Liste als solche erkennbar.
            pattern_error: rule.pattern.validate().err().map(|e| e.to_string()),
        }
    }
}

/// Read-only-Anzeige eines Hard-Blacklist-Musters (Spec 0009, Abschnitt 3:
/// `list_hard_blacklist`). Ein flaches `{kind, value}`-Struct statt eines
/// getaggten `Pattern`-Enums — vermeidet die `rename_all_fields`-Klasse von
/// Fehlern (s. `crate::dto::tests`, `AuthMethodInput` u. a.) von vornherein,
/// ganz ohne serde-Sonderfall nötig zu machen.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct PatternDto {
    pub kind: &'static str,
    pub value: String,
}

impl From<&Pattern> for PatternDto {
    fn from(pattern: &Pattern) -> Self {
        Self {
            kind: pattern.kind_str(),
            value: pattern.display_text().to_string(),
        }
    }
}

/// Eingabe für `evaluate_explained` (Spec 0009, Abschnitt 3). Eigener Typ
/// statt direkter Wiederverwendung von `core::filter::EvalContext`: Abschnitt
/// 6 verlangt eine **optionale** Server-Simulation im Testen-Panel
/// ("optionale Scope-Simulation"), `EvalContext.server_id` ist aber nicht
/// optional (folgerichtig — in der echten Kernschleife gibt es immer einen
/// verbundenen Server). `None` wird beim Umwandeln auf eine frische
/// `ServerId` abgebildet (kann garantiert keine `Scope::Server`-Regel
/// matchen), statt `EvalContext` selbst mit dieser reinen UI-Rücksicht zu
/// belasten.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct EvalContextInput {
    pub server_id: Option<ServerId>,
    pub tags: Vec<String>,
}

impl From<EvalContextInput> for EvalContext {
    fn from(input: EvalContextInput) -> Self {
        Self {
            server_id: input.server_id.unwrap_or_default(),
            tags: input.tags,
        }
    }
}

/// Sicht auf eine [`EvaluationTrace`] für das Testen-Panel (Spec 0009,
/// Abschnitt 4/6).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct EvaluationTraceDto {
    pub decision: Decision,
    pub matched_rule: Option<RuleId>,
    pub matched_hard_blacklist_entry: Option<String>,
    pub sub_command_traces: Vec<EvaluationTraceDto>,
    pub kind: ssh_manager_core::filter::TraceKind,
    pub segment_index: Option<usize>,
    pub checks: Vec<String>,
}

impl From<EvaluationTrace> for EvaluationTraceDto {
    fn from(trace: EvaluationTrace) -> Self {
        Self {
            decision: trace.decision,
            matched_rule: trace.matched_rule,
            matched_hard_blacklist_entry: trace.matched_hard_blacklist_entry,
            kind: trace.kind,
            segment_index: trace.segment_index,
            checks: trace.checks,
            sub_command_traces: trace
                .sub_command_traces
                .into_iter()
                .map(EvaluationTraceDto::from)
                .collect(),
        }
    }
}

// --- Spec 0011: Regel-Schnellvorschlag ----------------------------------

/// Art eines Muster-Vorschlags (Spec 0011, Abschnitt 2). Das Backend liefert
/// nur die Art und Parameter, keinen Text: Die Beschriftung baut das
/// Frontend übersetzt daraus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum SuggestionKind {
    /// Das Kommando selbst, unverändert.
    Exact,
    /// Je Teilkommando einer Verkettung/Pipeline das Kommando selbst.
    ExactPerSegment,
    /// Wie das Kommando, aber der Pfad durch sein Elternverzeichnis plus `*`
    /// ersetzt (Zahlen nach Optionen werden `*`).
    PathScoped,
    /// Wie das Kommando, aber nur das letzte Argument ist frei (`*`).
    LastArgOpen,
    /// Unterkommando mit beliebigen Argumenten (`names`: `tool sub`).
    Subcommand,
    /// Alle Aufrufe eines Programms (`names`: das Programm).
    Tool,
}

/// Ein einzelnes Muster eines Vorschlags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct SuggestionPatternDto {
    pub pattern_type: PatternType,
    pub pattern_value: String,
}

/// Ein Muster-Vorschlag für den Schnellvorschlag-Dropdown im
/// Bestätigungsdialog (Spec 0011, Abschnitt 2). Ein Vorschlag besteht aus
/// einer **Menge** von Mustern, die zusammen (atomar) angelegt werden.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct PatternSuggestionDto {
    pub kind: SuggestionKind,
    /// Parameter für die Beschriftung (Programme bzw. `tool sub`), ohne
    /// Doppelte, in Reihenfolge des Auftretens. Leer bei `exact*`.
    pub names: Vec<String>,
    pub patterns: Vec<SuggestionPatternDto>,
}

// --- Issue #596: Erklärung des Bestätigungsdialogs -----------------------

/// Zustand eines Teilkommandos im Bestätigungsdialog (Spec 0011).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum SegmentCoverageState {
    /// Eine Allow-Regel lässt das Teilkommando automatisch laufen.
    Covered,
    /// Keine Regel greift; eine Allow-Regel könnte es abdecken.
    NeedsRule,
    /// Verlangt eine Bestätigung, egal welche Allow-Regel existiert
    /// (`reasons`), oder eine Regel verlangt Bestätigung/verbietet es.
    Blocked,
}

/// Die Regel, die ein Teilkommando abdeckt (nur Anzeige).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct CoveringRuleDto {
    pub pattern_type: PatternType,
    pub pattern_value: String,
}

/// Issue #696: a rule that let (a segment of) an auto-executed command run
/// without confirmation. Display only. `segment_indices` lists the top-level
/// segments the rule covered (one entry for an unsplit command).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct AutoExecRuleDto {
    pub rule_id: RuleId,
    pub pattern_type: PatternType,
    pub pattern_value: String,
    pub scope: Scope,
    pub segment_indices: Vec<usize>,
}

/// Ein Teilkommando mit seinem Zustand. `reasons` sind feste Codes
/// (`FILTER_*`-Codes), keine Texte.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct SegmentCoverageDto {
    pub index: usize,
    pub text: String,
    pub state: SegmentCoverageState,
    pub rule: Option<CoveringRuleDto>,
    pub reasons: Vec<String>,
}

/// Grund, warum ein Vorschlag das Kommando nicht automatisch laufen lässt.
/// `code`: `FILTER_NO_RULE_MATCHED` (Teilkommando ohne Regel), `FILTER_RULE_CONFIRM`, `FILTER_RULE_DENY`,
/// ein `FILTER_*`-Code der Engine oder ein Code einer nachgelagerten
/// Eskalation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct VerdictReasonDto {
    pub code: String,
    pub segment_index: Option<usize>,
}

/// Ergebnis der Auswertung des Kommandos mit den Mustern des Vorschlags als
/// Kandidatenregeln.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct SuggestionVerdictDto {
    pub auto_exec: bool,
    pub reasons: Vec<VerdictReasonDto>,
}

/// Ein Musterwortvorschlag zusammen mit seiner Einstufung.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct ExplainedSuggestionDto {
    #[serde(flatten)]
    pub suggestion: PatternSuggestionDto,
    pub verdict: SuggestionVerdictDto,
}

/// Antwort von `explain_confirmation`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct ConfirmationExplanationDto {
    /// Leer bei einem Teilkommando ohne regelunabhängigen Grund.
    pub segments: Vec<SegmentCoverageDto>,
    pub suggestions: Vec<ExplainedSuggestionDto>,
    /// Issue #2123: the outgoing transform's filter preview of the explained
    /// command, with secret values masked; `None` without a transform or when
    /// it equals the command. Only shown to the user, never sent to the AI.
    pub outgoing_preview: Option<String>,
    /// Issue #2123: opaque token of the raw preview behind `outgoing_preview`
    /// (which masks secrets); sent back with an edit so it is bound to the
    /// preview as it was. `None` exactly when `outgoing_preview` is.
    pub outgoing_preview_token: Option<String>,
}

// --- Issue #1356: rule suggestions per segment ---------------------------

/// A rule the user has staged in the confirmation dialog but not saved yet:
/// a set of patterns that is saved together, with its own scope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct StagedRuleDto {
    pub patterns: Vec<SuggestionPatternDto>,
    pub scope: Scope,
}

/// Whether a suggestion covers one segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct SegmentVerdictDto {
    /// The engine lets the segment run automatically with the staged rules
    /// plus this suggestion.
    pub covered: bool,
    /// Why it still asks (`FILTER_*` codes, `RULE_SCOPE_NOT_APPLICABLE`, or a
    /// post-engine escalation code). Empty if `covered`.
    pub reasons: Vec<String>,
}

/// A suggestion for one segment with its two verdicts.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct SegmentSuggestionDto {
    #[serde(flatten)]
    pub suggestion: PatternSuggestionDto,
    pub segment_verdict: SegmentVerdictDto,
    pub command_verdict: SuggestionVerdictDto,
}

/// Response of `explain_segment_rules`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct SegmentRuleSuggestionsDto {
    pub segment_index: usize,
    pub segment_text: String,
    /// Non-empty when the segment always asks (state `blocked`): then there
    /// are no suggestions. Same codes as `SegmentCoverageDto.reasons`.
    pub blocked_reasons: Vec<String>,
    pub suggestions: Vec<SegmentSuggestionDto>,
}

// --- Spec 0012: KI-generierte Dokumente ---------------------------------

// --- Issue #1662: display layout of a command ------------------------------

/// One line of `command_display_layout` (Spec 0002, section 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct DisplayLineDto {
    pub text: String,
    /// `;`, `&&`, `||` or `&` after the line; absent for a newline.
    pub operator: Option<String>,
}

/// Read-only display layout of `command`; `None` when it cannot be shown
/// one command per line. Never part of a decision path.
pub fn command_display_layout(command: &str) -> Option<Vec<DisplayLineDto>> {
    ssh_manager_core::filter::display_layout(command).map(|lines| {
        lines
            .into_iter()
            .map(|l| DisplayLineDto {
                text: l.text,
                operator: l.operator,
            })
            .collect()
    })
}

#[cfg(test)]
mod display_layout_tests {
    use super::*;

    #[test]
    fn maps_lines_and_serializes_camel_case() {
        let lines = command_display_layout("echo a; ls | wc -l").expect("layout");
        assert_eq!(
            lines,
            vec![
                DisplayLineDto {
                    text: "echo a".into(),
                    operator: Some(";".into())
                },
                DisplayLineDto {
                    text: "ls | wc -l".into(),
                    operator: None
                },
            ]
        );
        let json = serde_json::to_value(&lines).unwrap();
        assert_eq!(json[0]["operator"], ";");
        assert!(json[1]["operator"].is_null());
    }

    #[test]
    fn none_for_single_or_unsplittable_commands() {
        assert_eq!(command_display_layout("ls -l"), None);
        assert_eq!(command_display_layout("bash -c \"a; b\""), None);
        assert_eq!(command_display_layout(""), None);
    }
}
