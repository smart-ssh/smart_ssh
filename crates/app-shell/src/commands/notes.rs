//! Spec 0008/0057/0058: Notizen (Server/Gruppe, Kürzungs-Vorschlag) — Teil
//! der Spec-0083-Aufteilung von `commands.rs`.

use app_logic::error::ResultCodeExt;
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;

use ssh_manager_core::profiles::{
    effective_notes, record_revision, GroupId, NoteEditor, NoteTarget,
};
use ssh_manager_core::shared::ServerId;

use crate::event_emitter::TauriEventEmitter;
use app_logic::ai_provider_factory::build_ai_provider_from_config_async;
use app_logic::dto::NoteRevisionDto;
use app_logic::error::{CommandResult, StoreResultExt};
use app_logic::orchestration::execute_note_shrink_request;
use app_logic::state::{AppState, SessionId};

use super::ai_providers::active_ai_provider_config;

// --- Spec 0008: Notizen ----------------------------------------------------

#[tauri::command]
pub async fn update_group_notes(
    state: State<'_, AppState>,
    id: GroupId,
    content: String,
) -> CommandResult<()> {
    let revision = record_revision(NoteTarget::Group(id), content, NoteEditor::User);
    state
        .profile_store
        .record_note_revision(&revision)
        .await
        .store_err()?;
    Ok(())
}

#[tauri::command]
pub async fn update_server_notes(
    state: State<'_, AppState>,
    id: ServerId,
    content: String,
) -> CommandResult<()> {
    let revision = record_revision(NoteTarget::Server(id), content, NoteEditor::User);
    state
        .profile_store
        .record_note_revision(&revision)
        .await
        .store_err()?;
    Ok(())
}

/// Spec 0058, Teil 1 (Etappe 5): derselbe Schwellwert wie der
/// Sitzungsende-Kürzungs-Dialog (`orchestration::LARGE_NOTE_DIALOG_
/// THRESHOLD_CHARS`, Etappe 4) — eine Quelle der Wahrheit statt einer
/// zweiten, im Frontend hartkodierten Zahl. Reiner, niemals fehlschlagender
/// Konstanten-Getter (kein `State`/`AppHandle` nötig), trotzdem als
/// `async fn` mit `CommandResult`, konsistent mit jedem anderen Befehl in
/// dieser Datei (das Frontend ruft ohnehin immer über ein `Promise`-
/// basiertes `invoke()` auf).
#[tauri::command]
pub async fn large_note_dialog_threshold_chars() -> CommandResult<u32> {
    Ok(app_logic::orchestration::LARGE_NOTE_DIALOG_THRESHOLD_CHARS as u32)
}

/// Builds the provider for the note-shrink side call (issue #1246: through
/// the registered decorators).
pub(crate) async fn build_note_shrink_provider(
    state: &AppState,
    config: &persistence_sqlite::AiProviderConfig,
) -> Result<
    (
        Box<dyn ssh_manager_core::ai::AiProvider>,
        std::sync::Arc<ai_providers::ProviderBudgetGuard>,
    ),
    app_logic::ai_provider_factory::AiProviderBuildError,
> {
    // Issue #162: note side call, never web tools.
    build_ai_provider_from_config_async(
        &state.rate_limit_registry,
        &state.ai_provider_kinds,
        state.credential_store.clone(),
        config,
        false,
        app_logic::ai_provider_kind::AiProviderBuildPurpose::Notes,
        &state.ai_provider_decorators,
    )
    .await
}

