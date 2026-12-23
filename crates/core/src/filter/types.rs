use serde::{Deserialize, Serialize};

// `ServerId` lebt in `crate::shared` (gemeinsam mit `profiles`), s. dortiger
// Modul-Kommentar für die Begründung.
use crate::shared::ServerId;

/// Ergebnis einer Filter-Auswertung (Spec 0002, Abschnitt 2).
///
/// `code` (Spec 0024, Abschnitt 5): stabiler, sprachunabhängiger Bezeichner
/// der Grund-Art, fürs Frontend-Mapping auf Übersetzungs-Keys — `reason`
/// bleibt der bestehende (deutsche) Anzeigetext, unverändert als Fallback,
/// falls das Frontend einen `code` nicht kennt. Bei mehreren gleichzeitig
/// zutreffenden Gründen (z. B. Hard-Blacklist UND eine passende Regel, s.
/// `engine::combine`) trägt `reason` weiterhin alle zusammengeführten Texte,
/// `code` dagegen nur den nach Präzedenz wichtigsten einzelnen Grund (s.
/// `engine::merge_codes`) — für die Anzeige repräsentativ genug, ohne den
/// Typ auf eine Liste umstellen zu müssen. `String` statt `&'static str`:
/// `Decision` leitet `Deserialize` ab (Rundtrip über Tauri-Events/Tests),
/// ein geliehenes `&'static str`-Feld ist damit nicht kombinierbar (serde
/// kann `'static` nicht aus der Deserializer-Lifetime `'de` herleiten) —
/// die Werte selbst bleiben trotzdem aus einer festen Konstanten-Menge
/// (s. `engine`-Modul), nur die Repräsentation ist `String`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum Decision {
    /// The command may run without asking.
    AutoExec,
    /// The user must confirm; `reason` is shown, `code` is the stable identifier.
    Confirm { reason: String, code: String },
    /// The command is refused and cannot be offered for confirmation.
    Deny { reason: String, code: String },
}

impl Decision {
    fn severity(&self) -> u8 {
        match self {
            Decision::AutoExec => 0,
            Decision::Confirm { .. } => 1,
            Decision::Deny { .. } => 2,
        }
    }

    /// The stricter of two decisions: `Deny` > `Confirm` > `AutoExec`. On
    /// equal severity `self` wins, so an earlier step keeps its code and
    /// reason. This is the only way the escalation chain combines decisions,
    /// which makes "escalate only" a property of the type of operation.
    #[must_use]
    pub fn stricter(self, other: Decision) -> Decision {
        if other.severity() > self.severity() {
            other
        } else {
            self
        }
    }
}

/// Wirkung einer Nutzerregel (Spec 0002, Abschnitt 2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum RuleAction {
    /// macht Kommando AutoExec-fähig
    Allow,
    /// erzwingt Bestätigung, auch wenn andere Regel Allow sagt
    Confirm,
    /// blockt komplett, keine Ausführung möglich
    Deny,
}

/// Eindeutige Kennung einer Nutzerregel (Spec 0009, Abschnitt 3 referenziert
/// `RuleId` in den Tauri-Command-Signaturen, ohne den Typ selbst zu
/// definieren).
///
/// Bewusst ein `String`-Newtype, nicht Uuid-basiert wie `ServerId`/
/// `GroupId`/`ProviderId`: Spec 0002 definiert `Rule.id` von Anfang an als
/// freien `String` (u. a. für sprechende IDs in Tests/Beispielen wie
/// `"allow-ls"`), und Spec 0009s SQL-Schema legt `id TEXT PRIMARY KEY` fest,
/// ohne UUID-Formatierung zu verlangen — `persistence-sqlite` befüllt ihn in
/// der Praxis mit einer frisch generierten UUID (`Uuid::new_v4().to_string()`,
/// analog zu den anderen IDs), aber der Typ selbst bleibt so flexibel wie
/// von Spec 0002 vorgesehen.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct RuleId(pub String);

