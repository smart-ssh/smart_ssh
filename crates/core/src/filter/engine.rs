use crate::sync::lock_tolerating_poison;
use std::cmp::Ordering;

use async_trait::async_trait;

use crate::ai::{default_log_redactor, OutputRedactor};

use super::blacklist;
use super::fragments;
use super::parser::{self, ParseResult};
use super::policy_rules::PolicyRules;
use super::types::{
    Decision, EffectiveScope, EvalContext, EvaluationTrace, Rule, RuleAction, RuleId, RuleOrigin,
    Scope, TraceKind,
};

/// Ab dieser Länge in **Bytes** (UTF-8) wird ein Kommando ungeprüft auf
/// `Confirm` gesetzt, statt es vollständig zu parsen (Spec 0002, Abschnitt
/// 4.7 und Abschnitt 6, Testfall 11). Über
/// [`FilterEngine::with_max_command_length`] konfigurierbar.
pub const DEFAULT_MAX_COMMAND_LENGTH: usize = 4096;

/// `true`, wenn `command` das Längenlimit `limit` überschreitet.
///
/// Issue #110: **die eine** Längenmessung für jede Längenprüfung — in der
/// Filter-Engine, im Risiko-Klassifizierer samt seiner Secret-Pfad- und
/// `sftp-server`-Prüfungen und im Fail-safe der Ausführungskette. Gemessen
/// wird in Bytes (`str::len`), nicht in Zeichen: Vorher zählte die
/// Filter-Engine Zeichen, der Klassifizierer Bytes, und ein Kommando mit
/// Mehrbyte-Zeichen lag dazwischen — für die Filter-Engine noch normal
/// auswertbar (mit Allow-Regel also `AutoExec`), während der Klassifizierer
/// schon aufgegeben hatte. Bytes ≥ Zeichen, die Umstellung macht die
/// Filter-Engine also nur strenger. Ein gemeinsamer Helfer statt
/// verstreuter `.len()`-Vergleiche, damit die Einheit nicht wieder
/// auseinanderläuft.
pub fn exceeds_command_length_limit(command: &str, limit: usize) -> bool {
    command.len() > limit
}

/// Quelle für die auf einen [`EffectiveScope`] anwendbaren [`Rule`]s (Spec
/// 0002, Abschnitt 5).
///
/// Als Trait modelliert, damit Tests eine In-Memory-Implementierung nutzen
/// können, ohne von der späteren Datenbank-Anbindung abzuhängen.
///
/// `async fn` (Spec 0009, Abschnitt 2): `SqlitePolicyStore` liest die
/// Regeln aus der SQLite-Datenbank, was I/O ist — dasselbe Vorgehen wie
/// beim `ProfileStore`-Umbau in Spec 0004 (`async-trait`, Trait-Objekt bleibt
/// über `Box`/`Arc<dyn ...>` nutzbar).
#[async_trait]
pub trait PolicyStore {
    async fn rules_for(&self, scope: &EffectiveScope) -> PolicyRules;
}

/// Fehler aus [`PolicySource`] (Spec 0037, Abschnitt 5). Analog zu
/// `profiles::ProfileError::Backend`: `core` selbst darf keine I/O-/DB-
/// Abhängigkeit bekommen, daher nur eine `String`-Nachricht statt eines
/// strukturierten Zugriffs auf den jeweiligen Original-Fehlertyp — jede
/// konkrete `PolicySource`-Implementierung wandelt ihren eigenen Fehler
/// über `.to_string()` in diese Variante um.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("policy source error: {0}")]
pub struct PolicySourceError(pub String);

pub type PolicySourceResult<T> = Result<T, PolicySourceError>;

/// Eine einzelne Quelle von [`Rule`]s auf einer bestimmten [`RuleOrigin`]-
/// Ebene (Spec 0037, Abschnitt 5) — z. B. der bestehende SQLite-
/// Regelspeicher (`RuleOrigin::User`) oder eine künftige `Organization`-Regelquelle
/// (`RuleOrigin::Organization`, privates Repo, nicht Teil dieser Spec).
///
/// Anders als [`PolicyStore::rules_for`] (bereits nach `EffectiveScope`
/// gefiltert) liefert `rules()` **alle** Regeln dieser Quelle unfiltiert —
/// die Scope-Filterung übernimmt [`CombinedPolicySource`], die mehrere
/// `PolicySource`s zu einem `PolicyStore` zusammenführt und dabei jede
/// Regel mit der `origin()` ihrer Quelle stempelt (s. dortiger
/// Doc-Kommentar).
#[async_trait]
pub trait PolicySource: Send + Sync {
    fn origin(&self) -> RuleOrigin;
    async fn rules(&self) -> PolicySourceResult<Vec<Rule>>;
    async fn watch(&self) -> PolicySourceResult<tokio::sync::watch::Receiver<Vec<Rule>>>;
}

/// Rule-less store for [`matches_hard_blacklist`].
struct NoRules;

#[async_trait::async_trait]
impl PolicyStore for NoRules {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(Vec::new())
    }
}

/// Issue #464: whether `command` (any segment, chained part or command
/// substitution of it) hits the hard blacklist. User rules, the length limit
/// and the risk classifier play no part, and nothing is logged: the caller
/// passes text that must not reach any sink (an outgoing command after a
/// transform has inserted secrets). Uses the same normalisation as the full
/// evaluation, so the blacklist cannot be evaded by wrappers or quoting.
pub async fn matches_hard_blacklist(command: &str) -> bool {
    fn hit(trace: &EvaluationTrace) -> bool {
        trace.matched_hard_blacklist_entry.is_some() || trace.sub_command_traces.iter().any(hit)
    }
    let engine = FilterEngine::with_max_command_length(NoRules, usize::MAX);
    let ctx = EvalContext {
        server_id: crate::shared::ServerId(uuid::Uuid::nil()),
        tags: Vec::new(),
    };
    hit(&engine.evaluate_explained_inner(command, &ctx, &[]).await)
}

/// Wertet Kommandos gegen die Hard-Blacklist und die vom [`PolicyStore`]
/// gelieferten Nutzerregeln aus (Spec 0002, Abschnitt 5).
pub struct FilterEngine<S: PolicyStore> {
    store: S,
    max_command_length: usize,
    /// Bereits gemeldete ungültige Muster (Regel-Kennung + Hash des
    /// Musters). Hält nie den Mustertext selbst; begrenzt auf
    /// [`REPORTED_INVALID_PATTERNS_CAP`] Einträge.
    reported_invalid: std::sync::Mutex<std::collections::HashSet<(String, u64)>>,
}

/// Obergrenze für die Meldungs-Deduplizierung. Ist sie erreicht, wird die
/// Menge geleert: im Zweifel wird eine Regel erneut gemeldet, nie
/// unbegrenzt Speicher gehalten.
const REPORTED_INVALID_PATTERNS_CAP: usize = 1024;

