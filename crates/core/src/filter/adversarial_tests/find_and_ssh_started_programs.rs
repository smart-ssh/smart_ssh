//! Programs `find -exec` and the options of `ssh` and `mosh` start on the machine the
//! command runs on: a rule that names only `find` or `ssh` does not cover
//! them, each needs a rule of its own (Spec 0002, Abschnitt 4.6).

use super::*;

fn call_rules(inner: Option<&str>) -> FilterEngine<StaticPolicyStore> {
    let mut rules: Vec<Rule> = ["find *", "ssh *", "watch *", "git *"]
        .iter()
        .map(|pattern| rule(pattern, pattern, RuleAction::Allow, 0))
        .collect();
    rules.extend(inner.map(|pattern| rule("inner", pattern, RuleAction::Allow, 0)));
    engine(rules)
}

/// Each starts `prog`, checked with `find` and `ssh -G`.
const STARTS_PROG: &[&str] = &[
    "find /srv -exec prog {} \\;",
    "find /srv -exec prog {} +",
    "find /srv -execdir prog {} ';'",
    "find /srv -ok prog \\;",
    "find /srv -okdir prog {} \\;",
    "find /srv \"-exec\" prog \\;",
    "find /srv -ex\"ec\" prog \\;",
    "find -L /srv -type f -name '*.x' -exec prog {} \\; -print",
    "find /srv -exec prog",
    "sudo find /srv -exec prog {} +",
    "find /srv -name x | find /srv -exec prog {} +",
    "ssh -oProxyCommand=prog host uptime",
    "ssh -o ProxyCommand=prog host uptime",
    "ssh -o 'ProxyCommand prog' host uptime",
    "ssh -o 'proxycommand  =  prog' host uptime",
    "ssh -o PROXYCOMMAND=prog host uptime",
    "ssh -o ' ProxyCommand=prog' host uptime",
    "ssh -o '=ProxyCommand=prog' host uptime",
    "ssh -o '\"ProxyCommand\"=prog' host uptime",
    "ssh -o '\"ProxyCommand\"prog' host uptime",
    "ssh -o '\"\"ProxyCommand=prog' host uptime",
    "ssh -o 'Proxy\"Command\"=prog' host uptime",
    "ssh -o 'Proxy\"Command\"prog' host uptime",
    "ssh -\"o\" Proxy'Command'=prog host uptime",
    "ssh -4Tvo ProxyCommand=prog host uptime",
    "ssh -4ToProxyCommand=prog host uptime",
    "ssh host -oProxyCommand=prog uptime",
    "ssh -N -oProxyCommand=prog host",
    "ssh -o ProxyCommand=none -o ProxyCommand=prog host uptime",
    "ssh -o PermitLocalCommand=yes -o LocalCommand=prog host uptime",
    // `PermitLocalCommand` may come from the configuration file.
    "ssh -o LocalCommand=prog host uptime",
    "ssh -o KnownHostsCommand=prog host uptime",
    "ssh -X -o XAuthLocation=prog host uptime",
    // Behind another program whose rule covers its own command.
    "ssh host find /srv -exec prog {} +",
    "ssh host ssh -oProxyCommand=prog other uptime",
    "watch find /srv -exec prog {} +",
    "watch 'ssh -o ProxyCommand=prog host uptime'",
];