impl std::fmt::Display for RuleId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Ebene, von der eine Regel stammt (Spec 0037, Abschnitt 5) — zusätzliches
/// Ordnungskriterium innerhalb der bestehenden Präzedenz-Kette aus Spec
/// 0002 Abschnitt 3.
///
/// Deklarationsreihenfolge ist bewusst `Builtin < Organization < User`
/// (per `#[derive(PartialOrd, Ord)]`, s. u.): innerhalb desselben Aktions-
/// Tiers (Deny/Confirm/Allow) sortiert `engine::evaluate_rules_explained`
/// **aufsteigend** nach `origin`, wodurch eine `Organization`-Regel vor
/// einer `User`-Regel gewinnt — unabhängig von deren jeweiliger Scope-
/// Spezifität (Spec 0037, Abschnitt 5, Schritt 3). `Builtin` selbst wird
/// nie auf einer `Rule` gesetzt (die Hard-Blacklist läuft komplett separat
/// über `blacklist::matching_entry`, nicht über `Rule`/`PolicyStore`) —
/// als Ordnungsanker trotzdem Teil des Vokabulars, damit die drei Ebenen
/// aus der Spec vollständig abgebildet sind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleOrigin {
    Builtin,
    Organization,
    User,
}

/// Nutzerdefinierte Regel (Spec 0002, Abschnitt 2; um `origin` erweitert in
/// Spec 0037, Abschnitt 5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub id: RuleId,
    pub pattern: Pattern,
    pub action: RuleAction,
    pub scope: Scope,
    /// höher = wird innerhalb seines Scope-/Action-Buckets zuerst geprüft
    pub priority: i32,
    /// Welche [`PolicySource`](super::PolicySource) diese Regel geliefert
    /// hat (Spec 0037, Abschnitt 5) — der bestehende SQLite-Regelspeicher
    /// (Spec 0009) liefert ausschließlich `RuleOrigin::User`.
    pub origin: RuleOrigin,
}

/// Muster, gegen das ein (bereits in Teilkommandos zerlegtes) Kommando
/// geprüft wird (Spec 0002, Abschnitt 2).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Pattern {
    /// z. B. "ls *", "cat /var/log/*"
    Glob(String),
    /// für komplexere Fälle
    Regex(String),
    /// The whole command part must equal this text.
    Exact(String),
}

/// Geltungsbereich einer Regel (Spec 0002, Abschnitt 2). Spezifität für die
/// Präzedenz-Sortierung (Abschnitt 3): `Server` > `Tag` > `Global`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum Scope {
    Global,
    Server(ServerId),
    /// z. B. "production", "dev"
    Tag(String),
}

/// Eingabe-Kontext einer Auswertung (Spec 0002, Abschnitt 5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalContext {
    /// The server the command is evaluated for.
    pub server_id: ServerId,
    /// The tags of that server.
    pub tags: Vec<String>,
}

/// Von [`EvalContext`] abgeleiteter Scope, den ein `PolicyStore` verwendet,
/// um die für eine Auswertung relevanten Regeln zu bestimmen.
///
/// Die Spec referenziert `EffectiveScope` in der `PolicyStore`-Signatur
/// (Abschnitt 5), definiert den Typ dort aber nicht konkret. Hier als simple
/// Bündelung aus Server-ID und Tags umgesetzt, analog zu `EvalContext` — ein
/// `PolicyStore` kann so unabhängig vom vollen Auswertungs-Kontext
/// implementiert werden.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectiveScope {
    /// The server whose rules apply.
    pub server_id: ServerId,
    /// The tags of that server.
    pub tags: Vec<String>,
}

impl From<&EvalContext> for EffectiveScope {
    fn from(ctx: &EvalContext) -> Self {
        Self {
            server_id: ctx.server_id,
            tags: ctx.tags.clone(),
        }
    }
}