impl<S: PolicyStore> FilterEngine<S> {
    /// Spec 0077, 3.2.2: Meldet jede Regel, deren Muster sich nicht übersetzen
    /// lässt, auf ERROR-Ebene — mit Regel-ID, Aktion und einem festen Kurztext,
    /// der den scheiternden Zweig benennt.
    ///
    /// **Warum hier und nicht in der Bucket-Schleife:**
    /// [`evaluate_rules_explained`] kehrt beim ersten Treffer zurück und würde
    /// jede Regel hinter dem Treffer nie melden; außerdem läuft sie je
    /// Teilkommando mehrfach. Diese Schleife läuft genau einmal über die
    /// Regelmenge eines Aufrufs, direkt nach `rules_for`.
    ///
    /// **Das Kommando wird bewusst NICHT geloggt** (Spec 0077, 3.2.2 und §5):
    /// Dieses Log ist eine neue Datensenke, und ein Kommando kann ein Geheimnis
    /// enthalten (Passwort in einem Argument). Gemeldet wird nur die Regel.
    ///
    /// **Auch das Muster selbst steht nicht im Klartext im Log** (Spec 0077,
    /// 3.2.2): Anders als `Pattern::validate()` liefert
    /// [`Pattern::compile_failure_reason`] nie den Fehlertext von
    /// `regex`/`globset` — der zitiert das Muster wörtlich, und ein Muster ist
    /// selbst geschriebener Text, der ebenso ein Geheimnis enthalten kann (eine
    /// Deny-Regel, die durch einen Tippfehler ungültig ist und auf ein Passwort
    /// im Argument zielt). Das DTO (3.2.3) und das Formular (3.1.4) bleiben bei
    /// `validate()` und damit beim vollen Bibliothekstext — nur dieses Log
    /// bekommt den festen Kurztext.
    ///
    /// Ändert die Auswertung nicht: `rules` wird unverändert weitergereicht,
    /// eine ungültige Regel bleibt drin und verhält sich wie bisher (Spec 0077,
    /// 3.2.1) — insbesondere greift ein pfadförmiger Glob, bei dem nur einer der
    /// beiden Zweige nicht übersetzt, weiterhin über den Zweig, der übersetzt.
    ///
    /// **Deshalb der Wortlaut der Meldung:** Sie sagt „cannot match through the
    /// branch(es) that fail", nicht „cannot match". Ein kürzerer Text wäre für
    /// genau den Einzelzweig-Fall falsch und würde jemanden, der das Protokoll
    /// liest, glauben lassen, eine Regel sei wirkungslos, die tatsächlich
    /// greift. Der Plural ist ebenso Absicht: Bei einem Regex und bei einem
    /// nicht pfadförmigen Glob gibt es nur einen Zweig, und dann ist die Regel
    /// wirklich ganz wirkungslos — die Einzahl würde diesen häufigsten Fall
    /// schwächer beschreiben, als er ist.
    ///
    /// Seit Issue #260 je Regel-Kennung und Muster nur einmal je Engine (s.
    /// unten); die Meldung selbst bleibt unverändert.
    fn report_invalid_patterns(&self, rules: &[Rule]) {
        for rule in rules {
            let Some(reason) = rule.pattern.compile_failure_reason() else {
                continue;
            };
            let key = (rule.id.0.clone(), pattern_fingerprint(&rule.pattern));
            let first_time = {
                let mut seen = lock_tolerating_poison(&self.reported_invalid);
                if seen.len() >= REPORTED_INVALID_PATTERNS_CAP && !seen.contains(&key) {
                    seen.clear();
                }
                seen.insert(key)
            };
            if first_time {
                tracing::error!(
                    rule_id = %rule.id,
                    action = ?rule.action,
                    pattern_error = reason,
                    "filter rule pattern does not compile; the rule cannot match through the branch(es) that fail",
                );
            }
        }
    }

    pub fn new(store: S) -> Self {
        Self {
            store,
            max_command_length: DEFAULT_MAX_COMMAND_LENGTH,
            reported_invalid: std::sync::Mutex::new(std::collections::HashSet::new()),
        }
    }

