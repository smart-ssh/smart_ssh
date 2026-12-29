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
    // A final `*` deliberately covers option arguments as well.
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
}

/// globset reads a backslash as an escape except on Windows; the narrowed
/// form follows the same default.
#[test]
fn allow_glob_escaped_star_is_a_literal_where_globset_escapes() {
    if cfg!(windows) {
        return;
    }
    assert!(allow(&glob(r"echo \* x"), "echo * x"));
    assert!(!allow(&glob(r"echo \* x"), "echo y x"));
}

#[test]
fn allow_glob_wildcard_never_covers_expansion_syntax() {
    let p = glob("systemctl * nginx");
    for cmd in [
        "systemctl {restart,stop} nginx",
        "systemctl $ACTION nginx",
        "systemctl $(id) nginx",
        "systemctl `id` nginx",
        "systemctl re* nginx",
        "systemctl rest?rt nginx",
        "systemctl [r]estart nginx",
        "systemctl ~root nginx",
        "systemctl 're start' nginx",
        "systemctl \"re start\" nginx",
        "systemctl re\\ start nginx",
        "systemctl a;b nginx",
        "systemctl a|b nginx",
        "systemctl a&b nginx",
        "systemctl a>b nginx",
        "systemctl (a) nginx",
    ] {
        assert!(!allow(&p, cmd), "{cmd}");
    }
    assert!(allow(&p, "systemctl restart nginx"));
    assert!(allow(&p, "systemctl --now=x-y_z.1 nginx"));
    // `?` and a negated class are narrowed the same way.
    assert!(!allow(&glob("echo a?b"), "echo a$b"));
    assert!(!allow(&glob("echo [!x]b"), "echo $b"));
    assert!(!allow(&glob("echo [!x]b"), "echo  b"));
    assert!(allow(&glob("echo [!x]b"), "echo ab"));
}

/// Finality comes from the glob as written, not from its normalised form.
#[test]
fn allow_glob_finality_is_decided_on_the_pattern_as_written() {
    // Normalisation turns `/a/*/..` into `/a`, `/a/*/x/..` into `/a/*`.
    let p = glob("cat /a/*/x/..");
    assert!(!allow(&p, "cat /a/b c"));
    assert!(!allow(&p, "cat /a/b --to-command=sh"));
    let p = glob(r"echo a\*");
    if !cfg!(windows) {
        assert!(!allow(&p, "echo a* b"));
    }
}

/// Globs that globset accepts (leading dash and `]` in a class, a backslash
/// in a class, multi-byte characters) keep working as allow rules.
#[test]
fn allow_glob_translation_follows_globset() {
    assert!(allow(&glob("ls [!-a]x"), "ls bx"));
    assert!(!allow(&glob("ls [!-a]x"), "ls -x"));
    assert!(allow(&glob("ls []a]x"), "ls ax"));
    assert!(allow(&glob("ls [a-]x"), "ls -x"));
    assert!(allow(&glob("echo é?"), "echo éx"));
}

#[test]
fn allow_regex_extended_mode_with_trailing_comment_still_works() {
    let p = regex("(?x) ls # all");
    assert_eq!(p.validate(), Ok(()));
    assert!(allow(&p, "ls"));
    assert!(!allow(&p, "ls -la"));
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
        glob("rm /data/*"),
        glob("cat a/b/*"),
        regex("rm"),
        regex("x$"),
        regex("^ls"),
        regex("-rf (x|/data)"),
    ];
    for p in &patterns {
        for c in &commands {
            for action in [RuleAction::Deny, RuleAction::Confirm] {
                if p.matches(c) {
                    assert!(p.matches_for_user_rule(c, &action), "{p:?} on {c:?}");
                }
            }
        }
    }
}