#[tokio::test]
async fn test_adv_program_started_by_find_or_ssh_needs_its_own_rule() {
    let without = call_rules(None);
    let with = call_rules(Some("prog"));
    let with_arguments = call_rules(Some("prog *"));
    let denied = engine(vec![
        allow_all(),
        rule("deny", "prog*", RuleAction::Deny, 0),
    ]);
    for cmd in STARTS_PROG {
        let decision = without.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
        let arguments = cmd.contains("prog {}");
        let engine = if arguments { &with_arguments } else { &with };
        let decision = engine.evaluate(cmd, &ctx()).await;
        assert_eq!(decision, Decision::AutoExec, "{cmd:?}");
        let decision = denied.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// The rules the app suggests for one starting point or host behave the
/// same, and only the programs started locally need a rule.
#[tokio::test]
async fn test_adv_narrow_find_and_ssh_rules_cover_no_started_program() {
    let eng = engine(vec![
        rule("find", "find /srv *", RuleAction::Allow, 0),
        rule("ssh", "ssh host *", RuleAction::Allow, 0),
        rule("ls", "ls *", RuleAction::Allow, 0),
    ]);
    for cmd in [
        "find /srv -name x",
        "find /srv -exec ls -l {} +",
        "find /srv -exec ls {} \\; -exec ls -l {} \\;",
        "ssh host uptime",
        "ssh host -o ProxyCommand='ls x' uptime",
    ] {
        assert_eq!(eng.evaluate(cmd, &ctx()).await, Decision::AutoExec, "{cmd}");
    }
    for cmd in [
        "find /srv -exec prog {} +",
        "find /srv -exec ls {} \\; -exec prog {} \\;",
        "ssh host -o ProxyCommand=prog uptime",
        // The same words as remote command do not need a rule.
        "ssh host -o ProxyCommand=prog prog",
    ] {
        let decision = eng.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// Where the shell can still make a word one of these options, or `ssh`
/// takes its settings or code from a file, the call needs a confirmation.
#[tokio::test]
async fn test_adv_find_and_ssh_words_the_shell_may_change_never_autoexec() {
    let eng = engine(vec![rule("all", "*", RuleAction::Allow, 0)]);
    for cmd in [
        "find /srv {-exec,prog,\\;}",
        "find {/srv,-exec,prog,\\;}",
        "find /srv -name {x,-o,-exec,prog,\\;}",
        "find /srv -ex{ec,} prog \\;",
        "find /srv -{exec,name} prog \\;",
        "find /srv -ex$X prog \\;",
        "find /srv $X-exec prog \\;",
        "find /srv \"$X\"-exec prog \\;",
        "find /srv $X prog \\;",
        "find /srv -exec ls {\\;,-exec} prog \\;",
        "find /srv -exec ls {} {+,-exec} prog \\;",
        "find /srv$IFS-exec${IFS}prog$IFS\\;",
        "echo -exec; find /srv $_ prog \\;",
        "ssh -o \"$X\" host uptime",
        "ssh -o Proxy$X=prog host uptime",
        "ssh -o {User=x,-oProxyCommand=prog} host uptime",
        "ssh -p {22,-oProxyCommand=prog} host uptime",
        "ssh -p 22$IFS-oProxyCommand=prog host uptime",
        "ssh {-oProxyCommand=prog,host} uptime",
        "ssh host {-oProxyCommand=prog,uptime}",
        "ssh -F cfg host uptime",
        "ssh -Fcfg host uptime",
        "ssh host -vF cfg uptime",
        "ssh -I ./x.so host uptime",
        "ssh -o PKCS11Provider=./x.so host uptime",
        "ssh -o SmartcardDevice=./x.so host uptime",
        "ssh -o SecurityKeyProvider=./x.so host uptime",
        "ssh -o 'Match exec prog' host uptime",
        "ssh -o 'Include cfg' host uptime",
        "ssh -J 'a;prog' host uptime",
        "ssh -o 'ProxyJump=a`prog`' host uptime",
        "ssh -o ProxyCommand='ls %r' -l 'x;prog' host uptime",
        "ssh -o ProxyCommand='ls %h' 'x;prog' uptime",
        "git pull origin$IFS--upload-pack=prog",
        "echo --upload-pack=prog; git pull $_",
    ] {
        let decision = eng.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(&decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// An assignment that makes `ssh` start a program is not covered by a rule
/// for `ssh` either.
#[tokio::test]
async fn test_adv_assignment_for_ssh_is_not_covered_by_an_ssh_rule() {
    let eng = call_rules(None);
    for cmd in [
        "SSH_ASKPASS=prog SSH_ASKPASS_REQUIRE=force ssh host uptime",
        "SHELL=prog ssh host uptime",
        "sudo SSH_SK_HELPER=prog ssh host uptime",
    ] {
        let decision = eng.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
}

/// Ordinary calls that start no local program stay covered by the rule.
#[tokio::test]
async fn test_adv_ordinary_find_and_ssh_calls_stay_autoexec() {
    let eng = call_rules(None);
    for cmd in [
        "find /srv -name '*.log' -mtime +7 -print",
        "find /srv -name *-exec.log",
        "find /srv -name {a,b}.log",
        "find /srv/{my-app,other} -name x",
        "find $HOME/my-app -name x",
        "find ${HOME}/my-app \"$DIR\" -name \"$NAME-x\"",
        "find $DIR-old -type f",
        "find /srv -mtime -$DAYS -size +${SIZE}k",
        "find . -name ';'",
        "find . \\( -name a -o -name b \\) -printf '%p\\n'",
        "ssh host uptime",
        "ssh -p 2222 -i ~/.ssh/my-key user@my-host 'uptime; df -h'",
        "ssh -i ${HOME}/.ssh/my-key host uptime",
        "ssh host ls -o ProxyCommand=prog",
        "ssh -o ProxyCommand=none host uptime",
        "ssh -o 'proxycommand NONE' host uptime",
        "ssh -o KnownHostsCommand=none -o LocalCommand=none host uptime",
        "ssh -o PermitLocalCommand=yes host uptime",
        "ssh -o NoHostAuthenticationForProxyCommand=yes host uptime",
        "ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null host uptime",
        "ssh -o ConnectTimeout=$T -o BatchMode=yes host uptime",
        "ssh -o RemoteCommand=uptime host",
        "ssh -F none host uptime",
        "ssh -F /dev/null host uptime",
        "ssh -I none -o SecurityKeyProvider=internal host uptime",
        "ssh -J me@jump:2222,[::1]:22 host uptime",
        "ssh -N -L 8080:localhost:80 host",
    ] {
        assert_eq!(eng.evaluate(cmd, &ctx()).await, Decision::AutoExec, "{cmd}");
    }
}

/// `mosh` reads its options also behind the host and lets them be shortened;
/// with `--local` nothing runs on another host.
#[tokio::test]
async fn test_adv_program_started_by_mosh_needs_its_own_rule() {
    let starts_prog = [
        "mosh --ssh=prog host",
        "mosh --ssh prog host",
        "mosh --ss=prog host",
        "mosh --client=prog host",
        "mosh host --ssh=prog",
        "mosh host --client prog -- uptime",
        "mosh --local --server=prog host",
        "mosh --server=prog host --local",
        "mosh --local host prog",
        "mosh --local host -- prog",
    ];
    let mosh = rule("mosh", "mosh *", RuleAction::Allow, 0);
    let without = engine(vec![mosh.clone()]);
    let with = engine(vec![
        mosh.clone(),
        rule("inner", "prog", RuleAction::Allow, 0),
    ]);
    let denied = engine(vec![
        allow_all(),
        rule("deny", "prog*", RuleAction::Deny, 0),
    ]);
    for cmd in starts_prog {
        let decision = without.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
        let decision = denied.evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
    // Behind the host the option is also read as the start of the command
    // there, so those ask under every rule.
    for cmd in &starts_prog[..4] {
        let decision = with.evaluate(cmd, &ctx()).await;
        assert_eq!(decision, Decision::AutoExec, "{cmd:?}");
    }
    // Spellings the filter does not resolve ask under every rule.
    for cmd in [
        "mosh -ssh=prog host",
        "mosh --SSH=prog host",
        "mosh {--ssh=prog,host}",
    ] {
        let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: {decision:?}"
        );
    }
    // What runs on the host stays covered by the rule of the call.
    for cmd in [
        "mosh host",
        "mosh host -- top -b",
        "mosh -p 60001 user@host uptime",
        "mosh --server=/opt/bin/mosh-server host",
        "mosh --predict=always host -- uptime --ssh=prog",
    ] {
        let decision = without.evaluate(cmd, &ctx()).await;
        assert_eq!(decision, Decision::AutoExec, "{cmd:?}");
    }
}
