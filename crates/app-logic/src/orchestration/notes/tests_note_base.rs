//! Issue #2110: what an approved note update is compared with.

use ssh_manager_core::profiles::NoteTarget;
use ssh_manager_core::testing::ServerBuilder;

use super::super::proposal_base::{BaseCheck, ProposalBase};
use super::super::test_support::*;
use super::note_base::{check_note_base, note_base_of_shown};
use super::*;

fn session_and_store(notes: &str) -> (Session, InMemoryProfileStore) {
    let session = session_with_ai_provider(
        MockAiProvider::new(vec![ssh_manager_core::ai::AiEvent::Done]),
        MockSshTransport::default(),
    );
    let store = InMemoryProfileStore::new().with_server(
        ServerBuilder::new()
            .id(session.server_id)
            .name("srv")
            .notes(notes)
            .build(),
    );
    (session, store)
}

#[tokio::test]
async fn test_a_note_update_is_refused_unless_it_matches_the_reviewed_note() {
    let (session, store) = session_and_store("original");
    let target = NoteTarget::Server(session.server_id);
    let reviewed = read_note_base(NoteTargetSelector::CurrentServer, &session, &store).await;
    assert_eq!(
        check_note_base(&reviewed, target, &store).await,
        BaseCheck::Unchanged
    );
    // No base: the target was not resolved or readable at the proposal.
    assert_eq!(
        check_note_base(&ProposalBase::Unknown, target, &store).await,
        BaseCheck::Changed
    );
    // Another resolved target than the reviewed one.
    let other = NoteTarget::Server(ServerId::new());
    assert_eq!(
        check_note_base(&reviewed, other, &store).await,
        BaseCheck::Changed
    );
    // Another target that exists and holds the identical note text.
    let twin_id = ServerId::new();
    store
        .create_server(
            &ServerBuilder::new()
                .id(twin_id)
                .name("twin")
                .notes("original")
                .build(),
        )
        .await
        .unwrap();
    let twin = NoteTarget::Server(twin_id);
    assert_eq!(
        check_note_base(&reviewed, twin, &store).await,
        BaseCheck::Changed
    );
    // A note that cannot be read now.
    store.servers.lock().unwrap().clear();
    assert_eq!(
        check_note_base(&reviewed, target, &store).await,
        BaseCheck::Changed
    );
}

/// The suggestion on disconnect is reviewed against the text its card shows,
/// not against a later read of the stored note.
#[tokio::test]
async fn test_base_of_shown_text_differs_from_a_note_edited_after_the_card_was_built() {
    let (session, store) = session_and_store("edited after the card");
    let target = NoteTarget::Server(session.server_id);
    let reviewed = note_base_of_shown(
        NoteTargetSelector::CurrentServer,
        &session,
        &store,
        "shown on the card",
    )
    .await;
    assert_eq!(
        check_note_base(&reviewed, target, &store).await,
        BaseCheck::Changed
    );
    let shown_equals_stored = note_base_of_shown(
        NoteTargetSelector::CurrentServer,
        &session,
        &store,
        "edited after the card",
    )
    .await;
    assert_eq!(
        check_note_base(&shown_equals_stored, target, &store).await,
        BaseCheck::Unchanged
    );
}
