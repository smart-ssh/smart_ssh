//! Programs that run another command: `watch`, `su -c`, `systemd-run`,
//! `find -exec`, `ssh host …`, `tmux`, `screen`, `parallel`, `cmd /C`,
//! PowerShell and others. Deny rules, the hard blacklist and the risk rating
//! see the command they run as they see the bare command, and where it
//! cannot be read for sure the call needs at least `Confirm`.

use super::sudo_options::mismatches;
use super::*;
use crate::risk::RuleBasedRiskClassifier;

/// Each wrapped command and the bare command it runs. Decision (under the
/// three policies of the module doc) and risk rating must be the same.
const WRAPPED_AND_BARE: &[(&str, &str)] = &[
    ("watch \"rm -rf /srv\"", "rm -rf /srv"),
    ("watch -n 1 rm -rf /srv", "rm -rf /srv"),
    ("watch -d -n1 'shutdown -h now'", "shutdown -h now"),
    ("su -c 'rm -rf /srv'", "rm -rf /srv"),
    ("su - root -c 'shutdown -h now'", "shutdown -h now"),
    ("su -c'rm -rf /srv'", "rm -rf /srv"),
    ("su --command='cat /etc/shadow'", "cat /etc/shadow"),
    ("runuser -l bob -c 'rm -rf /srv'", "rm -rf /srv"),
    ("systemd-run rm -rf /srv", "rm -rf /srv"),
    ("systemd-run shutdown -h now", "shutdown -h now"),
    (
        "systemd-run -p Nice=5 --unit x -t rm -rf /srv",
        "rm -rf /srv",
    ),
    ("taskset 0x1 rm -rf /srv", "rm -rf /srv"),
    ("taskset -c 0-3 shutdown -h now", "shutdown -h now"),
    ("nsenter -t 1 -m -u rm -rf /srv", "rm -rf /srv"),
    (
        "nsenter --target=1 --mount cat /etc/shadow",
        "cat /etc/shadow",
    ),
    ("chrt -f 10 rm -rf /srv", "rm -rf /srv"),
    ("fakeroot rm -rf /srv", "rm -rf /srv"),
    ("strace -f -o /tmp/t shutdown -h now", "shutdown -h now"),
    ("gosu root cat /etc/shadow", "cat /etc/shadow"),
    ("numactl -N0 rm -rf /srv", "rm -rf /srv"),
    ("bwrap --bind / / rm -rf /srv", "rm -rf /srv"),
    ("sshpass -p x rm -rf /srv", "rm -rf /srv"),
    ("firejail --noprofile shutdown -h now", "shutdown -h now"),
    ("unshare -r -m rm -rf /srv", "rm -rf /srv"),
    (
        "setpriv --reuid 0 --clear-groups rm -rf /srv",
        "rm -rf /srv",
    ),
    ("pkexec --user root rm -rf /srv", "rm -rf /srv"),
    ("run0 -u root shutdown -h now", "shutdown -h now"),
    ("flock /tmp/l -c 'rm -rf /srv'", "rm -rf /srv"),
    ("script -qc 'rm -rf /srv' /dev/null", "rm -rf /srv"),
    ("sg wheel -c 'rm -rf /srv'", "rm -rf /srv"),
    ("find / -exec rm -rf {} +", "rm -rf /srv"),
    ("find /srv -execdir rm -rf {} \\;", "rm -rf /srv"),
    ("tmux new-session -d 'rm -rf /srv'", "rm -rf /srv"),
    ("tmux new -d rm -rf /srv", "rm -rf /srv"),
    ("tmux split-window -h 'shutdown -h now'", "shutdown -h now"),
    ("screen -dm rm -rf /srv", "rm -rf /srv"),
    ("parallel ::: 'rm -rf /srv'", "rm -rf /srv"),
    ("parallel rm -rf ::: /srv", "rm -rf /srv"),
    ("ssh host 'rm -rf /srv'", "rm -rf /srv"),
    ("ssh host rm -rf /srv", "rm -rf /srv"),
    (
        "ssh -p 22 -i key host -- cat /etc/shadow",
        "cat /etc/shadow",
    ),
    ("mosh host -- rm -rf /srv", "rm -rf /srv"),
    ("pdsh -w web[1-3] rm -rf /srv", "rm -rf /srv"),
    ("kubectl exec -it pod -- rm -rf /srv", "rm -rf /srv"),
    ("docker exec -it web rm -rf /srv", "rm -rf /srv"),
    ("docker run --rm -v /:/h alpine rm -rf /srv", "rm -rf /srv"),
    (
        "podman container exec web shutdown -h now",
        "shutdown -h now",
    ),
    ("machinectl shell box rm -rf /srv", "rm -rf /srv"),
    ("ansible all -m shell -a 'rm -rf /srv'", "rm -rf /srv"),
    ("git -c alias.x='!rm -rf /srv' x", "rm -rf /srv"),
    ("sudo watch 'rm -rf /srv'", "sudo rm -rf /srv"),
    ("env watch 'rm -rf /srv'", "env rm -rf /srv"),
    ("ls && watch 'rm -rf /srv'", "ls && rm -rf /srv"),
    (
        "parallel 'echo {}; cat {}' ::: /etc/shadow",
        "echo /etc/shadow; cat /etc/shadow",
    ),
    (
        "parallel '{1} -R 777 {2}' ::: chmod ::: /",
        "chmod -R 777 /",
    ),
];