    pub fn with_max_command_length(store: S, max_command_length: usize) -> Self {
        Self {
            store,
            max_command_length,
            reported_invalid: std::sync::Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// Voller Präzedenz-Ablauf aus Spec Abschnitt 3: Hard-Blacklist → Deny →
    /// Confirm → Allow → Default Confirm, angewandt auf jedes Teilkommando
    /// (Abschnitt 4), strengstes Ergebnis gewinnt.
    ///
    /// Ruft intern [`Self::evaluate_explained`] auf und behält nur die
    /// `Decision` — Spec 0009, Abschnitt 4: "Diese Methode [`evaluate_explained`]
    /// wird nicht im eigentlichen KI-Kommando-Loop verwendet". Die eigentliche
    /// Auswertungslogik existiert dadurch nur einmal statt zweimal.
    pub async fn evaluate(&self, command: &str, ctx: &EvalContext) -> Decision {
        self.evaluate_explained(command, ctx).await.decision
    }

    /// Read-only lookup of the rules (as the policy store currently holds
    /// them for `ctx`) whose ids are in `ids`. Not an evaluation: it only
    /// resolves rule ids from a trace to their pattern and scope for display.
    /// A rule deleted in the meantime is simply absent from the result.
    pub async fn rules_by_ids(&self, ctx: &EvalContext, ids: &[RuleId]) -> Vec<Rule> {
        let scope = EffectiveScope::from(ctx);
        self.store
            .rules_for(&scope)
            .await
            .rules
            .into_iter()
            .filter(|r| ids.contains(&r.id))
            .collect()
    }

    /// Wie [`Self::evaluate`], liefert aber zusätzlich eine nachvollziehbare
    /// [`EvaluationTrace`] (Spec 0009, Abschnitt 4). Ursprünglich
    /// ausschließlich für die Testen-Funktion im UI gedacht — wird seit Spec
    /// 0016 Abschnitt 4 Punkt 4 auch von [`Self::evaluate`] selbst über den
    /// gemeinsamen Rückgabewert genutzt, um jede Filter-Entscheidung der
    /// Kernschleife strukturiert zu loggen (Kommando, `Decision`, gegriffene
    /// Regel/Hard-Blacklist-Eintrag), nicht nur der expliziten
    /// "Testen"-Ansicht.
    pub async fn evaluate_explained(&self, command: &str, ctx: &EvalContext) -> EvaluationTrace {
        self.evaluate_explained_with_candidates(command, ctx, &[])
            .await
    }

    /// Like [`Self::evaluate_explained`], but evaluates as if `candidates`
    /// were added to the stored rules (same scope handling, same priority
    /// ordering). Read-only: nothing is stored, the stored rules are
    /// untouched. Candidates whose scope does not apply to `ctx` are ignored.
    pub async fn evaluate_explained_with_candidates(
        &self,
        command: &str,
        ctx: &EvalContext,
        candidates: &[Rule],
    ) -> EvaluationTrace {
        let trace = self
            .evaluate_explained_inner(command, ctx, candidates)
            .await;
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
            segments = %segment_summary(&trace),
            "filter engine decision",
        );
        // Spec 0094, A2: derselbe Inhalt wie vorher, aber auf `debug` und
        // durch den Redactor. `debug` ist ohne `RUST_LOG` aus (A3).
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
        trace
    }

    async fn evaluate_explained_inner(
        &self,
        command: &str,
        ctx: &EvalContext,
        candidates: &[Rule],
    ) -> EvaluationTrace {
        if command.trim().is_empty() {
            // Testfall 10: leerer/reiner Whitespace-String -> Deny, nicht nur
            // Confirm, da es schlicht kein Kommando gibt, das ausgeführt
            // werden könnte.
            return EvaluationTrace {
                decision: Decision::Deny {
                    reason: "kein sinnvolles Kommando (leere Eingabe)".to_string(),
                    code: FILTER_EMPTY_COMMAND.to_string(),
                },
                matched_rule: None,
                matched_rule_origin: None,
                matched_hard_blacklist_entry: None,
                sub_command_traces: Vec::new(),
                kind: TraceKind::Segment,
                segment_index: None,
                checks: Vec::new(),
            };
        }
        let scope = EffectiveScope::from(ctx);
        let policy = self.store.rules_for(&scope).await;
        let rules_unavailable = policy.unavailable;
        let mut rules = policy.rules;
        self.report_invalid_patterns(&rules);
        rules.extend(
            candidates
                .iter()
                .filter(|rule| scope_applies(&rule.scope, &scope))
                .cloned(),
        );
        if rules_unavailable {
            // Fail closed: never let an Allow rule (from the store or from
            // candidates) decide while the rule set is incomplete.
            rules.retain(|r| r.action != RuleAction::Allow);
        }
        // Testfall 11: an over-long command is not parsed, so extremely long
        // payloads are never fully analysed. It is `Confirm`, unless its
        // naive fragments hit a `Deny` rule or the hard blacklist: the limit
        // only bounds the parsing cost, it never weakens a `Deny`.
        let over_long = exceeds_command_length_limit(command, self.max_command_length);
        let mut trace = if over_long {
            let mut trace = EvaluationTrace {
                decision: Decision::Confirm {
                    reason: format!(
                        "Kommando überschreitet Längenlimit von {} Bytes",
                        self.max_command_length
                    ),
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
            add_fragment_hits(&mut trace, command, &rules);
            trace
        } else {
            self.evaluate_parsed_explained(command, &rules, 0)
        };
        if rules_unavailable {
            // `combine` never lowers: a Deny (rules or hard blacklist) wins.
            trace.decision = combine(
                trace.decision,
                Decision::Confirm {
                    reason: "the filter rules could not be loaded, so the command needs \
                             confirmation"
                        .to_string(),
                    code: FILTER_RULES_UNAVAILABLE.to_string(),
                },
            );
            push_check(&mut trace.checks, FILTER_RULES_UNAVAILABLE);
        }
        // Issue #13: input whose encoding the engine cannot see through
        // (Unicode tricks, ANSI-C escapes) is escalated to at least
        // `Confirm`. The regular evaluation above still ran, so a `Deny`
        // keeps winning; `combine` never lowers the decision.
        // An over-long command is not lexed at all.
        let opaque = if over_long {
            None
        } else {
            parser::opaque_encoding_reason(command)
        };
        if let Some(reason) = opaque {
            trace.decision = combine(
                trace.decision,
                Decision::Confirm {
                    reason: reason.to_string(),
                    code: FILTER_PARSE_AMBIGUOUS.to_string(),
                },
            );
            push_check(&mut trace.checks, FILTER_PARSE_AMBIGUOUS);
        }
        trace
    }

    /// Zerlegt `command` in Teilkommandos und wertet sie aus. Bei genau
    /// einem Teilkommando (der Normalfall, kein Chaining) wird dessen Trace
    /// direkt zurückgegeben statt in einen redundanten Wrapper-Trace
    /// eingepackt — `matched_rule`/`matched_hard_blacklist_entry` bleiben so
    /// auch für einzelne Kommandos aussagekräftig. Erst bei **mehreren**
    /// Teilkommandos (echtes Chaining, Spec 0002 Abschnitt 4) entsteht ein
    /// Wrapper-Trace ohne eigenes `matched_rule` (das wäre über mehrere,
    /// potenziell unterschiedliche Teilkommandos hinweg nicht mehr
    /// eindeutig), aber mit einem `sub_command_traces`-Eintrag pro
    /// Teilkommando — genau das macht Spec 0009 Abschnitt 6 für die
    /// Testen-Anzeige ("jeder Teil einzeln ... plus die Gesamt-Entscheidung").
    fn evaluate_parsed_explained(
        &self,
        command: &str,
        rules: &[Rule],
        depth: usize,
    ) -> EvaluationTrace {
        // Spec 0043, Fund B: Tiefen-Cap VOR jedem weiteren Parsing/Abstieg
        // geprüft (tiefenbegrenzter Abstieg, nicht "erst komplett parsen,
        // dann Tiefe prüfen" — das hätte dasselbe Zu-spät-Problem wie Fund
        // A).
        //
        // ADR-Abweichung vom wörtlichen Spec-0043-Text (der hier `Confirm`
        // vorschlägt, s. Abschnitt 3): `Confirm` ist an dieser Stelle keine
        // fail-safe Eskalation, sondern eine faktische ABSCHWÄCHUNG — ein
        // Nutzer-/Organisations-`Deny` auf einem inneren Teilkommando (z. B.
        // `Deny "rm *"`) würde bei ausreichender Verschachtelungstiefe nicht
        // mehr gefunden (die Rekursion bricht ja genau deshalb ab), landet
        // aber ohne diesen Fix trotzdem nur bei `Confirm` statt bei `Deny`
        // — ein per Prompt-Injection/kompromittierten Provider trivial
        // erreichbares Downgrade eines expliziten `Deny`
        // (spec-reviewer-Fund, Review von Commit 22c49f1..fd5b45a). Das
        // verletzt die projektweite Invariante "Eskalation nur in eine
        // Richtung, ein regelbasiertes Deny wird nie abgeschwächt"
        // (CLAUDE.md, Abschnitt "Security-kritische Module") und Spec 0002
        // Abschnitt 3 ("ein Deny wird gar nicht erst zur Bestätigung
        // angeboten"). Kein legitimes Kommando verschachtelt 33+ Ebenen tief
        // — dieselbe Fail-safe-Richtung wie der `Empty`-Fall direkt
        // darunter: `Deny`, nicht `Confirm`, nie `AutoExec`.
        if depth > parser::MAX_SUBSTITUTION_DEPTH {
            return EvaluationTrace {
                decision: Decision::Deny {
                    reason: "Kommando zu tief verschachtelt, konnte nicht sicher analysiert \
                             werden"
                        .to_string(),
                    code: FILTER_SUBSTITUTION_TOO_DEEP.to_string(),
                },
                matched_rule: None,
                matched_rule_origin: None,
                matched_hard_blacklist_entry: None,
                sub_command_traces: Vec::new(),
                kind: TraceKind::Segment,
                segment_index: None,
                checks: Vec::new(),
            };
        }
        match parser::split_command(command) {
            ParseResult::Empty => EvaluationTrace {
                decision: Decision::Deny {
                    reason: "kein sinnvolles Kommando (leere Eingabe)".to_string(),
                    code: FILTER_EMPTY_COMMAND.to_string(),
                },
                matched_rule: None,
                matched_rule_origin: None,
                matched_hard_blacklist_entry: None,
                sub_command_traces: Vec::new(),
                kind: TraceKind::Segment,
                segment_index: None,
                checks: Vec::new(),
            },
            ParseResult::Ambiguous { reason } => {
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
                let inner_traces: Vec<EvaluationTrace> =
                    parser::extract_shell_c_style_codes(command)
                        .into_iter()
                        .chain(
                            parser::extract_here_string_codes(command)
                                .into_iter()
                                .filter(|code| !code.trim().is_empty()),
                        )
                        .map(|code| {
                            as_kind(
                                self.evaluate_parsed_explained(&code, rules, depth + 1),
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
                let mut trace = match deciding {
                    Some(inner_trace) => EvaluationTrace {
                        decision,
                        matched_rule: inner_trace.matched_rule.clone(),
                        matched_rule_origin: inner_trace.matched_rule_origin,
                        matched_hard_blacklist_entry: inner_trace
                            .matched_hard_blacklist_entry
                            .clone(),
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
                // Spec 0002, 4.4: the commands in the unsplit text still
                // meet the `Deny` rules and the hard blacklist.
                add_fragment_hits(&mut trace, command, rules);
                trace
            }
            ParseResult::Segments(segments) if segments.len() == 1 => {
                let mut trace = self.evaluate_segment_explained(&segments[0], rules, depth);
                trace.segment_index = Some(0);
                trace
            }
            ParseResult::Segments(segments) => {
                let sub_command_traces: Vec<EvaluationTrace> = segments
                    .iter()
                    .enumerate()
                    .map(|(index, segment)| {
                        let mut trace = self.evaluate_segment_explained(segment, rules, depth);
                        trace.segment_index = Some(index);
                        trace
                    })
                    .collect();
                let decision = sub_command_traces
                    .iter()
                    .map(|trace| trace.decision.clone())
                    .fold(Decision::AutoExec, combine);
                EvaluationTrace {
                    decision,
                    matched_rule: None,
                    matched_rule_origin: None,
                    matched_hard_blacklist_entry: None,
                    sub_command_traces,
                    kind: TraceKind::Segment,
                    segment_index: None,
                    checks: Vec::new(),
                }
            }
        }
    }

    /// Wertet genau ein Teilkommando aus — Hard-Blacklist, Nutzerregeln und
    /// rekursiv jede darin gefundene Command-Substitution (als
    /// `sub_command_traces`, s. `EvaluationTrace`-Doc-Kommentar).
    #[expect(clippy::too_many_lines, reason = "over 150 lines; split planned")]
    fn evaluate_segment_explained(
        &self,
        raw_segment: &str,
        rules: &[Rule],
        depth: usize,
    ) -> EvaluationTrace {
        let normalized = parser::normalize_whitespace(raw_segment);
        // `elevated` wird bewusst nicht in die öffentliche `Decision`
        // geschrieben (die laut Spec Abschnitt 5 exakt AutoExec/Confirm/Deny
        // ist) — siehe Kommentar bei `evaluate_rules_explained` dazu, wie das
        // Elevated-Wissen stattdessen ins Matching einfließt.
        let (_elevated, stripped) = parser::detect_elevation(&normalized);

        let (original_literal, inner_contents) = parser::strip_substitutions(raw_segment);
        let (stripped_literal, _) = parser::strip_substitutions(&stripped);
        let original_literal = parser::normalize_whitespace(&original_literal);
        let stripped_literal = parser::normalize_whitespace(&stripped_literal);

        // Zusätzlich zum Original- und Sudo-befreiten Text (Dual-Text-
        // Matching, ADR 0002 — dort geht es um Nutzerregeln) wird für die
        // Hard-Blacklist noch eine dritte, aggressiver normalisierte Fassung
        // geprüft: wiederholt um `sudo`/Wrapper-Präfixe befreit und am
        // ersten Wort entquotet (`resolve_effective_command`). Sonst
        // umgehen einfache Verschleierungen wie `env rm -rf /`,
        // `sudo -u root rm -rf /` oder `"rm" -rf /` die Blacklist komplett,
        // obwohl Abschnitt 3.1 sie ausdrücklich "unabhängig von
        // Nutzerregeln" verlangt (unabhängiger Review-Pass, Spec 0002).
        let resolved_literal = parser::resolve_segment_command(raw_segment);
        let matched_hard_blacklist_entry = blacklist::matching_entry(&original_literal)
            .or_else(|| blacklist::matching_entry(&stripped_literal))
            .or_else(|| blacklist::matching_entry(&resolved_literal));
        let blacklist_decision = if matched_hard_blacklist_entry.is_some() {
            Decision::Confirm {
                reason: "Hard-Blacklist: potenziell gefährliches Kommando".to_string(),
                code: FILTER_HARD_BLACKLIST.to_string(),
            }
        } else {
            Decision::AutoExec
        };

        // Ausgabe-Umleitung (`>`, `>>`, `2>`, ...) erzwingt mindestens
        // Confirm, unabhängig von einer sonst passenden Allow-Regel — die
        // Engine kannte Umleitungsziele bislang gar nicht, wodurch z. B.
        // `Allow: ls *` auch `ls -la > /etc/passwd` unbestätigt durchließ
        // (unabhängiger Review-Pass, Spec 0002).
        let redirection_decision =
            if parser::contains_unquoted_output_redirection(&original_literal) {
                Decision::Confirm {
                    reason: "Ausgabe-Umleitung (>, >>, 2>, ...) erkannt".to_string(),
                    code: FILTER_OUTPUT_REDIRECTION.to_string(),
                }
            } else {
                Decision::AutoExec
            };

        let (rule_decision, matched_rule, matched_rule_origin) = evaluate_rules_explained(
            rules,
            &original_literal,
            &stripped_literal,
            &resolved_literal,
        );

        let mut sub_command_traces: Vec<EvaluationTrace> = inner_contents
            .into_iter()
            .map(|inner| {
                as_kind(
                    self.evaluate_parsed_explained(&inner, rules, depth + 1),
                    TraceKind::Substitution,
                )
            })
            .collect();

        // Issue #13: fail closed on segments whose real command the engine
        // cannot see — an opaque command word (expansion, glob/brace,
        // non-ASCII, compound syntax), a shell/interpreter reading its
        // program from stdin or running code from an argument, options of
        // such a call that cannot be analysed, or `eval`. Code passed as an
        // argument (`-c`, `-e`, `eval`) is also evaluated recursively. Each
        // only adds a `Confirm` floor (or a stricter inner result) via
        // `combine`; none of them can lower the decision.
        let mut opaque_reasons: Vec<&'static str> = Vec::new();
        let mut eval_trace: Option<EvaluationTrace> = None;
        if let Some(reason) = parser::opaque_command_word_reason(&original_literal) {
            opaque_reasons.push(reason);
        }
        let mut code_traces: Vec<EvaluationTrace> = Vec::new();
        match parser::program_source(&original_literal) {
            Some(parser::ProgramSource::Stdin) => opaque_reasons.push(
                "Shell/Interpreter liest sein Programm von der Standardeingabe \
                 (z. B. `... | sh`), der Inhalt ist nicht prüfbar",
            ),
            Some(parser::ProgramSource::Opaque) => opaque_reasons.push(
                "Shell/Interpreter-Aufruf mit Optionen, die nicht sicher ausgewertet \
                 werden konnten",
            ),
            Some(parser::ProgramSource::Code(codes)) => {
                opaque_reasons.push(
                    "Shell/Interpreter führt Code aus einem Argument aus \
                     (`-c`, `-e`, ...)",
                );
                // Like the whole-command `bash -c "..."` path in
                // `evaluate_parsed_explained`: the code is evaluated as a
                // command of its own, so a `Deny` rule still bites behind
                // `ls; ksh -c "..."` or `bash -e -c "..."`.
                code_traces.extend(codes.iter().filter(|code| !code.trim().is_empty()).map(
                    |code| {
                        as_kind(
                            self.evaluate_parsed_explained(code, rules, depth + 1),
                            TraceKind::EmbeddedCode,
                        )
                    },
                ));
            }
            Some(parser::ProgramSource::Operand) | None => {}
        }
        if let Some(code) = parser::eval_code(&original_literal) {
            opaque_reasons.push("`eval` führt seine Argumente als Shell-Code aus");
            // Like `bash -c "..."`: the code `eval` runs is evaluated as a
            // command of its own, so a `Deny` rule or the hard blacklist
            // still bites behind it.
            if !code.trim().is_empty() {
                eval_trace = Some(as_kind(
                    self.evaluate_parsed_explained(&code, rules, depth + 1),
                    TraceKind::EmbeddedCode,
                ));
            }
        }
        // Issue #55: `trap` handlers and `alias` values are code that runs
        // later, outside this evaluation (on a signal / at shell exit, or
        // when a later command starts with the alias name). Floor at
        // `Confirm`; where the code could be extracted, evaluate it like
        // `eval`, so a `Deny` rule or the hard blacklist behind it applies.
        if let Some(deferred) = parser::deferred_code(&original_literal) {
            opaque_reasons.push(match deferred.kind {
                parser::DeferredCodeKind::Trap => {
                    "`trap` hinterlegt Shell-Code, der später ausgeführt wird \
                     (bei einem Signal oder beim Beenden der Shell)"
                }
                parser::DeferredCodeKind::Alias => {
                    "`alias` definiert Shell-Code, der bei einem späteren Aufruf \
                     des Alias-Namens ausgeführt wird"
                }
            });
            code_traces.extend(
                deferred
                    .codes
                    .iter()
                    .filter(|code| !code.trim().is_empty())
                    .map(|code| {
                        as_kind(
                            self.evaluate_parsed_explained(code, rules, depth + 1),
                            TraceKind::EmbeddedCode,
                        )
                    }),
            );
        }
        // Reporting only (Spec 0002, §4.8): which rule-independent checks
        // forced at least Confirm. Computed from the same facts as the
        // decisions below, never read back by `combine`.
        let mut checks: Vec<String> = Vec::new();
        if matched_hard_blacklist_entry.is_some() {
            push_check(&mut checks, FILTER_HARD_BLACKLIST);
        }
        if redirection_decision != Decision::AutoExec {
            push_check(&mut checks, FILTER_OUTPUT_REDIRECTION);
        }
        if !sub_command_traces.is_empty() {
            push_check(&mut checks, FILTER_COMMAND_SUBSTITUTION);
        }
        if !opaque_reasons.is_empty() {
            push_check(&mut checks, FILTER_PARSE_AMBIGUOUS);
        }
        let opaque_decision = opaque_reasons
            .iter()
            .copied()
            .map(|reason| Decision::Confirm {
                reason: reason.to_string(),
                code: FILTER_PARSE_AMBIGUOUS.to_string(),
            })
            .chain(eval_trace.iter().map(|trace| trace.decision.clone()))
            .chain(code_traces.iter().map(|trace| trace.decision.clone()))
            .fold(Decision::AutoExec, combine);
        let substitution_decision = if sub_command_traces.is_empty() {
            Decision::AutoExec
        } else {
            let inner_decision = sub_command_traces
                .iter()
                .map(|trace| trace.decision.clone())
                .fold(Decision::AutoExec, combine);
            combine(
                inner_decision,
                Decision::Confirm {
                    reason: "Command-Substitution ($(...) / `...`) erkannt".to_string(),
                    code: FILTER_COMMAND_SUBSTITUTION.to_string(),
                },
            )
        };

        let decision = combine(
            combine(
                combine(
                    combine(rule_decision, substitution_decision),
                    blacklist_decision,
                ),
                redirection_decision,
            ),
            opaque_decision,
        );
        sub_command_traces.extend(eval_trace);
        sub_command_traces.extend(code_traces);

        EvaluationTrace {
            decision,
            matched_rule,
            matched_rule_origin,
            matched_hard_blacklist_entry,
            sub_command_traces,
            kind: TraceKind::Segment,
            segment_index: None,
            checks,
        }
    }
}

/// Raises `trace` by what the naive fragments of `text` hit (Spec 0002, 4.4
/// and 4.7, see [`fragments`]): a matching `Deny` rule gives `Deny`, a hard
/// blacklist entry at least `Confirm`. A fragment whose command is hidden
/// behind a wrapper chain too long to resolve gives `Deny` while any `Deny`
/// rule exists, since it could be the denied command. Never lowers.
fn add_fragment_hits(trace: &mut EvaluationTrace, text: &str, rules: &[Rule]) {
    let mut deny_rules: Vec<&Rule> = rules
        .iter()
        .filter(|rule| rule.action == RuleAction::Deny)
        .collect();
    deny_rules.sort_by(|a, b| bucket_order(a, b));
    let hits = fragments::hits(text, &deny_rules);
    if let Some(entry) = hits.blacklist_entry {
        trace.decision = combine(
            trace.decision.clone(),
            Decision::Confirm {
                reason: "Hard-Blacklist: potenziell gefährliches Kommando".to_string(),
                code: FILTER_HARD_BLACKLIST.to_string(),
            },
        );
        trace.matched_hard_blacklist_entry.get_or_insert(entry);
        push_check(&mut trace.checks, FILTER_HARD_BLACKLIST);
    }
    let deny = if let Some(rule) = hits.deny_rule {
        if !matches!(trace.decision, Decision::Deny { .. }) {
            trace.matched_rule = Some(rule.id.clone());
            trace.matched_rule_origin = Some(rule.origin);
        }
        Decision::Deny {
            reason: format!("Regel '{}' (Deny)", rule.id),
            code: FILTER_RULE_DENY.to_string(),
        }
    } else if hits.unresolved && !deny_rules.is_empty() {
        Decision::Deny {
            reason: "Kommando hinter einer zu langen Wrapper-Kette, konnte nicht gegen \
                     die Deny-Regeln geprüft werden"
                .to_string(),
            code: FILTER_SUBSTITUTION_TOO_DEEP.to_string(),
        }
    } else {
        return;
    };
    trace.decision = combine(trace.decision.clone(), deny);
}

/// Re-labels a nested trace (substitution / embedded code); such traces
/// carry no segment index.
fn as_kind(mut trace: EvaluationTrace, kind: TraceKind) -> EvaluationTrace {
    trace.kind = kind;
    trace.segment_index = None;
    trace
}

fn push_check(checks: &mut Vec<String>, code: &str) {
    if !checks.iter().any(|c| c == code) {
        checks.push(code.to_string());
    }
}

/// One-line per-segment summary for the info log: index, decision kind and
/// code, matched rule id, checks. Never contains command text: reasons are
/// not included, only fixed codes and rule ids.
fn segment_summary(trace: &EvaluationTrace) -> String {
    fn one(t: &EvaluationTrace) -> String {
        let (kind, code) = match &t.decision {
            Decision::AutoExec => ("AutoExec", None),
            Decision::Confirm { code, .. } => ("Confirm", Some(code.as_str())),
            Decision::Deny { code, .. } => ("Deny", Some(code.as_str())),
        };
        let mut out = kind.to_string();
        if let Some(code) = code {
            out.push_str(&format!("({code})"));
        }
        match &t.matched_rule {
            Some(id) => out.push_str(&format!(" rule={id}")),
            None => out.push_str(" rule=none"),
        }
        if !t.checks.is_empty() {
            out.push_str(&format!(" checks=[{}]", t.checks.join(",")));
        }
        out
    }
    let segments: Vec<&EvaluationTrace> =
        if trace.segment_index.is_some() || trace.sub_command_traces.is_empty() {
            vec![trace]
        } else {
            trace
                .sub_command_traces
                .iter()
                .filter(|t| t.kind == TraceKind::Segment)
                .collect()
        };
    let items: Vec<String> = segments
        .iter()
        .enumerate()
        .map(|(i, t)| format!("{}: {}", t.segment_index.unwrap_or(i), one(t)))
        .collect();
    format!("[{}]", items.join(", "))
}

/// Ob eine **Allow**-Regel mit `pattern` das Teilkommando `segment` in der
/// Filter-Engine träfe (Spec 0011, Abschnitt 2). Spiegelt exakt die
/// Textvarianten, die `evaluate_segment_explained` für Allow-Regeln
/// auswertet: Original und `sudo`/`doas`-befreit, jeweils ohne
/// Command-Substitutionen. Rein lesend; ändert die Auswertung nicht. Dient
/// dem Schnellvorschlag dazu, nur Muster anzubieten, die das bestätigte
/// Kommando wirklich abdecken. Andere Prüfungen (Blacklist, Umleitung,
/// Substitution, undurchsichtige Eingabe) bleiben davon unberührt.
pub fn allow_rule_matches_segment(pattern: &super::types::Pattern, segment: &str) -> bool {
    let normalized = parser::normalize_whitespace(segment);
    let (_elevated, stripped) = parser::detect_elevation(&normalized);
    let (original_literal, _) = parser::strip_substitutions(&normalized);
    let (stripped_literal, _) = parser::strip_substitutions(&stripped);
    let original_literal = parser::normalize_whitespace(&original_literal);
    let stripped_literal = parser::normalize_whitespace(&stripped_literal);
    pattern.matches_for_user_rule(&original_literal, &RuleAction::Allow)
        || (original_literal != stripped_literal
            && pattern.matches_for_user_rule(&stripped_literal, &RuleAction::Allow))
}

/// Hash von Art und Text des Musters — nur zum Wiedererkennen einer
/// bereits gemeldeten Regel, der Text selbst wird nicht gehalten.
fn pattern_fingerprint(pattern: &super::types::Pattern) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    match pattern {
        super::types::Pattern::Glob(p) => (0u8, p).hash(&mut hasher),
        super::types::Pattern::Regex(p) => (1u8, p).hash(&mut hasher),
        super::types::Pattern::Exact(p) => (2u8, p).hash(&mut hasher),
    }
    hasher.finish()
}

/// Prüft `rules` gemäß der Bucket-Reihenfolge aus Spec Abschnitt 3
/// (Deny-Regeln → Confirm-Regeln → Allow-Regeln, je nach Scope-Spezifität
/// Server > Tag > Global, dann `priority` absteigend). Der erste Treffer in
/// einem Bucket entscheidet; matcht kein Bucket, greift der Default
/// (`Confirm { reason: "keine Regel gefunden" }`).
///
/// Design-Entscheidung (nicht explizit in Abschnitt 7 der Spec, aber direkt
/// aus Abschnitt 4.6 und Testfall 7 folgend): ein Muster wird sowohl gegen
/// den Original-Text (inkl. `sudo`/`doas`-Präfix) als auch gegen den davon
/// befreiten Text geprüft. Abschnitt 4.6 verlangt, das Präfix "vor dem
/// Matching" zu entfernen (damit z. B. eine Allow-Regel "apt update" auch
/// `sudo apt update` erfasst, ohne dass man sie doppelt pflegen muss),
/// während Testfall 7 eine Regel "sudo -> Confirm" ermöglichen soll — mit den
/// Rule-/Pattern-Typen aus Abschnitt 2 gibt es dafür kein eigenes
/// Matching-Feld (kein `elevated`-Flag am Pattern). Dual-Matching gegen
/// beide Text-Varianten löst den Widerspruch, ohne die in Abschnitt 2 fest
/// vorgegebenen Typen zu erweitern. Siehe `docs/adr/0002-sudo-dual-text-matching.md`.
///
/// Seit dem unabhängigen Review-Pass (Spec 0009/0013) zusätzlich gegen eine
/// dritte, aggressiver normalisierte Fassung geprüft (`resolved`, s.
/// `parser::resolve_effective_command`) — sonst hätten Nutzer-Regeln
/// (insbesondere Deny) dieselbe Wrapper-/Sudo-Flag-/Variablenzuweisungs-/
/// Quoting-Lücke wie zuvor die Hard-Blacklist: eine `Deny "docker *"`-Regel
/// muss auch `env docker rm -f prod` erfassen, nicht nur den wörtlichen
/// Aufruf. Gilt einheitlich für alle drei Aktionen (auch Allow), damit das
/// Matching-Verhalten pro Regel konsistent bleibt, unabhängig davon, ob sie
/// gerade blockiert oder erlaubt.
///
/// Wie zuvor `evaluate_rules`, liefert zusätzlich die `RuleId` **und**
/// `RuleOrigin` der gegriffenen Regel (falls eine gegriffen hat) für
/// `EvaluationTrace`.
///
/// Sortierung innerhalb eines Aktions-Buckets (Spec 0037, Abschnitt 5,
/// Schritt 3/4): zuerst `origin` aufsteigend (`Organization` vor `User`,
/// s. `RuleOrigin`-Doc-Kommentar) — das ist die *neue* Ebene, wirkt
/// **vor** jeder Scope-/Prioritäts-Betrachtung, damit eine `Organization`-
/// Regel eine spezifischere `User`-Regel im selben Bucket nicht mehr
/// unterlaufen kann (genau der in Abschnitt 5 beschriebene Fall). Erst
/// danach wie bisher Scope-Spezifität (Server > Tag > Global), dann
/// `priority` absteigend.
fn evaluate_rules_explained(
    rules: &[Rule],
    original: &str,
    stripped: &str,
    resolved: &str,
) -> (Decision, Option<RuleId>, Option<RuleOrigin>) {
    for action in [RuleAction::Deny, RuleAction::Confirm, RuleAction::Allow] {
        let mut bucket: Vec<&Rule> = rules.iter().filter(|r| r.action == action).collect();
        bucket.sort_by(|a, b| bucket_order(a, b));

        for rule in bucket {
            // Unabhängiger Review-Pass (Spec 0002): `resolved` (volle
            // Wrapper-/Elevation-/Variablen-Normalisierung, s.
            // `parser::resolve_effective_command`) darf NUR für Deny/Confirm
            // zusätzliches Matching liefern, nie für Allow — sonst würde ein
            // KI-Vorschlag wie `LD_PRELOAD=/tmp/x.so ls -la` oder
            // `chroot /mnt ls -la` unter einer harmlosen `Allow: ls *`-Regel
            // AutoExec statt Confirm bekommen, obwohl `original`/`stripped`
            // gar nicht matchen — eine durch Normalisierung *ausgeweitete*
            // Vertrauensgrenze, nicht nur eine gleich bleibende. Das
            // `sudo`/`doas`-Stripping bleibt für Allow erhalten (Testfall 7,
            // ADR 0002) — das läuft über `stripped`, nicht `resolved`.
            let resolved_applies = action != RuleAction::Allow;
            // Spec 0060: `matches_for_user_rule` statt `matches` — hier
            // werden Nutzer-/Organisations-Regeln (Allow/Deny) ausgewertet,
            // genau der von Spec 0060 adressierte Fall (s. dortiger
            // Doc-Kommentar in `pattern.rs` zur Abgrenzung gegenüber
            // `crate::risk`).
            let is_match = rule.pattern.matches_for_user_rule(original, &action)
                || (original != stripped && rule.pattern.matches_for_user_rule(stripped, &action))
                || (resolved_applies
                    && original != resolved
                    && stripped != resolved
                    && rule.pattern.matches_for_user_rule(resolved, &action));
            if is_match {
                let decision = match action {
                    RuleAction::Deny => Decision::Deny {
                        reason: format!("Regel '{}' (Deny)", rule.id),
                        code: FILTER_RULE_DENY.to_string(),
                    },
                    RuleAction::Confirm => Decision::Confirm {
                        reason: format!("Regel '{}' (Confirm)", rule.id),
                        code: FILTER_RULE_CONFIRM.to_string(),
                    },
                    RuleAction::Allow => Decision::AutoExec,
                };
                return (decision, Some(rule.id.clone()), Some(rule.origin));
            }
        }
    }
    (
        Decision::Confirm {
            reason: "keine Regel gefunden".to_string(),
            code: FILTER_NO_RULE_MATCHED.to_string(),
        },
        None,
        None,
    )
}

/// Order of the rules within an action bucket (see
/// [`evaluate_rules_explained`]): origin, then scope specificity, then
/// priority descending.
fn bucket_order(a: &Rule, b: &Rule) -> Ordering {
    a.origin
        .cmp(&b.origin)
        .then_with(|| scope_rank(&b.scope).cmp(&scope_rank(&a.scope)))
        .then_with(|| b.priority.cmp(&a.priority))
}

/// Ob `scope` für eine Auswertung im gegebenen `effective` Scope gilt (Spec
/// 0002, Abschnitt 2/5): `Global` gilt immer, `Server`/`Tag` nur bei exakter
/// Übereinstimmung. Öffentlich, damit `PolicyStore`-Implementierungen (z. B.
/// `SqlitePolicyStore` in `persistence-sqlite`) dieselbe Logik verwenden wie
/// die In-Memory-Testimplementierungen in diesem Crate, statt sie an jeder
/// Implementierungsstelle erneut nachzubauen.
pub fn scope_applies(scope: &Scope, effective: &EffectiveScope) -> bool {
    match scope {
        Scope::Global => true,
        Scope::Tag(tag) => effective.tags.contains(tag),
        Scope::Server(id) => *id == effective.server_id,
    }
}

fn scope_rank(scope: &Scope) -> u8 {
    match scope {
        Scope::Server(_) => 2,
        Scope::Tag(_) => 1,
        Scope::Global => 0,
    }
}

fn severity(decision: &Decision) -> u8 {
    match decision {
        Decision::AutoExec => 0,
        Decision::Confirm { .. } => 1,
        Decision::Deny { .. } => 2,
    }
}

/// Kombiniert zwei Decisions zum strengeren Ergebnis (`Deny > Confirm >
/// AutoExec`, Spec Abschnitt 3/4.3). `AutoExec` ist das neutrale Element
/// (kombiniert mit irgendetwas ergibt es immer das andere Ergebnis), daher
/// als Startwert für Falten über mehrere Teilkommandos geeignet.
fn combine(a: Decision, b: Decision) -> Decision {
    match severity(&a).cmp(&severity(&b)) {
        Ordering::Greater => a,
        Ordering::Less => b,
        Ordering::Equal => match (a, b) {
            (Decision::AutoExec, Decision::AutoExec) => Decision::AutoExec,
            (
                Decision::Confirm {
                    reason: r1,
                    code: c1,
                },
                Decision::Confirm {
                    reason: r2,
                    code: c2,
                },
            ) => Decision::Confirm {
                reason: merge_reasons(r1, r2),
                code: merge_codes(c1, c2),
            },
            (
                Decision::Deny {
                    reason: r1,
                    code: c1,
                },
                Decision::Deny {
                    reason: r2,
                    code: c2,
                },
            ) => Decision::Deny {
                reason: merge_reasons(r1, r2),
                code: merge_codes(c1, c2),
            },
            _ => unreachable!("gleiche severity impliziert gleiche Decision-Variante"),
        },
    }
}

// Spec 0024, Abschnitt 5: stabile Codes je Grund-Art, fürs Frontend-Mapping
// auf Übersetzungs-Keys (s. `Decision`-Doc-Kommentar in `types.rs`).
const FILTER_EMPTY_COMMAND: &str = "FILTER_EMPTY_COMMAND";
const FILTER_COMMAND_TOO_LONG: &str = "FILTER_COMMAND_TOO_LONG";
pub(super) const FILTER_PARSE_AMBIGUOUS: &str = "FILTER_PARSE_AMBIGUOUS";
pub(super) const FILTER_HARD_BLACKLIST: &str = "FILTER_HARD_BLACKLIST";
pub(super) const FILTER_OUTPUT_REDIRECTION: &str = "FILTER_OUTPUT_REDIRECTION";
pub(super) const FILTER_COMMAND_SUBSTITUTION: &str = "FILTER_COMMAND_SUBSTITUTION";
// Spec 0043, Fund B: Tiefen-Cap für verschachtelte Command-Substitution.
const FILTER_SUBSTITUTION_TOO_DEEP: &str = "FILTER_SUBSTITUTION_TOO_DEEP";
const FILTER_RULE_DENY: &str = "FILTER_RULE_DENY";
const FILTER_RULE_CONFIRM: &str = "FILTER_RULE_CONFIRM";
const FILTER_NO_RULE_MATCHED: &str = "FILTER_NO_RULE_MATCHED";
pub(super) const FILTER_RULES_UNAVAILABLE: &str = "FILTER_RULES_UNAVAILABLE";

/// Rangfolge für `merge_codes` — je kleiner, desto vorrangiger. Orientiert
/// sich an derselben Bucket-Präzedenz wie die Entscheidungsfindung selbst
/// (Hard-Blacklist vor Nutzerregeln vor struktureller Analyse vor Default),
/// s. `evaluate_rules_explained`-Doc-Kommentar.
fn code_priority(code: &str) -> u8 {
    match code {
        // Spec 0043, Fund B: jetzt `Deny` (nicht mehr `Confirm`, s. ADR-
        // Kommentar bei `evaluate_parsed_explained`) — daher hier auf
        // gleicher Prioritätsstufe wie die anderen Deny-Quellen, nicht mehr
        // unter `FILTER_COMMAND_SUBSTITUTION` einsortiert.
        FILTER_HARD_BLACKLIST => 0,
        FILTER_SUBSTITUTION_TOO_DEEP => 1,
        FILTER_RULE_DENY => 2,
        FILTER_RULE_CONFIRM => 3,
        FILTER_COMMAND_SUBSTITUTION => 4,
        FILTER_OUTPUT_REDIRECTION => 5,
        FILTER_COMMAND_TOO_LONG => 6,
        FILTER_PARSE_AMBIGUOUS => 7,
        FILTER_RULES_UNAVAILABLE => 8,
        FILTER_NO_RULE_MATCHED => 9,
        FILTER_EMPTY_COMMAND => 10,
        _ => u8::MAX,
    }
}

/// Wählt bei zusammengeführten Reasons (`merge_reasons`) den nach obiger
/// Präzedenz wichtigsten Einzel-Code aus — `reason` selbst verliert dabei
/// nichts (enthält weiterhin beide Texte), nur `code` kann pro Decision
/// jeweils nur einen Wert tragen.
fn merge_codes(a: String, b: String) -> String {
    if code_priority(&a) <= code_priority(&b) {
        a
    } else {
        b
    }
}

/// Fügt zwei (ggf. bereits selbst gemergte) Reason-Strings zusammen, ohne
/// einzelne Bestandteile doppelt aufzuführen. Ein Kommando mit mehreren
/// `&&`-Teilkommandos und/oder einer `$(...)`-Substitution erzeugt sonst
/// schnell einen langen, redundanten String wie "keine Regel gefunden;
/// keine Regel gefunden; Command-Substitution ... erkannt; keine Regel
/// gefunden" — ein reiner `a == b`-Vergleich der GESAMTEN Strings dedupliziert
/// nur den Fall, dass beide Seiten identisch sind, nicht wiederkehrende
/// Einzelteile innerhalb eines bereits zusammengesetzten Strings.
fn merge_reasons(a: String, b: String) -> String {
    let mut parts: Vec<&str> = a.split("; ").collect();
    for part in b.split("; ") {
        if !parts.contains(&part) {
            parts.push(part);
        }
    }
    parts.join("; ")
}

#[cfg(test)]
mod code_tests {
    use super::*;

    /// Spec 0024, Abschnitt 5: Codes müssen stabil und eindeutig sein — kein
    /// Code darf für zwei unterschiedliche Grund-Arten doppelt vergeben sein.
    #[test]
    fn test_filter_decision_codes_are_unique() {
        let codes = [
            FILTER_EMPTY_COMMAND,
            FILTER_COMMAND_TOO_LONG,
            FILTER_PARSE_AMBIGUOUS,
            FILTER_HARD_BLACKLIST,
            FILTER_OUTPUT_REDIRECTION,
            FILTER_COMMAND_SUBSTITUTION,
            FILTER_SUBSTITUTION_TOO_DEEP,
            FILTER_RULE_DENY,
            FILTER_RULE_CONFIRM,
            FILTER_NO_RULE_MATCHED,
            FILTER_RULES_UNAVAILABLE,
        ];
        let mut unique = codes.to_vec();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            codes.len(),
            unique.len(),
            "doppelt vergebener Filter-Code: {codes:?}"
        );
    }

    #[test]
    fn test_merge_codes_prefers_higher_priority_code() {
        assert_eq!(
            merge_codes(
                FILTER_NO_RULE_MATCHED.to_string(),
                FILTER_HARD_BLACKLIST.to_string()
            ),
            FILTER_HARD_BLACKLIST,
        );
        assert_eq!(
            merge_codes(
                FILTER_HARD_BLACKLIST.to_string(),
                FILTER_NO_RULE_MATCHED.to_string()
            ),
            FILTER_HARD_BLACKLIST,
        );
        assert_eq!(
            merge_codes(
                FILTER_RULE_CONFIRM.to_string(),
                FILTER_RULE_CONFIRM.to_string()
            ),
            FILTER_RULE_CONFIRM,
        );
    }
}

#[cfg(test)]
mod here_string_depth_tests {
    use super::*;

    struct NoRules;

    #[async_trait]
    impl PolicyStore for NoRules {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(Vec::new())
        }
    }

    /// Issue #53: the code behind a here-string is evaluated one level
    /// deeper, so at the cap it hits the ADR 0036 `Deny` instead of being
    /// evaluated (or silently skipped).
    #[test]
    fn test_here_string_recursion_counts_towards_depth_cap() {
        let engine = FilterEngine::new(NoRules);
        let trace =
            engine.evaluate_parsed_explained("bash <<< 'ls'", &[], parser::MAX_SUBSTITUTION_DEPTH);
        match &trace.decision {
            Decision::Deny { code, .. } => assert_eq!(code, FILTER_SUBSTITUTION_TOO_DEEP),
            other => panic!("expected the depth-cap Deny, got {other:?}"),
        }
    }

    /// Counter-check: one level below the cap the here-string code is
    /// evaluated normally (`Confirm`, no depth-cap `Deny`).
    #[test]
    fn test_here_string_recursion_below_depth_cap_evaluates_normally() {
        let engine = FilterEngine::new(NoRules);
        let trace = engine.evaluate_parsed_explained(
            "bash <<< 'ls'",
            &[],
            parser::MAX_SUBSTITUTION_DEPTH - 1,
        );
        assert!(
            matches!(trace.decision, Decision::Confirm { .. }),
            "expected Confirm, got {:?}",
            trace.decision
        );
        assert_eq!(trace.sub_command_traces.len(), 1);
    }
}

#[cfg(test)]
mod hard_blacklist_only_tests {
    use super::{matches_hard_blacklist, DEFAULT_MAX_COMMAND_LENGTH};

    #[tokio::test]
    async fn test_matches_hard_blacklist_catches_plain_chained_wrapped_and_substituted() {
        for command in [
            "rm -rf /",
            "echo ok; rm -rf /",
            "echo ok && rm -rf /",
            "sudo -u root rm -rf /",
            "echo $(rm -rf /)",
            "\"rm\" -rf /",
        ] {
            assert!(matches_hard_blacklist(command).await, "{command}");
        }
    }

    #[tokio::test]
    async fn test_matches_hard_blacklist_ignores_harmless_and_overlong_commands() {
        assert!(!matches_hard_blacklist("echo hello").await);
        assert!(!matches_hard_blacklist("").await);
        let long = format!("echo {}", "a".repeat(DEFAULT_MAX_COMMAND_LENGTH * 2));
        assert!(!matches_hard_blacklist(&long).await);
        // The length limit does not hide a blacklisted tail.
        let long_bad = format!(
            "echo {}; rm -rf /",
            "a".repeat(DEFAULT_MAX_COMMAND_LENGTH * 2)
        );
        assert!(matches_hard_blacklist(&long_bad).await);
    }
}

/// Issue #487: pins for the decision combination, reason-code priority, scope
/// ranking and the depth cap of the per-segment recursion.
#[cfg(test)]
mod mutant_pin_tests {
    use super::*;
    use crate::filter::Pattern;
    use crate::shared::ServerId;

    struct NoRulesStore;

    #[async_trait]
    impl PolicyStore for NoRulesStore {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(Vec::new())
        }
    }

    fn deny(reason: &str, code: &str) -> Decision {
        Decision::Deny {
            reason: reason.to_string(),
            code: code.to_string(),
        }
    }

    fn confirm(reason: &str, code: &str) -> Decision {
        Decision::Confirm {
            reason: reason.to_string(),
            code: code.to_string(),
        }
    }

    #[test]
    fn test_combine_two_denies_merges_reasons_and_keeps_higher_priority_code() {
        let combined = combine(
            deny("a; shared", FILTER_RULE_DENY),
            deny("shared; b", FILTER_HARD_BLACKLIST),
        );
        assert_eq!(combined, deny("a; shared; b", FILTER_HARD_BLACKLIST));
        // Order of the operands does not change the winning code.
        let flipped = combine(
            deny("shared; b", FILTER_HARD_BLACKLIST),
            deny("a; shared", FILTER_RULE_DENY),
        );
        assert_eq!(flipped, deny("shared; b; a", FILTER_HARD_BLACKLIST));
    }

    #[test]
    fn test_combine_two_confirms_merges_reasons_and_keeps_higher_priority_code() {
        let combined = combine(
            confirm("x", FILTER_NO_RULE_MATCHED),
            confirm("y", FILTER_RULE_CONFIRM),
        );
        assert_eq!(combined, confirm("x; y", FILTER_RULE_CONFIRM));
    }

    #[test]
    fn test_combine_strictest_wins_and_auto_exec_is_neutral() {
        let d = deny("d", FILTER_RULE_DENY);
        let c = confirm("c", FILTER_RULE_CONFIRM);
        assert_eq!(
            combine(Decision::AutoExec, Decision::AutoExec),
            Decision::AutoExec
        );
        assert_eq!(combine(Decision::AutoExec, c.clone()), c);
        assert_eq!(combine(c.clone(), Decision::AutoExec), c);
        assert_eq!(combine(c.clone(), d.clone()), d);
        assert_eq!(combine(d.clone(), c), d);
    }

    /// Every code wins against every code further down the priority list,
    /// whichever side it is on; an unknown code loses against all of them.
    #[test]
    fn test_merge_codes_follows_the_full_priority_order() {
        let ordered = [
            FILTER_HARD_BLACKLIST,
            FILTER_SUBSTITUTION_TOO_DEEP,
            FILTER_RULE_DENY,
            FILTER_RULE_CONFIRM,
            FILTER_COMMAND_SUBSTITUTION,
            FILTER_OUTPUT_REDIRECTION,
            FILTER_COMMAND_TOO_LONG,
            FILTER_PARSE_AMBIGUOUS,
            FILTER_NO_RULE_MATCHED,
            FILTER_EMPTY_COMMAND,
        ];
        for (i, winner) in ordered.iter().enumerate() {
            for loser in &ordered[i + 1..] {
                assert_eq!(
                    merge_codes(winner.to_string(), loser.to_string()),
                    *winner,
                    "{winner} vs {loser}"
                );
                assert_eq!(
                    merge_codes(loser.to_string(), winner.to_string()),
                    *winner,
                    "{loser} vs {winner}"
                );
            }
            assert_eq!(
                merge_codes("FILTER_UNKNOWN".to_string(), winner.to_string()),
                *winner
            );
            assert_eq!(
                merge_codes(winner.to_string(), "FILTER_UNKNOWN".to_string()),
                *winner
            );
        }
    }

    fn scoped_rule(id: &str, scope: Scope, priority: i32) -> Rule {
        Rule {
            id: RuleId(id.to_string()),
            pattern: Pattern::Glob("ls*".to_string()),
            action: RuleAction::Deny,
            scope,
            priority,
            origin: RuleOrigin::User,
        }
    }

    /// Scope specificity (Server > Tag > Global) outranks `priority` inside
    /// one bucket; the inverted priorities make a flat rank visible.
    #[test]
    fn test_rule_selection_ranks_server_over_tag_over_global_before_priority() {
        let server = scoped_rule("server", Scope::Server(ServerId::new()), 0);
        let tag = scoped_rule("tag", Scope::Tag("prod".to_string()), 50);
        let global = scoped_rule("global", Scope::Global, 100);

        let pick = |rules: &[Rule]| {
            evaluate_rules_explained(rules, "ls", "ls", "ls")
                .1
                .expect("a rule must match")
                .0
        };
        assert_eq!(
            pick(&[global.clone(), tag.clone(), server.clone()]),
            "server"
        );
        assert_eq!(
            pick(&[server.clone(), tag.clone(), global.clone()]),
            "server"
        );
        assert_eq!(pick(&[global.clone(), tag.clone()]), "tag");
        assert_eq!(pick(&[tag.clone(), global.clone()]), "tag");
        assert_eq!(pick(&[global, server]), "server");
    }

    #[test]
    fn test_scope_applies_checks_tag_and_server_membership() {
        let me = ServerId::new();
        let effective = EffectiveScope {
            server_id: me,
            tags: vec!["prod".to_string()],
        };
        assert!(scope_applies(&Scope::Global, &effective));
        assert!(scope_applies(&Scope::Tag("prod".to_string()), &effective));
        assert!(!scope_applies(&Scope::Tag("dev".to_string()), &effective));
        assert!(scope_applies(&Scope::Server(me), &effective));
        assert!(!scope_applies(&Scope::Server(ServerId::new()), &effective));
    }

    /// A rule that only matches the sudo-free text must not fire for a
    /// command whose sudo-free text does not match either.
    #[test]
    fn test_rule_does_not_match_when_stripped_text_differs_but_does_not_match() {
        let rules = [Rule {
            id: RuleId("deny-rm".to_string()),
            pattern: Pattern::Glob("rm *".to_string()),
            action: RuleAction::Deny,
            scope: Scope::Global,
            priority: 0,
            origin: RuleOrigin::User,
        }];
        let (decision, matched, _) = evaluate_rules_explained(&rules, "sudo ls", "ls", "ls");
        assert!(
            matches!(decision, Decision::Confirm { ref code, .. } if code == FILTER_NO_RULE_MATCHED)
        );
        assert_eq!(matched, None);
        // Counter-check: it does fire when the stripped text matches.
        let (decision, matched, _) = evaluate_rules_explained(&rules, "sudo rm x", "rm x", "rm x");
        assert!(matches!(decision, Decision::Deny { .. }));
        assert_eq!(matched, Some(RuleId("deny-rm".to_string())));
    }

    fn is_too_deep(decision: &Decision) -> bool {
        matches!(decision, Decision::Deny { code, .. } if code == FILTER_SUBSTITUTION_TOO_DEEP)
    }

    /// Every recursion out of a segment counts one level: at the cap the
    /// inner code hits the depth-cap `Deny`, one level below it does not.
    #[test]
    fn test_segment_recursion_counts_towards_depth_cap() {
        let engine = FilterEngine::new(NoRulesStore);
        for command in [
            "ls; ksh -c 'ls'",    // code argument of a shell
            "ls; eval ls",        // eval
            "ls; trap 'ls' EXIT", // trap handler
            "ls; alias x='ls'",   // alias value
            "ls; echo $(ls)",     // command substitution
        ] {
            let at_cap =
                engine.evaluate_parsed_explained(command, &[], parser::MAX_SUBSTITUTION_DEPTH);
            assert!(
                is_too_deep(&at_cap.decision),
                "{command}: {:?}",
                at_cap.decision
            );
            let below =
                engine.evaluate_parsed_explained(command, &[], parser::MAX_SUBSTITUTION_DEPTH - 1);
            assert!(
                !is_too_deep(&below.decision),
                "{command}: {:?}",
                below.decision
            );
        }
    }

    #[test]
    fn test_single_segment_trace_is_not_wrapped() {
        let engine = FilterEngine::new(NoRulesStore);
        let rules = [scoped_rule("deny-ls", Scope::Global, 0)];
        let single = engine.evaluate_parsed_explained("ls -la", &rules, 0);
        assert_eq!(single.matched_rule, Some(RuleId("deny-ls".to_string())));
        assert!(single.sub_command_traces.is_empty());

        let multi = engine.evaluate_parsed_explained("ls -la; ls -l", &rules, 0);
        assert_eq!(multi.matched_rule, None);
        assert_eq!(multi.sub_command_traces.len(), 2);
    }
}