/// Spec 0057, §4.2 (Etappe 4): "Ja, zusammenfassen" — ausgelöst vom
/// Kürzungs-Vorschlags-Dialog (`note-shrink-suggested`), potenziell lange
/// nach dem `disconnect()`, das ihn ursprünglich zeigte. Baut deshalb einen
/// FRISCHEN `AiProvider` aus der aktuell aktiven Provider-Konfiguration —
/// derselbe Aufbau-Pfad wie `connect()`/`test_ai_provider_credentials` —
/// statt sich auf eine (zu diesem Zeitpunkt typischerweise längst
/// beendete) `Session` zu verlassen (s. `orchestration::summarize_note_
/// for_shrink`-Doc-Kommentar). Der API-Key wird hier, synchron in diesem
/// Befehl, EINMALIG aus dem `CredentialStore` gelesen (Spec 0022, Abschnitt
/// 3 — dieselbe Garantie wie bei jedem anderen `build_ai_provider`-Aufruf)
/// und danach nur noch als Teil der fertigen `AiProvider`-Instanz in den
/// Hintergrund-Task verschoben.
///
/// Läuft selbst als eigener `tokio::spawn`-Task (überlebt Navigation weg
/// vom auslösenden Dialog — derselbe Grund wie bei `disconnect()`s
/// Notiz-Vorschlag-Task, Spec 0010 Abschnitt 2 Punkt 6) und mündet bei
/// Erfolg in EXAKT denselben `note-update-suggested`/`NoteSuggestionToast`/
/// `ConfirmationRegistry`-Ablauf wie ein regulärer KI-Notiz-Vorschlag
/// (Spec 0003/0023) — keine zweite, parallele Diff-UI für dieselbe Sache.
/// Der Befehl selbst kehrt sofort zurück, sobald der Task gestartet ist;
/// Erfolg/Fehlschlag des eigentlichen KI-Aufrufs kommen ausschließlich über
/// `note-update-suggested`/`note-shrink-failed` beim Frontend an.
#[tauri::command]
pub async fn request_note_shrink(
    app: AppHandle,
    state: State<'_, AppState>,
    server_id: ServerId,
) -> CommandResult<()> {
    let active_config = active_ai_provider_config(&state).await?;
    // Issue #162: Notiz-Nebenaufruf — nie Web-Werkzeuge.
    let (ai_provider, ai_provider_budget) = build_note_shrink_provider(&state, &active_config)
        .await
        .map_err(app_logic::ai_provider_factory::build_error_to_command)?;
    let provider_label = active_config.display_name.clone();
    let model = active_config.model.clone();
    // spec-reviewer-Fund (Review dieses Schritts): derselbe zusätzliche
    // Redactor-Musterbau wie in `connect()` (s. dortiger Kommentar) — ein
    // per "In Notiz übernehmen"/einem angenommenen KI-Notiz-Vorschlag in
    // die Notiz gelangtes Sudo-Passwort dieses Servers (z. B. aus einem
    // NOPASSWD-/gültiger-Sudo-Timestamp-Fall, der es unredigiert in eine
    // Kommandoausgabe hätte durchreichen lassen) wäre sonst hier nicht
    // erfasst. Kein hinterlegtes Passwort ist kein harter Fehler; ein
    // Lesefehler des Schlüsselbunds wird protokolliert (Issue #36, s.
    // `read_sudo_password_for_redaction`).
    // Issue #1057: same lookup as `connect()`; a failed sudo read or scope
    // lookup keeps the known secrets and flags the request "incomplete".
    let local_tags = if app_logic::dto::is_local(server_id) {
        Some(crate::local_server::synthetic_server(&app)?.tags)
    } else {
        None
    };
    let sudo = app_logic::server_redaction::read_sudo_password_checked_async(
        state.credential_store.clone(),
        server_id,
    )
    .await;
    let (redactor, redaction_incomplete) =
        app_logic::session_extension::redactor_for_sessionless_request(
            state.profile_store.as_ref(),
            sudo,
            state.session_extension.as_deref(),
            server_id,
            local_tags,
        )
        .await;

    let language = crate::ui_language::session_prompt_language(&app);
    crate::background_tasks::app_scope(&app).spawn("note-shrink-request", async move {
        let state = app.state::<AppState>();
        let session_id: SessionId = Uuid::new_v4();
        // Spec 0058, Teil 2: derselbe `is_local`-Verzweigungs-Idiom wie
        // `commands::disconnect`s Kürzungs-Vorschlag oben und
        // `build_session_system_context` — der lokale Pseudo-Server braucht
        // eine grundsätzlich andere Persistenz (`local_server::save_notes`
        // statt `ProfileStore::record_note_revision`, s. `orchestration::
        // NoteShrinkTarget`-Doc-Kommentar).
        let target: Box<dyn app_logic::orchestration::NoteShrinkTarget + '_> =
            if app_logic::dto::is_local(server_id) {
                Box::new(crate::local_server::LocalNoteShrinkTarget { app: app.clone() })
            } else {
                Box::new(app_logic::orchestration::ProfileStoreNoteShrinkTarget {
                    profile_store: state.profile_store.as_ref(),
                    server_id,
                    provider_label,
                    model,
                })
            };
        app_logic::session_extension::notify_note_request_redaction_incomplete(
            &TauriEventEmitter(app.clone()),
            server_id,
            redaction_incomplete,
        );
        execute_note_shrink_request(
            session_id,
            server_id,
            ai_provider.as_ref(),
            &ai_provider_budget,
            redactor.as_ref(),
            &TauriEventEmitter(app.clone()),
            target.as_ref(),
            &state.pending_action_confirmations,
            Some(&state.pending_request_notifier()),
            language,
        )
        .await;
    });

    Ok(())
}