/// The narrowed forms add no compile path of their own: everything that is
/// valid as a deny/confirm pattern stays valid, and its allow form compiles
/// (so an allow rule is never silently dead).
#[test]
fn every_valid_pattern_stays_valid_and_has_an_allow_form() {
    let globs = [
        "a * b",
        "a [!x]* {b,c}? *",
        "/a/**/b *",
        "ls [!-a]x",
        "ls []a]x",
        "ls [a-]x",
        "ls [^a]",
        "ls [a\\]b]",
        "ls [[:alpha:]]*",
        "x{a,{b,c}*}y",
        "é?*",
        "**",
        "*",
        "?",
        "cat /a/*/..",
        "cat /var/log/*",
        "a/**",
        "[a-c]*[!a-c]",
    ];
    for g in globs {
        let p = glob(g);
        let valid = p.validate().is_ok();
        assert_eq!(
            valid,
            ::globset::Glob::new(g).is_ok() && p.compile_failure_reason().is_none()
        );
        if valid {
            assert!(super::pattern::allow_glob_regex(g).is_some(), "{g}");
        }
    }
    for r in [
        "ls",
        "a|b",
        "(?x) a # c",
        "(?i)ls",
        "(?m)^a$",
        "a#b",
        "(?x)a\\ #",
        "(?s).*",
    ] {
        let p = regex(r);
        assert_eq!(p.validate().is_ok(), ::regex::Regex::new(r).is_ok());
        if p.validate().is_ok() {
            assert!(super::pattern::anchored_allow_regex(r).is_some(), "{r}");
        }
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

/// A segment that `..` removes is never seen by the narrowed regex, so the
/// raw segments are checked on their own.
#[test]
fn allow_glob_path_never_hides_expansion_in_a_removed_segment() {
    let p = glob("cat /var/log/*/x");
    assert!(allow(&p, "cat /var/log/a/x"));
    for cmd in [
        "cat /var/log/a/*/../x",
        "cat /var/log/a/;id/../x",
        "cat /var/log/a/a?b/../x",
        "cat /var/log/a/~/../x",
        "cat /var/log/a/!/../x",
        "cat /var/log/a/(x)/../x",
        "cat /var/log/a/^/../x",
    ] {
        assert!(!allow(&p, cmd), "{cmd}");
    }
    // Also for a glob that ends in `*`: the removed segment is still checked.
    let tail = glob("cat /var/log/a/*");
    assert!(allow(&tail, "cat /var/log/a/b/../x"));
    assert!(!allow(&tail, "cat /var/log/a/*/../x"));
    assert!(!allow(&tail, "cat /var/log/a/;id/../x"));
    // Plain removed segments and `.` stay fine.
    assert!(allow(&p, "cat /var/log/a/b/../x"));
    assert!(allow(&p, "cat /var/log/./a/x"));
    // Deny keeps the permissive matching.
    assert!(p.matches_for_user_rule("cat /var/log/a/*/../x", &RuleAction::Deny));
}

/// `..` must not eat the option prefix that is the first part of a relative
/// token: `--file=/../ok/f` is one word for the shell, not a path below `.`.
#[test]
fn allow_glob_path_never_lets_dotdot_remove_an_option_prefix() {
    let p = glob("cat ok/*");
    assert!(allow(&p, "cat ok/f"));
    for cmd in [
        "cat --file=/../ok/f",
        "cat -C/../ok/f",
        "cat --file=/x/../../ok/f",
    ] {
        assert!(!allow(&p, cmd), "{cmd}");
    }
    let abs = glob("cat --file=/ok/*");
    assert!(allow(&abs, "cat --file=/ok/f"));
    assert!(!allow(&abs, "cat --file=/../ok/f"));
    // Deny keeps the permissive matching.
    assert!(p.matches_for_user_rule("cat --file=/../ok/f", &RuleAction::Deny));
}

#[test]
fn allow_glob_wildcard_excludes_caret_and_word_initial_equals_and_percent() {
    let p = glob("cmd * x");
    assert!(!allow(&p, "cmd ^a x"));
    assert!(!allow(&p, "cmd =ls x"));
    assert!(!allow(&p, "cmd %1 x"));
    assert!(allow(&p, "cmd a=b x"));
    assert!(allow(&p, "cmd 50% x"));
    assert!(allow(&p, "cmd --opt=v x"));
    assert!(!allow(&glob("cmd ? x"), "cmd = x"));
    assert!(allow(&glob("cmd ?= x"), "cmd a= x"));
    assert!(!allow(&glob("cmd [a-z=]b x"), "cmd =b x"));
    assert!(!allow(&glob("cmd * x"), "cmd a^b x"));
    assert!(!allow(&glob("{*,b} x"), "=ls x"));
    // A literal in the pattern is the rule author's own words.
    assert!(allow(&glob("cmd =ls x"), "cmd =ls x"));
}

/// Generated: whatever `validate()` accepts also has an allow form that
/// compiles, for every short glob and regex over a metacharacter alphabet.
#[test]
fn validate_ok_implies_allow_form_compiles_generated() {
    fn strings(alphabet: &[&str], max: usize) -> Vec<String> {
        let mut all = vec![String::new()];
        let mut layer = vec![String::new()];
        for _ in 0..max {
            layer = layer
                .iter()
                .flat_map(|s| alphabet.iter().map(move |a| format!("{s}{a}")))
                .collect();
            all.extend(layer.iter().cloned());
        }
        all
    }
    let glob_alphabet = [
        "a", " ", "*", "?", "[", "]", "!", "{", "}", ",", "\\", "/", ".", "^", "-",
    ];
    for g in strings(&glob_alphabet, 4) {
        if glob(&g).validate().is_ok() {
            assert!(super::pattern::allow_glob_regex(&g).is_some(), "{g:?}");
        }
    }
    let regex_alphabet = [
        "a", "(", ")", "|", "*", "+", "?", "[", "]", "^", "$", "\\", ".", "#", " ", "{", "}",
    ];
    for r in strings(&regex_alphabet, 4) {
        if regex(&r).validate().is_ok() {
            assert!(super::pattern::anchored_allow_regex(&r).is_some(), "{r:?}");
        }
    }
}
