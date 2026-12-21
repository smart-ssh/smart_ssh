//! Issue #1726: allow rules match more precisely (anchored allow regex, a
//! `*` inside an allow glob covers one argument). Deny and confirm rules,
//! `Pattern::matches`, the hard blacklist and the risk classifier keep
//! their permissive matching.

use async_trait::async_trait;

use super::*;

fn allow(pattern: &Pattern, cmd: &str) -> bool {
    pattern.matches_for_user_rule(cmd, &RuleAction::Allow)
}

fn glob(p: &str) -> Pattern {
    Pattern::Glob(p.to_string())
}

fn regex(p: &str) -> Pattern {
    Pattern::Regex(p.to_string())
}

#[test]
fn allow_glob_final_star_covers_all_remaining_arguments() {
    let p = glob("git log *");
    assert!(allow(&p, "git log --oneline -5"));
    // Counter-probe: the permissive matching alone accepts the option that
    // writes a file, a final `*` is meant to cover it by design.
    assert!(allow(&p, "git log --output=/root/x"));
}

#[test]
fn allow_glob_middle_star_is_one_argument() {
    let p = glob("systemctl * nginx");
    assert!(allow(&p, "systemctl restart nginx"));
    assert!(!allow(&p, "systemctl restart foo nginx"));
    // Counter-probe: the old matching let `*` cross the space.
    assert!(p.matches("systemctl restart foo nginx"));
}

#[test]
fn allow_glob_find_name_star_does_not_cover_extra_arguments() {
    let p = glob("find . -name * -print");
    assert!(allow(&p, "find . -name x -print"));
    assert!(!allow(&p, "find . -name x -delete -print"));
    assert!(p.matches("find . -name x -delete -print"));
}

#[test]
fn allow_glob_question_mark_never_matches_whitespace() {
    let p = glob("echo a?b");
    assert!(allow(&p, "echo axb"));
    assert!(!allow(&p, "echo a b"));
    assert!(p.matches("echo a b"));
}

#[test]
fn allow_glob_classes_and_alternatives() {
    assert!(allow(&glob("ls [abc]* x"), "ls bar x"));
    assert!(!allow(&glob("ls [!a]* x"), "ls b y x"));
    assert!(allow(&glob("cat {a,b}.log"), "cat b.log"));
    assert!(!allow(&glob("cat {a,b}.log"), "cat c.log"));
    assert!(allow(&glob(r"echo \* x"), "echo * x"));
    assert!(!allow(&glob(r"echo \* x"), "echo y x"));
}

#[test]
fn allow_glob_path_shaped_keeps_spec_0060_and_adds_one_argument() {
    let p = glob("cat /var/log/*");
    assert!(allow(&p, "cat /var/log/syslog"));
    assert!(!allow(&p, "cat /var/log/a/b"));
    assert!(!allow(&p, "cat /var/log/.."));
    let p = glob("cp /a/* /b/*");
    assert!(allow(&p, "cp /a/x /b/y"));
    let p = glob("cp /a/*  /b/y");
    assert!(!allow(&p, "cp /a/x z /b/y"));
    let p = glob("tar -C /srv/* -x -f x.tar");
    assert!(allow(&p, "tar -C /srv/app -x -f x.tar"));
    assert!(!allow(&p, "tar -C /srv/app --to-command=sh -x -f x.tar"));
}

#[test]
fn allow_regex_must_match_the_whole_command_part() {
    let p = regex("ls");
    assert!(allow(&p, "ls"));
    assert!(!allow(&p, "rm -r /srv/tools"));
    assert!(!allow(&p, "ls -la"));
    // Counter-probe: unanchored matching is what it was.
    assert!(p.matches("rm -r /srv/tools"));
    let p = regex("ls( .*)?");
    assert!(allow(&p, "ls -la"));
    assert!(allow(&p, "ls"));
    // Alternation is anchored as a whole.
    let p = regex("ls|cat");
    assert!(allow(&p, "cat"));
    assert!(!allow(&p, "cat x"));
    assert!(!allow(&p, "xls"));
}

#[test]
fn deny_and_confirm_keep_the_permissive_matching() {
    for action in [RuleAction::Deny, RuleAction::Confirm] {
        assert!(regex("rm").matches_for_user_rule("sudo rm -rf /x", &action));
        assert!(glob("rm * /data").matches_for_user_rule("rm -rf x y /data", &action));
        assert!(glob("rm /home/u/*").matches_for_user_rule("rm /home/u/a/b", &action));
    }
}