/// Nachvollziehbare Spur einer Auswertung (Spec 0009, Abschnitt 4) für die
/// "Simulationsansicht" der Testen-Funktion im UI. Auch die
/// KI-Kommandoschleife (`app-logic::orchestration`, Spec 0057, §1.1) nutzt
/// `evaluate_explained()`, um `matched_rule`/`matched_rule_origin` für
/// Ledger-`Decision`-Einträge verfügbar zu haben.
///
/// `matched_rule`/`matched_hard_blacklist_entry` sind bewusst unabhängig
/// voneinander gesetzt (beide können gleichzeitig `Some` sein, wenn z. B.
/// sowohl eine passende Nutzerregel als auch die Hard-Blacklist gegriffen
/// haben) — das spiegelt ehrlich wider, dass `combine()` mehrere
/// gleichzeitig zutreffende Faktoren zur strengsten Gesamt-Decision
/// zusammenführt, statt nur einen einzelnen "Gewinner" zu benennen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluationTrace {
    pub decision: Decision,
    /// `None`, falls keine Nutzerregel gegriffen hat (Hard-Blacklist/Default
    /// war ausschlaggebend) — bei mehreren Teilkommandos (Chaining) auf der
    /// obersten Ebene ebenfalls `None`, da dort kein einzelnes `matched_rule`
    /// mehr sinnvoll ist (s. `sub_command_traces`).
    pub matched_rule: Option<RuleId>,
    /// `RuleOrigin` der unter `matched_rule` gegriffenen Regel (Spec 0037,
    /// Abschnitt 5, letzter Satz) — `None` unter denselben Bedingungen wie
    /// `matched_rule` (immer gemeinsam `Some`/`None`).
    pub matched_rule_origin: Option<RuleOrigin>,
    /// Anzeigetext des gegriffenen Hard-Blacklist-Musters, falls eines
    /// gegriffen hat (s. `crate::filter::hard_blacklist_patterns`).
    pub matched_hard_blacklist_entry: Option<String>,
    /// Ein Trace pro Teilkommando bei Chaining (Spec 0002, Abschnitt 4) UND
    /// pro `$(...)`/Backtick-Command-Substitution — beide Fälle nutzen
    /// dasselbe Feld, da für die Erklärbarkeit derselbe Gedanke gilt: "das
    /// hier ist ein eigenständig ausgewerteter Teil, der zur
    /// Gesamt-Entscheidung beigetragen hat".
    pub sub_command_traces: Vec<EvaluationTrace>,
    /// What this trace describes (Spec 0002, §4.8). Top-level traces and
    /// the single-segment case are `Segment`.
    #[serde(default)]
    pub kind: TraceKind,
    /// Position of the segment within the command that was split; `Some`
    /// only for `Segment` traces of a split command (also for a command
    /// with one segment: `Some(0)`). Nested commands (substitution,
    /// embedded code) are indexed within their own text.
    #[serde(default)]
    pub segment_index: Option<usize>,
    /// Rule-independent checks that forced at least `Confirm` on this
    /// trace, as reason codes (`FILTER_HARD_BLACKLIST`,
    /// `FILTER_OUTPUT_REDIRECTION`, `FILTER_COMMAND_SUBSTITUTION`,
    /// `FILTER_PARSE_AMBIGUOUS`). Reporting only: it never feeds back into
    /// the decision. The segment text is deliberately not part of the trace.
    #[serde(default)]
    pub checks: Vec<String>,
}

/// Kind of an [`EvaluationTrace`] inside `sub_command_traces`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum TraceKind {
    /// A pipeline/chain segment (or the command as a whole).
    #[default]
    Segment,
    /// The content of a `$(...)` / backtick substitution.
    Substitution,
    /// Code run by `bash -c`, `eval`, here-strings, `trap`, `alias`, ….
    EmbeddedCode,
}
