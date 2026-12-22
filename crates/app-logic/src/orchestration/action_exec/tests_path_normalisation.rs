//! Issue #840: filter and SFTP execution see the same normalised path.

use async_trait::async_trait;
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::{
    Decision, EffectiveScope, FilterEngine, PolicyRules, PolicyStore, Rule,
};
use ssh_manager_core::ssh::mock::MockSftpSession;
use uuid::Uuid;

use crate::events::TestEmitter;
use crate::orchestration::run_chat_turn;

use super::super::test_support::*;
use super::*;

/// Issue #840: the path the filter engine matches and the path handed to
/// SFTP are the same normalised string. An exact allow rule on the normalised
/// path only matches (AutoExec) when the filter saw it, and the SFTP double
/// only records that same path.
#[tokio::test]
async fn test_read_remote_file_filter_and_sftp_see_same_normalised_path() {
    struct AllowExactPath;
    #[async_trait]
    impl PolicyStore for AllowExactPath {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(vec![Rule {
                id: ssh_manager_core::filter::RuleId("allow-exact".to_string()),
                pattern: ssh_manager_core::filter::Pattern::Glob(
                    "sftp-read /etc/nginx/secret.conf".to_string(),
                ),
                action: ssh_manager_core::filter::RuleAction::Allow,
                scope: ssh_manager_core::filter::Scope::Global,
                priority: 0,
                origin: ssh_manager_core::filter::RuleOrigin::User,
            }])
        }
    }

    let mut session = test_session(
        vec![
            AiEvent::ActionProposed(AiAction::ReadRemoteFile {
                path: "/etc/nginx/../nginx//./secret.conf".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default(),
    );
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowExactPath)));
    let mock_sftp = MockSftpSession::new().with_file("/etc/nginx/secret.conf", b"x=1".to_vec());
    session
        .set_sftp_for_tests(Box::new(mock_sftp.clone()))
        .await;

    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    assert!(
        events[0].1["decision"] == "AutoExec",
        "filter must have matched the normalised path: {}",
        events[0].1["decision"]
    );
    assert_eq!(
        mock_sftp.calls(),
        vec![
            "stat /etc/nginx/secret.conf",
            "read_file_capped /etc/nginx/secret.conf"
        ]
    );
}

/// Policy store with one allow rule over the pseudo commands.
struct AllowGlob(&'static str);
#[async_trait]
impl PolicyStore for AllowGlob {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(vec![Rule {
            id: ssh_manager_core::filter::RuleId("allow-glob".to_string()),
            pattern: ssh_manager_core::filter::Pattern::Glob(self.0.to_string()),
            action: ssh_manager_core::filter::RuleAction::Allow,
            scope: ssh_manager_core::filter::Scope::Global,
            priority: 0,
            origin: ssh_manager_core::filter::RuleOrigin::User,
        }])
    }
}

/// Runs one proposed file action under an allow rule and returns the
/// decision name and the reason code of the proposal event.
async fn file_action_decision(action: AiAction, rule: &'static str) -> (String, String) {
    let mut session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowGlob(rule))));
    session
        .set_sftp_for_tests(Box::new(MockSftpSession::new()))
        .await;
    let (decision, payload) = proposed_decision_code(&session, action).await;
    let name = match decision {
        Decision::AutoExec => "AutoExec",
        Decision::Confirm { .. } => "Confirm",
        Decision::Deny { .. } => "Deny",
    };
    let code = payload["decision"]["Confirm"]["code"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    (name.to_string(), code)
}

fn read(path: &str) -> AiAction {
    AiAction::ReadRemoteFile {
        path: path.to_string(),
    }
}

fn write(path: &str) -> AiAction {
    AiAction::WriteRemoteFile {
        path: path.to_string(),
        content: "x".to_string(),
    }
}

/// Issue #2330: a relative path is at least Confirm, under a matching allow
/// rule and under an allow-all rule, for read and write.
#[tokio::test]
async fn test_relative_path_file_action_is_confirm_under_allow_rules() {
    for rule in ["sftp-read **", "sftp-read *", "*", "**"] {
        for path in ["notes.txt", "dir/notes.txt", "../x", "./y"] {
            let (decision, _) = file_action_decision(read(path), rule).await;
            assert_eq!(decision, "Confirm", "read {path:?} under {rule:?}");
        }
    }
    for rule in ["sftp-write **", "*", "**"] {
        let (decision, _) = file_action_decision(write("out/notes.txt"), rule).await;
        assert_eq!(decision, "Confirm", "write under {rule:?}");
    }
}

