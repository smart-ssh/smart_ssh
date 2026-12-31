use chrono::Utc;
use uuid::Uuid;

use super::store::{ProfileResult, ProfileStore};
use super::types::{NoteEditor, NoteRevision, NoteTarget, Server};

/// Ein nicht leerer Abschnitt der effektiven Notizen. `target` sagt, wessen
/// Notiz das ist; `label` ist nur der Anzeigename und kann sich wiederholen
/// (gleichnamige Gruppen), taugt also nicht zum Wiedererkennen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteSection {
    pub target: NoteTarget,
    pub label: String,
    pub text: String,
}

/// Baut den effektiven LLM-Kontext für eine Session zu `server` (Spec 0003,
/// Abschnitt 5.1): Gruppenkette von der Wurzel bis zur unmittelbaren Gruppe,
/// danach der Server selbst — vom Allgemeinen zum Spezifischen. Leere (oder
/// nur aus Whitespace bestehende) Notizen werden übersprungen, statt als
/// leerer `## Kontext: ...`-Abschnitt mitgerendert zu werden.
///
/// Abweichend vom Signatur-Vorschlag in der Spec (`-> String`) liefert diese
/// Funktion `ProfileResult<String>`: eine zyklische Gruppen-Elternkette
/// (durch einen Store-Fehler, s. [`ProfileStore::group_chain`]) muss einen
/// Fehler ergeben können, nicht endlos laufen oder panicken — das lässt sich
/// mit einem reinen `-> String`-Rückgabetyp nicht ausdrücken.
///
/// Design-Entscheidung zu einem offenen Punkt aus Spec Abschnitt 6: es gibt
/// **keine** Kürzung/Priorisierung nach Länge oder Token-Budget — der volle
/// zusammengesetzte Text wird zurückgegeben, egal wie tief die
/// Gruppenhierarchie oder wie lang die einzelnen Notizen sind. Begründung:
/// ein sinnvolles Limit hängt vom tatsächlich verwendeten KI-Modell ab
/// (Kontextfenster, Preis pro Token) — das ist Sache des KI-Kontext-Aufbaus
/// beim Aufrufer dieser Funktion. Würde hier vorab künstlich gekürzt, müsste der Aufrufer diese
/// Kürzung ggf. wieder umgehen oder doppelt Buchhaltung führen. Siehe
/// `docs/adr/0004-effective-notes-kein-truncation-mvp.md`.
///
/// `async`, weil [`ProfileStore::group_chain`] selbst `async` ist.
pub async fn effective_notes(server: &Server, store: &dyn ProfileStore) -> ProfileResult<String> {
    let sections = effective_notes_sections(server, store).await?;
    Ok(sections
        .into_iter()
        .map(|section| format!("## Kontext: {}\n{}", section.label, section.text))
        .collect::<Vec<_>>()
        .join("\n\n"))
}

/// Wie [`effective_notes`], liefert die einzelnen Abschnitte aber
/// unformatiert als [`NoteSection`]s statt als einen
/// zusammengefügten String — Grundlage für den KI-Kontext-Aufbau (Spec
/// 0039): dort muss jeder Abschnitt einzeln über `ai::fence_untrusted`
/// laufen, bevor er in den System-Prompt eingebettet wird, was mit einem
/// bereits zusammengefügten String nicht mehr möglich wäre. Dasselbe gilt
/// für das MCP-Tool `get_server_notes` (Issue #18, ADR 0103: redigiert und
/// gefenct über `app_logic::server_redaction`). `effective_notes` bleibt
/// für die menschliche Vorschau (`preview_effective_notes`) bestehen — die
/// will lesbaren Text, kein Fencing.
pub async fn effective_notes_sections(
    server: &Server,
    store: &dyn ProfileStore,
) -> ProfileResult<Vec<NoteSection>> {
    let mut sections = Vec::new();

    if let Some(group_id) = server.group_id {
        for group in store.group_chain(&group_id).await? {
            let target = NoteTarget::Group(group.id);
            push_section(&mut sections, target, group.name, group.notes);
        }
    }

    push_section(
        &mut sections,
        NoteTarget::Server(server.id),
        format!("Server \"{}\"", server.name),
        server.notes.clone(),
    );

    Ok(sections)
}

fn push_section(sections: &mut Vec<NoteSection>, target: NoteTarget, label: String, text: String) {
    if text.trim().is_empty() {
        return;
    }
    sections.push(NoteSection {
        target,
        label,
        text,
    });
}

/// Erzeugt einen neuen [`NoteRevision`]-Eintrag mit Zeitstempel (Spec 0003,
/// Abschnitt 5.3). Persistiert nichts selbst — das übernimmt
/// [`ProfileStore::record_note_revision`], hier entsteht nur die Struktur.
pub fn record_revision(target: NoteTarget, content: String, editor: NoteEditor) -> NoteRevision {
    NoteRevision {
        id: Uuid::new_v4(),
        target,
        content,
        edited_by: editor,
        created_at: Utc::now(),
    }
}