/// Property: everything the permissive matching accepted is still matched by
/// deny and confirm rules (old match ⇒ new match).
#[test]
fn deny_confirm_never_match_less_than_before() {
    let words = ["rm", "-rf", "x", "/data", "a/b", "ls", "--out=/y", "sudo"];
    let mut commands = vec![String::new()];
    for _ in 0..4 {
        let mut next = Vec::new();
        for c in &commands {
            for w in words {
                next.push(if c.is_empty() {
                    w.to_string()
                } else {
                    format!("{c} {w}")
                });
            }
        }
        commands.extend(next);
        commands.truncate(5000);
    }
    let patterns = [
        glob("rm * /data"),
        glob("rm *"),
        glob("* x *"),
        glob("?m -rf *"),
        glob("rm /data*"),
        glob("sudo * a/b"),
        regex("rm"),
        regex("x$"),
        regex("^ls"),
        regex("-rf (x|/data)"),
    ];
    for p in &patterns {
        for c in &commands {
            for action in [RuleAction::Deny, RuleAction::Confirm] {
                if p.matches(c) && !is_path_shaped(p) {
                    assert!(p.matches_for_user_rule(c, &action), "{p:?} on {c:?}");
                }
            }
        }
    }
}

fn is_path_shaped(p: &Pattern) -> bool {
    matches!(p, Pattern::Glob(g) if super::pattern::is_path_shaped_pattern(g))
}

#[test]
fn validate_and_compile_failure_reason_cover_the_new_compile_paths() {
    // An anchored form that does not compile although the plain regex does:
    // a `#` comment in extended mode swallows the closing `)$`.
    let comment = regex("(?x) ls # all");
    assert!(::regex::Regex::new("(?x) ls # all").is_ok());
    assert!(comment.validate().is_err());
    assert_eq!(
        comment.compile_failure_reason(),
        Some("regex does not compile")
    );
    // Whatever validate() accepts matches without panicking in every path.
    for p in [
        glob("a * b"),
        glob("a [!x]* {b,c}? \\*"),
        glob("/a/**/b *"),
        regex("a|b"),
        Pattern::Exact("x".into()),
    ] {
        assert_eq!(p.validate(), Ok(()), "{p:?}");
        assert_eq!(p.compile_failure_reason(), None);
        let _ = allow(&p, "a x b");
    }
}

struct Rules(Vec<Rule>);

#[async_trait]
impl PolicyStore for Rules {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(self.0.clone())
    }
}

fn user_rule(pattern: Pattern, action: RuleAction) -> Rule {
    Rule {
        id: RuleId("r".to_string()),
        pattern,
        action,
        scope: Scope::Global,
        priority: 0,
        origin: RuleOrigin::User,
    }
}

async fn decide(rules: Vec<Rule>, cmd: &str) -> Decision {
    let ctx = EvalContext {
        server_id: ServerId::new(),
        tags: Vec::new(),
    };
    FilterEngine::new(Rules(rules)).evaluate(cmd, &ctx).await
}

#[tokio::test]
async fn an_allow_rule_that_no_longer_matches_leads_to_confirm() {
    let rules = |p: Pattern| vec![user_rule(p, RuleAction::Allow)];
    assert_eq!(
        decide(rules(glob("systemctl * nginx")), "systemctl restart nginx").await,
        Decision::AutoExec
    );
    for (p, cmd) in [
        (glob("systemctl * nginx"), "systemctl restart foo nginx"),
        (
            glob("find . -name * -print"),
            "find . -name x -delete -print",
        ),
        (regex("ls"), "rm -r /srv/tools"),
        (regex("ls"), "ls -la"),
    ] {
        assert!(
            matches!(
                decide(rules(p.clone()), cmd).await,
                Decision::Confirm { .. }
            ),
            "{p:?} on {cmd:?}"
        );
    }
}

#[tokio::test]
async fn a_deny_regex_still_denies_where_the_allow_form_would_not_match() {
    let rules = vec![user_rule(regex("rm"), RuleAction::Deny)];
    assert!(matches!(
        decide(rules, "echo x && rm -r /srv/tools").await,
        Decision::Deny { .. }
    ));
}
