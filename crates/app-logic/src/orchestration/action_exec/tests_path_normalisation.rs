//! Issue #840: filter and SFTP execution see the same normalised path.

use async_trait::async_trait;
use ssh_manager_core::ai::AiEvent;
use ssh_manager_core::filter::{
    Decision, EffectiveScope, EvaluationTrace, FilterEngine, PolicyRules, PolicyStore, Rule,
    RuleAction,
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
    let code = payload["decision"][name]["code"]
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
        let (decision, code) = file_action_decision(write("out/notes.txt"), rule).await;
        assert_eq!(decision, "Confirm", "write under {rule:?}");
        assert_eq!(code, "FILTER_FILE_PATH_REQUIRES_CONFIRM", "{rule:?}");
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
        "/etc/app\u{1b}.conf",
        "/etc/app\u{7f}.conf",
    ] {
        let (decision, _) = file_action_decision(read(path), "sftp-read /etc/**").await;
        assert_eq!(decision, "Confirm", "read {path:?}");
    }
}

/// Issue #2330: a path with a NUL character is refused, for read and write,
/// under an allow-all rule.
#[tokio::test]
async fn test_nul_path_file_action_is_refused() {
    for action in [read("/etc/app\u{0}.conf"), write("/etc/app\u{0}.conf")] {
        let (decision, code) = file_action_decision(action, "**").await;
        assert_eq!(
            (decision.as_str(), code.as_str()),
            ("Deny", "FILTER_FILE_PATH_NUL")
        );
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

/// Policy store with an allow-all rule plus the given rules.
struct AllowAllAnd(Vec<(String, RuleAction)>);
#[async_trait]
impl PolicyStore for AllowAllAnd {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        let allow_all = ("**".to_string(), RuleAction::Allow);
        PolicyRules::complete(
            std::iter::once(&allow_all)
                .chain(&self.0)
                .map(|(pattern, action)| Rule {
                    id: ssh_manager_core::filter::RuleId(pattern.clone()),
                    pattern: ssh_manager_core::filter::Pattern::Glob(pattern.clone()),
                    action: action.clone(),
                    scope: ssh_manager_core::filter::Scope::Global,
                    priority: 0,
                    origin: ssh_manager_core::filter::RuleOrigin::User,
                })
                .collect(),
        )
    }
}

/// The trace of one file action under an allow-all rule and `rule`.
async fn trace_with_rule(action: &AiAction, rule: &str, kind: RuleAction) -> EvaluationTrace {
    let mut session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowAllAnd(vec![(
        rule.to_string(),
        kind,
    )]))));
    evaluate_action(&session, action, &InMemoryProfileStore::default())
        .await
        .0
}

/// Issue #2330: a path with inner spaces is matched as one path, so a deny
/// rule for a folder refuses what is inside it and nothing outside.
#[tokio::test]
async fn test_deny_rule_matches_path_with_inner_space_as_one_string() {
    for (folder, inside, outside) in [
        (
            "/srv/secret",
            "/srv/secret/my notes.txt",
            "/srv/app/my notes.txt",
        ),
        ("/srv/my secret", "/srv/my secret/key", "/srv/my public/key"),
        ("/srv/my  secret", "/srv/my  secret/key", "/srv/other/key"),
    ] {
        for (verb, action) in [
            ("sftp-read", read as fn(&str) -> AiAction),
            ("sftp-write", write),
        ] {
            let rule = format!("{verb} {folder}/**");
            let trace = trace_with_rule(&action(inside), &rule, RuleAction::Deny).await;
            assert!(
                matches!(trace.decision, Decision::Deny { .. }),
                "{verb} {inside:?}: {:?}",
                trace.decision
            );
            let trace = trace_with_rule(&action(outside), &rule, RuleAction::Deny).await;
            assert!(
                !matches!(trace.decision, Decision::Deny { .. }),
                "{verb} {outside:?}: {:?}",
                trace.decision
            );
        }
    }
}

/// Issue #2330: a deny rule refuses also where the word view of the filter
/// splits or rewrites the path, and the trace names that rule.
#[tokio::test]
async fn test_deny_rule_refuses_paths_the_word_view_splits() {
    for (pattern, path) in [
        ("/srv/a;b/**", "/srv/a;b/key"),
        ("/srv/a&b/**", "/srv/a&b/key"),
        ("/srv/a|b/**", "/srv/a|b/key"),
        ("/srv/a && b/**", "/srv/a && b/key"),
        ("/srv/app/*.pem", "/srv/app/a;b.pem"),
        ("/srv/app/*.pem", "/srv/app/a|b.pem"),
        ("/srv/a\tb/**", "/srv/a\tb/key"),
        ("/srv/a\nb/**", "/srv/a\nb/key"),
        ("/srv/a\u{a0}\u{a0}b/**", "/srv/a\u{a0}\u{a0}b/key"),
    ] {
        for (verb, action) in [
            ("sftp-read", read as fn(&str) -> AiAction),
            ("sftp-write", write),
        ] {
            let rule = format!("{verb} {pattern}");
            let trace = trace_with_rule(&action(path), &rule, RuleAction::Deny).await;
            assert!(
                matches!(trace.decision, Decision::Deny { .. }),
                "{rule:?} {path:?}: {:?}",
                trace.decision
            );
            assert_eq!(
                trace.matched_rule.map(|id| id.0),
                Some(rule),
                "{verb} {path:?}"
            );
        }
    }
}

/// Issue #2330: a confirm rule matched against the unsplit path is what the
/// card names.
#[tokio::test]
async fn test_confirm_rule_matches_split_path_as_one_string() {
    let rule = "sftp-read /srv/app/*.pem";
    let trace = trace_with_rule(&read("/srv/app/a;b.pem"), rule, RuleAction::Confirm).await;
    assert!(
        matches!(&trace.decision, Decision::Confirm { code, .. } if code == "FILTER_RULE_CONFIRM"),
        "{:?}",
        trace.decision
    );
    assert_eq!(trace.matched_rule.map(|id| id.0).as_deref(), Some(rule));
}

/// Issue #2330: without an allow rule, a confirm rule on the unsplit path
/// replaces the "no rule matched" verdict.
#[tokio::test]
async fn test_confirm_rule_on_split_path_replaces_no_rule_verdict() {
    struct OnlyConfirm;
    #[async_trait]
    impl PolicyStore for OnlyConfirm {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(vec![Rule {
                id: ssh_manager_core::filter::RuleId("ask".to_string()),
                pattern: ssh_manager_core::filter::Pattern::Glob(
                    "sftp-read /srv/app/*.pem".to_string(),
                ),
                action: RuleAction::Confirm,
                scope: ssh_manager_core::filter::Scope::Global,
                priority: 0,
                origin: ssh_manager_core::filter::RuleOrigin::User,
            }])
        }
    }
    let mut session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(OnlyConfirm)));
    let action = read("/srv/app/a;b.pem");
    let (trace, _, _) = evaluate_action(&session, &action, &InMemoryProfileStore::default()).await;
    assert_eq!(
        trace.decision,
        Decision::Confirm {
            reason: "Regel 'ask' (Confirm)".to_string(),
            code: "FILTER_RULE_CONFIRM".to_string(),
        }
    );
    assert_eq!(trace.matched_rule.map(|id| id.0).as_deref(), Some("ask"));
}
