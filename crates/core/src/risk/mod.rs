//! Risiko-Indikatoren für KI-vorgeschlagene Aktionen (Spec 0026) — beeinflusst
//! innerhalb DIESES Crates nie die Filter-Engine-`Decision` (`crate::filter`):
//! die Einschätzung wird hier nur berechnet, nicht ausgewertet. Zwei
//! unabhängige Achsen (Server-Risiko/Daten-Risiko), s.
//! `types::RiskAssessment`.
//!
//! **Auf App-Ebene (Spec 0092) mehr als ein informativer Wert:**
//! `app-logic::orchestration::action_exec` liest die hier berechnete
//! Einschätzung und macht bei `Red` auf einer der beiden Achsen (Einstellung
//! „Bei rotem Risiko immer nachfragen" vorausgesetzt) aus einer sonst
//! automatisch laufenden Aktion eine bestätigungspflichtige — auch gegen
//! eine Allow-Regel. S. `docs/adr/0084-red-risk-requires-confirm.md`.
//!
//! `ReadRemoteFile`/`WriteRemoteFile` (Spec 0020) laufen NICHT durch dieses
//! Modul in Form eines eigenen Pfad-Parameters — der Aufrufer (Kernschleife
//! in `app-logic::orchestration`) mappt sie zuerst auf dieselben
//! `sftp-read <pfad>`/`sftp-write <pfad>`-Pseudokommandos, die bereits für
//! die Filter-Engine-Anbindung existieren (Spec 0020, Abschnitt 4.1), und
//! ruft dann [`RuleBasedRiskClassifier::classify`] wie für ein normales Kommando auf
//! — dieselbe Konvention, keine zweite Mapping-Logik in diesem Modul.

mod classifier;
mod glob_pattern;
mod lexical_path;
mod patterns;
mod secret_directory;
mod sftp_word_check;
mod sql_statement;
mod types;
mod unquoted_forms;
mod work_budget;
mod working_directory;
mod wrapper_state;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod property_tests;

#[cfg(test)]
mod tests_chaining;
#[cfg(test)]
mod tests_destructive_families;
#[cfg(test)]
mod tests_secret_path_spellings;
#[cfg(test)]
mod tests_sftp_server_args;
#[cfg(test)]
mod tests_ssh_key_names;

pub use classifier::{
    secret_path_read_reason, sftp_server_invocation_reason, CommandCheckFinding,
    RuleBasedRiskClassifier,
};
pub use types::{RiskAssessment, RiskLevel};
