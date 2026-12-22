use ssh_manager_core::profiles::{AiAction, NoteTargetSelector};

use super::risk::{sftp_read_pseudo_command, sftp_write_pseudo_command};

/// Menschen-/KI-lesbare Kurzbeschreibung einer Aktion für
/// `MessageContent::ActionRejected.command` (Spec 0021, Abschnitt 3) — für
/// `SuggestCommand` das Kommando selbst, für `ReadRemoteFile`/
/// `WriteRemoteFile` dieselbe Pseudokommando-Form wie in der
/// Filter-Engine-Auswertung (Spec 0020). `ProposeNoteUpdate` folgt "demselben
/// Muster ... aber ohne eigene Sonderbehandlung" (Spec 0021, Abschnitt 3,
/// letzter Absatz) — bekommt trotzdem eine sinnvolle Kurzbezeichnung statt
/// eines rohen Debug-Werts. `GenerateDocument` erreicht diese Funktion nie
/// (durchläuft weder `evaluate_action` noch einen Bestätigungsdialog, s.
/// dort) — der `unreachable!()`-Arm hält dieselbe Invariante fest; `AskUser`
/// wird in `run_one_round` abgefangen und erreicht sie ebenfalls nie.
pub(super) fn describe_rejected_action(action: &AiAction) -> String {
    match action {
        AiAction::SuggestCommand { command } => command.clone(),
        AiAction::ReadRemoteFile { path } => sftp_read_pseudo_command(path),
        AiAction::WriteRemoteFile { path, .. } => sftp_write_pseudo_command(path),
        AiAction::ProposeNoteUpdate { target, .. } => {
            let target_label = match target {
                NoteTargetSelector::CurrentServer => "aktueller Server",
                NoteTargetSelector::CurrentServerGroup => "aktuelle Servergruppe",
            };
            format!("update-note ({target_label})")
        }
        AiAction::GenerateDocument { .. } => unreachable!(
            "GenerateDocument durchläuft nie evaluate_action/einen Bestätigungsdialog, s. dort"
        ),
        AiAction::AskUser { .. } => unreachable!(
            "AskUser is intercepted in run_one_round and never reaches a confirmation dialog"
        ),
    }
}