/// Issue #2330: surrounding whitespace and control characters make a path
/// Confirm even when an allow rule covers what the filter reads.
#[tokio::test]
async fn test_whitespace_and_control_paths_are_confirm_under_allow_rule() {
    for path in [
        " /etc/app.conf",
        "\t/etc/app.conf",
        "/etc/app.conf ",
        "/etc/app.conf\t",
        "/etc/app.conf\n",
        "/etc/app\u{0}.conf",
        "/etc/app\u{1b}.conf",
        "/etc/app\u{7f}.conf",
    ] {
        let (decision, _) = file_action_decision(read(path), "sftp-read /etc/**").await;
        assert_eq!(decision, "Confirm", "read {path:?}");
    }
}

/// Issue #2330: a path the filter would read differently from SFTP (inner
/// whitespace runs, operator characters, quotes, expansions, a `;`-smuggled
/// second path) is Confirm even under an allow-all and a narrow allow rule.
#[tokio::test]
async fn test_divergent_paths_are_confirm_under_allow_rules() {
    for path in [
        "/srv/app/my notes.txt",
        "/srv/app/a  b",
        "/srv/app/a\u{a0}b",
        "/tmp/x /srv/app/y",
        "/srv/app/a;b",
        "/srv/app/a&b",
        "/srv/app/a|b",
        "/srv/app/a>b",
        "/srv/app/$HOME",
        "/srv/app/`x`",
        "/srv/app/'x'",
        "/srv/app/\"x\"",
        "/srv/app/a\\b",
        "/srv/app/*",
        "/srv/app/{a,b}",
        "/srv/app/a\u{200b}b",
        "/srv/ä",
    ] {
        for rule in ["sftp-read /srv/app/**", "*", "**"] {
            let (decision, _) = file_action_decision(read(path), rule).await;
            assert_eq!(decision, "Confirm", "read {path:?} under {rule:?}");
        }
    }
}

/// Issue #2330: the write path applies the same check, with the path reason.
#[tokio::test]
async fn test_divergent_write_paths_are_confirm_with_path_reason() {
    for path in [
        "/srv/app/my notes.txt",
        "/srv/app/a;b",
        "/srv/app/$HOME",
        "/srv/ä",
    ] {
        let (decision, code) = file_action_decision(write(path), "*").await;
        assert_eq!(decision, "Confirm", "write {path:?}");
        assert_eq!(code, "FILTER_FILE_PATH_REQUIRES_CONFIRM", "{path:?}");
    }
}

/// Issue #2330: a Deny rule the filter does see still blocks a plain path
/// under an allow-all rule (the new check never softens a Deny).
#[tokio::test]
async fn test_deny_rule_still_blocks_plain_path_under_allow_all() {
    struct AllowAllDenyEtc;
    #[async_trait]
    impl PolicyStore for AllowAllDenyEtc {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            let rule = |id: &str, pattern: &str, action| Rule {
                id: ssh_manager_core::filter::RuleId(id.to_string()),
                pattern: ssh_manager_core::filter::Pattern::Glob(pattern.to_string()),
                action,
                scope: ssh_manager_core::filter::Scope::Global,
                priority: 0,
                origin: ssh_manager_core::filter::RuleOrigin::User,
            };
            PolicyRules::complete(vec![
                rule(
                    "allow-all",
                    "**",
                    ssh_manager_core::filter::RuleAction::Allow,
                ),
                rule(
                    "deny-etc",
                    "sftp-read /etc/**",
                    ssh_manager_core::filter::RuleAction::Deny,
                ),
            ])
        }
    }
    let mut session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowAllDenyEtc)));
    session
        .set_sftp_for_tests(Box::new(MockSftpSession::new()))
        .await;
    let (decision, _) = proposed_decision_code(&session, read("/etc/shadow")).await;
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
}

/// Issue #2330: plain absolute paths keep their verdicts.
#[tokio::test]
async fn test_plain_absolute_path_keeps_its_verdict() {
    let (read_in, code) =
        file_action_decision(read("/srv/app/a.txt"), "sftp-read /srv/app/**").await;
    assert_eq!((read_in.as_str(), code.as_str()), ("AutoExec", ""));
    let (read_out, _) = file_action_decision(read("/etc/a.txt"), "sftp-read /srv/app/**").await;
    assert_eq!(read_out, "Confirm");
    let (write_in, code) =
        file_action_decision(write("/srv/app/a.txt"), "sftp-write /srv/app/**").await;
    assert_eq!(write_in, "Confirm");
    assert_eq!(code, "FILTER_FILE_WRITE_REQUIRES_CONFIRM");
}

/// Issue #2330: the new reason code names the path, not the write rule.
#[tokio::test]
async fn test_unplain_path_has_its_own_reason_code() {
    let (_, code) = file_action_decision(read("notes.txt"), "*").await;
    assert_eq!(code, "FILTER_FILE_PATH_REQUIRES_CONFIRM");
    let (_, code) = file_action_decision(write(" /etc/x"), "*").await;
    assert_eq!(code, "FILTER_FILE_PATH_REQUIRES_CONFIRM");
}