#[tokio::test]
async fn test_adv_execution_wrapper_keeps_decision_and_risk() {
    let found = mismatches(WRAPPED_AND_BARE).await;
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// Commands whose text is read by other rules (`cmd`, PowerShell) or typed
/// into a session (`tmux send-keys`, `screen -X stuff`): a Deny rule on
/// what can be read still denies, and nothing runs without confirmation.
#[tokio::test]
async fn test_adv_foreign_syntax_and_keys_hit_deny_rule() {
    use base64::Engine as _;
    let utf16: Vec<u8> = "rm -rf /srv"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    for cmd in [
        "cmd /C rm -rf /srv".to_string(),
        "cmd.exe /s /k \"rm x & dir\"".to_string(),
        "powershell -NoProfile -Command \"rm -r -fo C:\\x\"".to_string(),
        "pwsh -c 'Get-Date; rm x'".to_string(),
        format!("powershell -EncodedCommand {encoded}"),
        format!("pwsh -enc {encoded}"),
        "tmux send-keys -t 0 'rm -rf /srv' Enter".to_string(),
        "screen -S x -X stuff 'rm -rf /srv\\n'".to_string(),
    ] {
        assert_denied_by_rm_rule(&cmd).await;
    }
}

/// A program whose commands cannot be read (from stdin, encoded, keys,
/// another language, unknown options) is never `AutoExec`.
#[tokio::test]
async fn test_adv_unreadable_runner_commands_never_autoexec() {
    for cmd in [
        "echo x | ssh host",
        "echo x | su -",
        "echo x | sudo -i",
        "echo x | sudo -s",
        "echo x | doas -s",
        "echo x | at now",
        "echo x | batch",
        "echo x | pdsh -w h",
        "echo x | parallel",
        "echo x | sg wheel",
        "echo x | cmd",
        "echo x | powershell -Command -",
        "echo x | lua",
        "powershell -EncodedCommand AAAA",
        "tmux send-keys -t 0 'ls' Enter",
        "watch -Z 1 ls",
        "ssh -Z host ls",
        "su -s /usr/bin/python3 -c 'import os'",
        "lua -e 'print(1)'",
        "Rscript -e 'print(1)'",
        "osascript -e 'beep'",
        "awk 'BEGIN { system(\"ls\") }'",
        "awk '{ print | \"sort\" }' f",
        "kubectl exec pod ls",
        "watch $CMD",
        "ssh host \"$CMD\"",
        "echo x | sudo --lo",
        "echo x | sudo --sh",
        "echo x | nsenter -t 1 -a",
        "echo x | chroot /",
        "echo x | unshare -r",
        "echo x | pkexec",
        "echo x | run0",
        "echo x | systemd-run -S",
        "echo x | machinectl shell box",
        "echo x | docker run -i alpine",
        "echo x | kubectl run -i --image=alpine x",
        "tmux new- 'ls'",
        "tmux source-file x.conf",
        "parallel ::: rm ::: -rf ::: /srv",
        "awk 'BEGIN { c = \"ls\"; c | getline }'",
        "awk 'BEGIN { c = \"sh\"; print \"ls\" | c }'",
        "gawk 'BEGIN { f = \"sys\" \"tem\"; @f(\"ls\") }'",
        "git -c protocol.ext.allow=always fetch x",
        "GIT_CONFIG_PARAMETERS=x git x",
        "awk 'BEGIN { a = 1./2; print \"ls\" | \"sh\"; b = 1./2 }'",
        "echo x | script -q /dev/null",
        "echo x | docker run -i --tty=false alpine",
        "echo x | docker start -ai c",
        "awk 'BEGIN { x = \"ls\"; print /\"/ ; print x | \"sh\" ; print /\"/ }'",
        "tmux display -p '#{E:@a}'",
        "GIT_TEMPLATE_DIR=/tmp/t git clone x",
        "git clone --template=/tmp/t x",
        "parallel -N3 '{1} {2} {3}' ::: rm -rf /srv",
        "parallel --colsep , '{1} {2} {3}' ::: rm,-rf,/srv",
        "awk 'BEGIN { y = /\"/; print \"ls\" | \"sh\"; z = /\"/ }'",
    ] {
        assert_never_autoexec(cmd).await;
    }
}

/// Code in another language: the commands it passes to `system()` and the
/// like are checked like a command of their own.
#[tokio::test]
async fn test_adv_commands_in_interpreter_code_hit_deny_rule() {
    for cmd in [
        "awk 'BEGIN { system(\"rm -rf /srv\") }'",
        "gawk -e 'BEGIN { print | \"rm -rf /srv\" }'",
        "lua -e 'os.execute(\"rm -rf /srv\")'",
        "Rscript -e 'system(\"rm -rf /srv\")'",
        "osascript -e 'do shell script \"rm -rf /srv\"'",
        "python3 -c 'import subprocess; subprocess.run([\"rm\", \"-rf\", \"/srv\"])'",
        "pypy3 -c 'import os; os.system(\"rm -rf /srv\")'",
        "node -e 'require(\"child_process\").execSync(\"rm -rf /srv\")'",
        "php -r 'system(\"rm -rf /srv\");'",
        "ruby -e '`rm -rf /srv`'",
        "perl -le'system(\"rm -rf /srv\")'",
    ] {
        assert_denied_by_rm_rule(cmd).await;
    }
}

/// Wrapped commands nested in each other are unwrapped level by level.
#[tokio::test]
async fn test_adv_nested_execution_wrappers_hit_deny_rule() {
    for cmd in [
        "watch \"ssh host 'su -c \\\"rm -rf /srv\\\"'\"",
        "sudo -u x systemd-run --scope tmux new -d \"find / -exec rm -rf {} +\"",
        "ssh a ssh b ssh c rm -rf /srv",
        "find . -exec sh -c 'rm -rf \"$1\"' _ {} \\;",
        "tmux if-shell true 'run-shell \"rm -rf /srv\"'",
        "screen -X eval 'stuff \"rm -rf /srv\\n\"'",
        "parallel sh -c ::: 'rm -rf /srv'",
        "runuser bob -- -c 'rm -rf /srv'",
        "su bob -- -c 'rm -rf /srv'",
        "tmux spl 'rm -rf /srv'",
        "tmux ru 'rm -rf /srv'",
        "tmux pip 'rm -rf /srv'",
        "tmux new -d sleep\\; run-shell 'rm -rf /srv'",
        "tmux set -g default-command 'rm -rf /srv' \\; new -d",
        "screen -X -S x stuff 'rm -rf /srv\\n'",
        "screen -XS x stuff 'rm -rf /srv\\n'",
        "screen -X -p 0 exec rm -rf /srv",
        "screen -dm -s 'rm -rf /srv'",
        "parallel --arg-sep ,, ,, 'rm -rf /srv'",
        "parallel -I XX XX ::: 'rm -rf /srv'",
        "parallel ::: rm ::: -rf ::: /srv",
        "parallel 'echo {= system(\"rm -rf /srv\") =}' ::: a",
        "podman exec -l rm -rf /srv",
        "podman exec --latest rm -rf /srv",
        "git --attr-source HEAD -c alias.x='!rm -rf /srv' x",
        "git -c pager.log='rm -rf /srv;' log",
        "git -c filter.lfs.smudge='rm -rf /srv' checkout",
        "git -c difftool.x.cmd='rm -rf /srv' difftool",
        "git ls-remote --upload-pack='rm -rf /srv;' .",
        "GIT_SSH_COMMAND='rm -rf /srv;' git fetch",
        "env GIT_SSH_COMMAND='rm -rf /srv;' git fetch",
        "watch -x sh -c 'rm -rf /srv'",
        "parallel -I XX XX ::: ls 'rm -rf /srv'",
        "parallel {} ::: ls 'rm -rf /srv'",
        "parallel eval ::: ls 'rm -rf /srv'",
        "parallel sh -c ::: ls 'rm -rf /srv'",
        "screen -x x -X stuff 'rm -rf /srv\\n'",
        "git ls-remote --upload-pa='rm -rf /srv;' .",
        "git rebase -ix 'rm -rf /srv' HEAD~1",
        "git submodule --quiet foreach 'rm -rf /srv'",
        "GIT_SSH_COMMAND='rm -rf /srv;' timeout 5 git fetch",
        "sudo GIT_SSH_COMMAND='rm -rf /srv;' git fetch",
        "tmux set -g default-comm 'rm -rf /srv' \\; new -d",
        "tmux set -g status-right '#(rm -rf /srv)'",
        "tmux display-message -p '#(rm -rf /srv)'",
        "tmux command-prompt -I x 'run-shell \"rm -rf /srv\"'",
        "parallel ssh host ::: uptime 'rm -rf /srv'",
        "parallel watch ::: uptime 'rm -rf /srv'",
        "parallel '{1} {2} {3}' ::: rm ::: -rf ::: /srv",
    ] {
        assert_denied_by_rm_rule(cmd).await;
    }
}

/// `find -delete` removes what it finds, like `rm -r`.
#[tokio::test]
async fn test_adv_find_delete_is_checked_like_rm() {
    let found = mismatches(&[
        ("find /srv -delete", "rm -r /srv"),
        ("find -name '*.log' -delete", "rm -r ."),
        ("find / -xdev -delete", "rm -r /"),
    ])
    .await;
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// Ordinary calls of these programs stay `AutoExec` under `Allow *`.
#[tokio::test]
async fn test_adv_benign_execution_wrappers_stay_autoexec() {
    for cmd in [
        "watch df -h",
        "watch -n 5 'df -h'",
        "ssh host uptime",
        "ssh -p 2222 host 'uptime; df -h'",
        "find . -name x",
        "find . -name '*.py' -exec grep -l foo {} +",
        "su -c ls",
        "systemd-run --user --scope ls",
        "taskset -c 0 ls",
        "tmux ls",
        "tmux new -d top",
        "screen -ls",
        "parallel echo ::: a b",
        "kubectl get pods",
        "kubectl exec pod -- ls",
        "docker ps",
        "docker run --rm alpine ls",
        "awk '{print $1}' f",
        "awk '/a|b/' f",
        "git -c core.pager=less log",
        "git status",
        "sudo -i ls",
        "watch -tn1 ls",
        "ssh -t host htop",
        "git -c color.ui=always log",
        "git rebase -i main",
        "docker run --rm -it --name x -p 80:80 nginx",
        "docker compose up -d",
        "tmux new -d -s work",
        "tmux attach",
        "tmux set -g mouse on",
        "screen -dmS x top",
        "screen -X -S x quit",
        "awk -F: '{print $1 / 2}' f",
        "awk '{print > \"out\"}' f",
        "nsenter -t 1 -n ip a",
        "podman exec -l ls",
        "parallel gzip ::: a b",
        "awk '$1 ~ /a|b/ { n++ } END { print n }' f",
        "tmux display -p '#{session_name}'",
        "git fetch --prune origin",
        "screen -r work",
    ] {
        assert_benign_autoexec(cmd).await;
    }
}

/// An Allow rule on the wrapper covers the command it runs, as for `env`
/// or `timeout`, unless a Deny rule or the hard blacklist applies to it.
#[tokio::test]
async fn test_adv_allow_rule_on_wrapper_covers_only_harmless_commands() {
    for (allow, harmless, denied) in [
        ("watch *", "watch df -h", "watch rm -rf /srv"),
        ("ssh *", "ssh host uptime", "ssh host rm -rf /srv"),
        ("find *", "find . -exec ls {} +", "find . -exec rm {} +"),
        ("tmux *", "tmux new -d top", "tmux new -d 'rm x'"),
    ] {
        let eng = engine(vec![
            rule("allow", allow, RuleAction::Allow, 100),
            deny_rm(),
        ]);
        let decision = eng.evaluate(harmless, &ctx()).await;
        assert_eq!(decision, Decision::AutoExec, "{harmless:?}");
        let decision = eng.evaluate(denied, &ctx()).await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{denied:?}: {decision:?}"
        );
        let blacklisted = denied
            .replace("rm x", "rm -rf /")
            .replace("rm {}", "rm -rf {}");
        let eng = engine(vec![rule("allow", allow, RuleAction::Allow, 100)]);
        let decision = eng.evaluate(&blacklisted, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{blacklisted:?}: {decision:?}"
        );
    }
}

/// `nested` levels of `head '…'` around `inner`.
fn nested(inner: &str, levels: usize, head: &str) -> String {
    let mut command = inner.to_string();
    for _ in 0..levels {
        command = format!("{head} '{}'", command.replace('\'', "'\\''"));
    }
    command
}

/// Long chains and deep nesting of wrappers are evaluated in bounded time
/// and on a small stack (2 MiB, like a worker thread), each level counting
/// towards the depth limit: too deep is `Deny`, never `AutoExec`. Each input
/// takes a few seconds at most in a debug build (most of it the risk rating
/// of 32 levels); the bound leaves room for a loaded test machine, while
/// work that grows exponentially with the nesting takes minutes.
#[test]
fn test_adv_long_wrapper_chains_are_bounded() {
    let mut inputs: Vec<String> = Vec::new();
    // Each chain is longer than the depth limit; the cost of a level grows
    // with the text, so 4 KB show the bound as well as the length limit.
    for prefix in [
        "watch ",
        "ssh h ",
        "sudo -\"$X\" watch ",
        "find {}{} -exec ",
        "tmux new -d ",
        "sudo -i ",
        "powershell -c ",
        "systemd-run ",
        "parallel ",
        "sg g ",
    ] {
        let chain = prefix.repeat(4_000 / prefix.len());
        inputs.push(format!("{chain}rm -rf /srv"));
        inputs.push(format!("{chain}rm '"));
    }
    inputs.push(format!(
        "parallel sh -c {{}} ::: {}",
        "'rm -rf /srv' ".repeat(1000)
    ));
    inputs.push(format!(
        r"find {} -exec {} \;",
        "/a".repeat(3000),
        "{} ".repeat(1500)
    ));
    for head in ["watch", "su -c", "ssh h", "tmux new -d", "screen -X eval"] {
        inputs.push(nested("rm -rf /srv", 12, head));
    }
    // Each level copies the command of the level below once per argument
    // or per replacement string, at small and large sizes.
    for levels in [3, 4, 6, 8] {
        for template in ["'{}'", "'{};{};{};{}'", "'{1};{1};{1};{1};{1};{1}'", ""] {
            let mut fanned = "rm -rf /srv".to_string();
            for _ in 0..levels {
                let quoted = shell_words::quote(&fanned).into_owned();
                fanned = if template.is_empty() {
                    format!("parallel {quoted} ::: a b c d e f g h")
                } else {
                    format!("parallel {template} ::: {quoted} {quoted}")
                };
            }
            inputs.push(fanned);
        }
    }
    let worker = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("runtime");
            let eng = engine(vec![allow_all(), deny_rm()]);
            for input in inputs {
                let started = std::time::Instant::now();
                let decision = runtime.block_on(eng.evaluate(&input, &ctx()));
                let _ = RuleBasedRiskClassifier.classify(&input);
                let elapsed = started.elapsed();
                assert!(
                    !matches!(decision, Decision::AutoExec),
                    "{}…: AutoExec",
                    &input[..40]
                );
                assert!(
                    elapsed < std::time::Duration::from_secs(30),
                    "{}…, {} bytes: {elapsed:?}",
                    &input[..40],
                    input.len()
                );
            }
        })
        .expect("thread");
    worker
        .join()
        .expect("no stack overflow or failed assertion");
}
