//! Programs git starts because of an option, a setting or a remote helper:
//! a rule that names only git does not cover them, each needs a rule of its
//! own (Spec 0002, Abschnitt 4.6).

use super::*;

fn git_rules(inner: Option<&str>) -> FilterEngine<StaticPolicyStore> {
    let mut rules: Vec<Rule> = ["git *", "ssh host *", "find *"]
        .iter()
        .map(|pattern| rule(pattern, pattern, RuleAction::Allow, 0))
        .collect();
    rules.extend(inner.map(|pattern| rule("inner", pattern, RuleAction::Allow, 0)));
    engine(rules)
}

const STARTS_PROG: &[&str] = &[
    "git pull --upload-pack=prog origin",
    "git pull --upload-pack prog origin",
    "git fetch --upl=prog",
    "git push --receive-pack=prog origin",
    "git push --exec prog origin",
    "git clone -u prog url dir",
    "git clone -qu prog url dir",
    "git clone -c core.sshCommand=prog url",
    "git clone --config core.sshCommand=prog url",
    "git clone --conf=core.sshCommand=prog url",
    "git ls-remote --exec=prog url",
    "git archive --remote=r --exec=prog HEAD",
    "git grep -Oprog x",
    "git grep -nOprog x",
    "git grep --open-files-in-pager=prog x",
    "git rebase -x prog main",
    "git difftool -yx prog",
    "git send-email --to=a@b --sendmail-cmd=prog x",
    "git filter-branch --tree-filter prog HEAD",
    "git -c core.pager=prog log",
    "git -ccore.sshCommand=prog pull",
    "git -c CORE.SSHCOMMAND=prog pull",
    "git -c alias.x='!prog' x",
    "git -c alias.x='-c core.fsmonitor=prog status' x",
    "git -c difftool.meld.path=prog difftool -t meld",
    "git -c interactive.diffFilter=prog add -p",
    "git -c submodule.a.update='!prog' submodule update",
    "git config --global core.sshCommand prog",
    "git config alias.x '!prog'",
    "git -C /srv -c credential.helper='!prog' pull",
    "git pull ext::prog",
    "git push --repo=ext::prog",
    "git submodule foreach prog",
    "git bisect run prog",
    "sudo git pull '--upload-pack=prog'",
    "timeout 5 git pull --upload-pack=\"prog\"",
    "env GIT_SSH_COMMAND=prog git pull",
    "git status && git pull --upload-pack=prog",
    // Behind another program whose rule covers its own command.
    "ssh host git pull --upload-pack=prog",
    "find . -execdir git pull --upload-pack=prog \\;",
];

#[tokio::test]
async fn test_adv_program_started_by_git_needs_its_own_rule() {
    let without = git_rules(None);
    let with = git_rules(Some("prog"));
    for cmd in STARTS_PROG {
        let decision = without.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
        // `env …` is not covered by a git rule at all.
        if !cmd.starts_with("env ") && !cmd.starts_with("timeout ") {
            let decision = with.evaluate(cmd, &ctx()).await;
            assert_eq!(decision, Decision::AutoExec, "{cmd:?}");
        }
    }
}

/// The narrow rules the app suggests (`git pull *`) behave the same.
#[tokio::test]
async fn test_adv_subcommand_rule_does_not_cover_a_program_started_by_git() {
    let eng = engine(vec![
        rule("a", "git pull", RuleAction::Allow, 0),
        rule("b", "git pull *", RuleAction::Allow, 0),
        deny_rm(),
    ]);
    for cmd in ["git pull", "git pull --rebase origin main"] {
        assert_eq!(eng.evaluate(cmd, &ctx()).await, Decision::AutoExec, "{cmd}");
    }
    let decision = eng.evaluate("git pull --upload-pack=prog", &ctx()).await;
    assert!(matches!(decision, Decision::Confirm { .. }), "{decision:?}");
    let decision = eng.evaluate("git pull --upload-pack='rm x'", &ctx()).await;
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
}

/// Where the shell can still change an option name or a setting, or git
/// takes its programs from elsewhere, the call needs a confirmation.
#[tokio::test]
async fn test_adv_git_options_the_shell_may_change_never_autoexec() {
    let eng = engine(vec![rule("all", "*", RuleAction::Allow, 0)]);
    for cmd in [
        "git pull --up{load-pack=prog,}",
        "git pull {--upload-pack=prog,origin}",
        "git pull --upload-p$X=prog",
        "git pull $X--upload-pack=prog",
        "git pull \"$X\"--upload-pack=prog",
        "git -c core.ssh$X=prog pull",
        "git -\"$X\" core.pager=prog log",
        "git --exec-path=/srv/x pull",
        "git --config-env=core.sshCommand=X pull",
        "git -c remote.o.url=ext::prog pull",
        "git -c url.ext::prog.insteadOf=x pull",
        "git p{ull,} --upload-pack=prog",
    ] {
        let decision = eng.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(&decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// Ordinary calls that start no program stay covered by the git rule.
#[tokio::test]
async fn test_adv_ordinary_git_calls_stay_autoexec_under_a_git_rule() {
    let eng = git_rules(None);
    for cmd in [
        "git -C /srv/app pull --ff-only",
        "git fetch --all --prune",
        "git fetch origin \"$BRANCH\"",
        "git push --force-with-lease=$REF origin main",
        "git add *.txt",
        "git add *-test.txt",
        "git show HEAD@{1}",
        "git grep -n foo",
        "git grep -O foo",
        "git clone --depth 1 https://example.org/x.git",
        "git clone -b main https://example.org/x.git",
        "git --exec-path",
        "git -c user.name=x commit -m 'a --exec b'",
        "git submodule update --init --recursive",
        "git bisect good",
        "git config --get core.editor",
        "git config --global user.name core.editor",
        "git -c alias.co=checkout co main",
        "git send-email --to=a@b --cc c@d x",
        "git rebase -i main",
        "git log --format='%h {%s}' -- a-b",
    ] {
        assert_eq!(eng.evaluate(cmd, &ctx()).await, Decision::AutoExec, "{cmd}");
    }
}

/// An assignment for git in the arguments of another program: the command
/// line of that program is still checked as a whole.
#[tokio::test]
async fn test_adv_assignment_for_git_behind_another_program_hides_nothing() {
    for cmd in [
        "ssh host GIT_SSH=ls git pull \\; rm -rf /srv",
        "watch GIT_PAGER=ls git log \\; rm -rf /srv",
        "ssh host GIT_SSH='rm -rf /srv' git pull",
    ] {
        assert_denied_by_rm_rule(cmd).await;
    }
    let eng = engine(vec![rule("w", "watch *", RuleAction::Allow, 0)]);
    for cmd in ["watch git status", "watch -n 5 git -C /srv log"] {
        assert_eq!(eng.evaluate(cmd, &ctx()).await, Decision::AutoExec, "{cmd}");
    }
}
