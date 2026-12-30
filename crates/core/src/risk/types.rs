use serde::{Deserialize, Serialize};

/// Risiko-Stufe auf einer der beiden Achsen (Spec 0026, Abschnitt 2). Kein
/// drittes "grün" — Abwesenheit eines Badges im UI bedeutet bereits
/// "laut bekannten Mustern unauffällig" (s. Spec, Abschnitt 1).
///
/// Deklarationsreihenfolge ist absichtlich `None < Yellow < Red` (abgeleitetes
/// `Ord`) — Abschnitt 3 verlangt `max(regelbasiert, KI-Ergebnis)` für die
/// Eskalationslogik, das nutzt genau diese Ordnung direkt über `.max()`,
/// ohne eigene Vergleichslogik.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum RiskLevel {
    None,
    Yellow,
    Red,
}

/// Risiko-Einschätzung einer KI-vorgeschlagenen Aktion (Spec 0026, Abschnitt
/// 1/2) — beeinflusst innerhalb dieses Crates nie die `Decision` der
/// Filter-Engine (`core::filter`): `FilterEngine::evaluate` liest sie nicht,
/// blockiert nichts, führt nichts aus.
///
/// **Auf App-Ebene nicht rein informativ (Spec 0092):**
/// `app-logic::orchestration::action_exec` liest dieses `RiskAssessment` nach
/// der Filter-Engine-Auswertung und macht bei `Red` auf `server_risk` ODER
/// `data_risk` — Einstellung „Bei rotem Risiko immer nachfragen" vorausgesetzt
/// — aus `AutoExec` ein `Confirm`, auch gegen eine Allow-Regel; dieselbe
/// Eskalation greift nachträglich, falls die optionale KI-Zweitmeinung
/// `data_risk` erst nach der Auswertung auf `Red` hebt. S.
/// `docs/adr/0084-red-risk-requires-confirm.md`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct RiskAssessment {
    pub server_risk: RiskLevel,
    /// `None`, solange `server_risk == RiskLevel::None` — welches Muster
    /// gegriffen hat, sonst nichts zu begründen.
    pub server_risk_reason: Option<String>,
    pub data_risk: RiskLevel,
    /// Wie `server_risk_reason`, kann aber nach der optionalen
    /// KI-Zweitmeinung (Abschnitt 3) auf deren Begründung überschrieben
    /// werden, falls sie das regelbasierte Ergebnis anhebt.
    pub data_risk_reason: Option<String>,
    /// `true`, sobald die optionale KI-Zweitmeinung (nur Daten-Risiko-Achse,
    /// Abschnitt 3) tatsächlich eingeflossen ist — unterscheidet "noch nicht
    /// abgefragt" von "abgefragt, aber ergebnislos" für die UI (Abschnitt 4:
    /// Lade-Indikator, solange eine aktivierte Zweitmeinung noch aussteht).
    pub ai_reviewed: bool,
}

/// Ergebnis der Secret-Pfad- bzw. `sftp-server`-Prüfung (Issue #109).
/// Beide Varianten eskalieren gleich (`AutoExec` → `Confirm`); sie
/// unterscheiden nur den Grund, den der Bestätigungsdialog nennt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandCheckFinding {
    /// Die Prüfung hat einen Treffer gefunden.
    Match(&'static str),
    /// Das Kommando ließ sich nicht prüfen (Längen- oder
    /// Verschachtelungsgrenze, zu viele nur shell-abhängig als Umleitung
    /// gelesene Wörter oder aufgebrauchtes Arbeitsbudget) — fail-safe wie ein
    /// Treffer behandelt.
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
