//! Request metadata (issue #1638): why a provider request is made and for
//! which saved chat session. Metadata only, never content; it travels next to
//! the sealed content in a [`RedactedContext`](super::RedactedContext).

use uuid::Uuid;

/// Which round of a chat turn a request is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatRound {
    /// The round that answers a user message (including queued messages
    /// injected into a later round).
    First,
    /// An automatic follow-up round after an action result.
    FollowUp,
}

/// Why a provider request is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiRequestPurpose {
    /// A chat round (the main conversation).
    ChatTurn(ChatRound),
    /// Summary of older chat rounds.
    Compaction,
    /// Generated chat session title.
    SessionTitle,
    /// Note suggestion at the end of a turn.
    NoteSuggestion,
    /// Risk second opinion for a command or path.
    RiskSecondOpinion,
    /// Prompt-injection check of untrusted content.
    InjectionCheck,
    /// Anything else (note shrinking, connection test, tests).
    Other,
}

/// Metadata of one provider request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestMeta {
    pub purpose: AiRequestPurpose,
    /// The saved chat session the request belongs to; `None` where no saved
    /// chat exists (persistence off, side calls without a session).
    pub chat_session_id: Option<Uuid>,
}

impl RequestMeta {
    pub fn new(purpose: AiRequestPurpose, chat_session_id: Option<Uuid>) -> Self {
        Self {
            purpose,
            chat_session_id,
        }
    }

    /// No saved chat, purpose [`AiRequestPurpose::Other`].
    pub fn other() -> Self {
        Self::new(AiRequestPurpose::Other, None)
    }
}
