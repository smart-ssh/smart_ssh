//! History with every `MessageContent` variant and every `Role`, shared by
#![allow(dead_code)]
//! `history_rendering.rs` and `history_request_bodies.rs`.

use ssh_manager_core::ai::{
    default_action_schemas, ChatMessage, DefaultOutputRedactor, ExtensionMedia, ExtensionPart,
    ExtensionSource, MessageContent, RejectionReason, Role, SealedContent, SessionContext,
    WebActivity, WebActivityKind,
};
use ssh_manager_core::profiles::AskUserOption;
use ssh_manager_core::ssh::CommandOutput;

pub fn every_variant() -> Vec<ChatMessage> {
    let part = ExtensionPart {
        extension: "ext".into(),
        kind: "file".into(),
        id: "1".into(),
        label: "notes.txt".into(),
        media: ExtensionMedia::Text,
        estimated_tokens: 1,
    };
    let sealed = SealedContent::seal(
        &part,
        ExtensionSource::LocalFile,
        None,
        &DefaultOutputRedactor::new(),
    )
    .expect("sealing a text part works");
    let msg = |role, content| ChatMessage { role, content };
    vec![
        msg(Role::User, MessageContent::Text("hello".into())),
        msg(
            Role::ActionResult,
            MessageContent::CommandResult {
                command: "ls".into(),
                output: CommandOutput {
                    stdout: b"a".to_vec(),
                    stderr: b"b".to_vec(),
                    exit_code: Some(0),
                    truncated: false,
                },
                cancelled: false,
                waiting_for_input: false,
            },
        ),
        msg(
            Role::ActionResult,
            MessageContent::ActionRejected {
                command: "rm x".into(),
                reason: RejectionReason::User,
            },
        ),
        msg(
            Role::ActionResult,
            MessageContent::WebActivity(WebActivity {
                kind: WebActivityKind::Search,
                input: "q".into(),
                results: vec![],
                cited: vec![],
                content: None,
                content_truncated: false,
                error_code: None,
            }),
        ),
        msg(Role::ActionResult, MessageContent::Extension(part)),
        msg(Role::ActionResult, MessageContent::Sealed(sealed)),
        msg(
            Role::Assistant,
            MessageContent::Question {
                question_id: uuid::Uuid::nil(),
                question: "Which?".into(),
                options: vec![
                    AskUserOption {
                        label: "A".into(),
                        description: None,
                    },
                    AskUserOption {
                        label: "B".into(),
                        description: None,
                    },
                ],
                multi_select: false,
            },
        ),
        msg(Role::Assistant, MessageContent::Text("done".into())),
    ]
}

pub fn context() -> SessionContext {
    SessionContext {
        system_context: "System.".to_string(),
        history: every_variant(),
        available_actions: default_action_schemas(),
        max_tokens_hint: None,
    }
}