#[tauri::command]
pub async fn list_note_revisions(
    state: State<'_, AppState>,
    target: NoteTarget,
) -> CommandResult<Vec<NoteRevisionDto>> {
    let revisions = state
        .profile_store
        .list_note_revisions(target)
        .await
        .store_err()?;
    Ok(revisions.iter().map(NoteRevisionDto::from).collect())
}

/// Spec 0008, Abschnitt 5: überschreibt die vorherige Revision **nicht**
/// still, sondern erzeugt selbst eine neue Revision mit dem alten Inhalt
/// (append-only) — so bleibt nachvollziehbar, dass ein Rollback
/// stattgefunden hat.
#[tauri::command]
pub async fn rollback_note(
    state: State<'_, AppState>,
    target: NoteTarget,
    revision_id: Uuid,
) -> CommandResult<()> {
    let revisions = state
        .profile_store
        .list_note_revisions(target)
        .await
        .store_err()?;
    let old = revisions
        .iter()
        .find(|r| r.id == revision_id)
        .ok_or("Revision nicht gefunden")
        .or_code("NOTE_REVISION_NOT_FOUND")?;
    let revision = record_revision(target, old.content.clone(), NoteEditor::User);
    state
        .profile_store
        .record_note_revision(&revision)
        .await
        .store_err()?;
    Ok(())
}

/// Spec 0032, Abschnitt 3: Notizen des lokalen Pseudo-Servers laufen nicht
/// über `record_note_revision` (keine `servers`-Zeile, s.
/// `crate::local_server`-Doc-Kommentar) — dediziertes Befehlspaar statt
/// `update_server_notes`/`NoteTarget::Server`, bewusst **ohne**
/// Revisions-Historie.
#[tauri::command]
pub async fn update_local_server_notes(app: AppHandle, content: String) -> CommandResult<()> {
    crate::local_server::save_notes(&app, &content).or_code("LOCAL_SERVER_NOTES_FAILED")
}

#[tauri::command]
pub async fn update_local_server_tags(app: AppHandle, tags: Vec<String>) -> CommandResult<()> {
    crate::local_server::save_tags(&app, &tags)
        .await
        .or_code("LOCAL_SERVER_TAGS_FAILED")
}

#[tauri::command]
pub async fn preview_effective_notes(
    state: State<'_, AppState>,
    server_id: ServerId,
) -> CommandResult<String> {
    let server = state
        .profile_store
        .get_server(&server_id)
        .await
        .store_err()?;
    effective_notes(&server, state.profile_store.as_ref())
        .await
        .map_err(Into::into)
}
