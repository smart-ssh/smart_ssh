use super::*;
use crate::filter::wrapper_options::passthrough_option_table;

fn codes(form: &str) -> Vec<String> {
    runner_commands(&[form.to_string()]).codes
}

fn unsure(form: &str) -> Vec<&'static str> {
    runner_commands(&[form.to_string()]).unsure
}

#[test]
fn shell_string_runners_join_their_arguments() {
    assert_eq!(codes("watch -n 1 'ls -l' /tmp"), ["ls -l /tmp"]);
    assert_eq!(codes("watch --interval=2 -d df -h"), ["df -h"]);
    assert_eq!(codes("ssh -p 22 host -l me uptime"), ["uptime"]);
    assert_eq!(codes("ssh -oProxyCommand='nc %h %p' host"), ["nc %h %p"]);
    assert_eq!(codes("su - root -c 'id; ls'"), ["id; ls"]);
    assert_eq!(codes("su -lc id"), ["id"]);
    assert_eq!(codes("sg wheel -c 'id'"), ["id"]);
    assert_eq!(codes("pdsh -w h1,h2 uptime"), ["uptime"]);
    assert_eq!(codes("mosh --ssh='ssh -p 2' h -- top"), ["ssh -p 2", "top"]);
}

#[test]
fn direct_runners_keep_the_words_as_written() {
    assert_eq!(codes("screen -dmS x sh -c 'id'"), ["sh -c 'id'"]);
    assert_eq!(codes("docker exec -it -u 0 web sh -c 'id'"), ["sh -c 'id'"]);
    assert_eq!(codes("docker run --entrypoint sh img -c id"), ["sh -c id"]);
    assert_eq!(codes("kubectl -n x exec p -c y -- ls '-l'"), ["ls '-l'"]);
    assert_eq!(codes("machinectl shell root@box /bin/ls"), ["/bin/ls"]);
}

#[test]
fn find_runs_its_exec_commands_with_the_starting_points() {
    assert_eq!(codes("find /srv -exec rm {} +"), ["rm /srv"]);
    assert_eq!(
        codes("find a b -name x -exec ls {} \\; -ok cat {} \\;"),
        ["ls a b", "cat a b"]
    );
    assert_eq!(codes("find -delete"), ["rm -r ."]);
    assert!(codes("find . -name '*.c' -print").is_empty());
}

/// Which words can become an action that runs a command.
#[test]
fn find_words_the_shell_may_change() {
    for form in [
        "find . -$X id ';'",
        "find . ${X}-exec id ';'",
        "find . -name -size -$X id ';'",
        "find . -o{k,} id ';'",
        "find . -exec id {';',-print}",
        "find $_ -print",
        "find .${IFS}-print",
    ] {
        assert_eq!(unsure(form), [UNSURE_OPTIONS], "{form}");
    }
    for form in [
        "find $DIR ${OTHER}-x -name $X -size -$N",
        "find . -name '{a,-exec}' -path '$_'",
        "find $_dir $IFSX -print",
        "find . -exec cp {} {a,b} ';'",
    ] {
        assert!(unsure(form).is_empty(), "{form}");
    }
}

#[test]
fn ssh_settings_are_read_as_ssh_reads_them() {
    for (form, code) in [
        ("ssh -N -o 'ProxyCommand=\"a b\" c' h", "\"a b\" c"),
        ("ssh -N -o 'ProxyCommand==nc %h %p ' h", "nc %h %p"),
        ("ssh -N -o 'P\"roxyCommand\" nc' h", "nc"),
        ("ssh -N -o 'ProxyCommand=\"none\"' h", "\"none\""),
    ] {
        assert_eq!(codes(form), [code], "{form}");
        assert!(unsure(form).is_empty(), "{form}");
    }
    assert!(codes("ssh -N -o 'proxycommand=None ' h").is_empty());
    assert_eq!(unsure("ssh -N -F ~/.ssh/other h"), [UNSURE_OPTIONS]);
}

#[test]
fn find_does_not_grow_braces_without_bound() {
    assert_eq!(find::with_paths("rm {}", "{}{}"), "rm {}");
    let many = "{} ".repeat(5000);
    assert_eq!(find::with_paths(&many, &"/x".repeat(5000)), many);
    assert_eq!(find::with_paths("rm {} {}", "/a"), "rm /a /a");
}

#[test]
fn parallel_fills_in_its_arguments() {
    assert_eq!(codes("parallel ::: 'ls -l' id"), ["ls -l", "id"]);
    assert_eq!(codes("parallel -j2 gzip {} ::: a b"), ["gzip a", "gzip b"]);
    assert_eq!(codes("parallel echo ::: a"), ["echo a"]);
    assert_eq!(codes("parallel -I XX XX -l ::: ls"), ["ls -l"]);
    assert_eq!(codes("parallel {} ::: ls 'rm x'"), ["ls", "rm x"]);
    assert_eq!(
        codes("parallel sh -c ::: id 'rm x'"),
        ["sh -c id", "sh -c 'rm x'"]
    );
    assert_eq!(codes("parallel '{};{}' ::: id"), ["id;id"]);
    assert_eq!(
        codes("parallel ssh h ::: id 'rm x'"),
        ["ssh h id", "ssh h 'rm x'"]
    );
    assert_eq!(codes("parallel --arg-sep ,, echo ,, a"), ["echo a"]);
    assert_eq!(
        codes("parallel ::: rm ::: -r ::: x"),
        ["rm", "-r", "x", "rm -r x"]
    );
    assert_eq!(unsure("parallel ::: rm ::: -r"), [UNSURE_OPTIONS]);
    assert_eq!(unsure("parallel"), [READS_STDIN]);
    assert_eq!(unsure("parallel echo {= $_ =} ::: a"), [UNSURE_OPTIONS]);
}

#[test]
fn tmux_and_screen_commands() {
    assert_eq!(codes("tmux -L s new -d -s n 'top'"), ["top"]);
    assert_eq!(codes("tmux new-s -d top ; neww htop"), ["top", "htop"]);
    assert_eq!(codes("tmux new -d top\\; neww htop"), ["top", "htop"]);
    assert_eq!(codes("tmux spl 'top'"), ["top"]);
    assert_eq!(codes("tmux ru 'top'"), ["top"]);
    assert_eq!(unsure("tmux new- top"), [UNSURE_OPTIONS]);
    assert_eq!(codes("tmux set -g default-command top"), ["top"]);
    assert_eq!(codes("tmux send -t 0 'ls' Enter"), ["ls \n"]);
    assert_eq!(unsure("tmux send -t 0 ls"), [SENDS_KEYS]);
    assert!(codes("tmux set -g mouse on").is_empty());
    assert!(unsure("tmux set -g mouse on").is_empty());
    assert!(unsure("tmux display -p x").is_empty());
    assert_eq!(codes("screen -X stuff 'id^M'"), ["id\n"]);
    assert_eq!(codes("screen -X -S x stuff 'id^M'"), ["id\n"]);
    assert_eq!(codes("screen -XS x -p 0 exec id"), ["id"]);
    assert_eq!(codes("screen -dm -s top"), ["top"]);
    assert_eq!(codes("screen -x s -X stuff 'id^M'"), ["id\n"]);
    assert_eq!(codes("tmux set -g default-comm top"), ["top"]);
    assert_eq!(unsure("tmux set -g default- top"), [UNSURE_OPTIONS]);
    assert_eq!(
        codes("tmux set -g status-right '#(uptime) #(date)'"),
        ["uptime", "date"]
    );
    assert_eq!(
        codes("tmux command-prompt -p x 'run-shell id'"),
        ["tmux run-shell id"]
    );
    assert!(codes("screen -ls").is_empty());
    assert!(codes("screen -X -S x quit").is_empty());
}

#[test]
fn cmd_and_powershell() {
    assert_eq!(codes("cmd /S /C \"dir & ver\""), ["dir & ver"]);
    assert_eq!(codes("CMD.EXE /cdir"), ["dir"]);
    assert_eq!(codes("pwsh -NoProfile -c Get-Date"), ["Get-Date"]);
    assert_eq!(unsure("pwsh -NoProfile -c Get-Date"), [FOREIGN_SYNTAX]);
    assert_eq!(
        codes("powershell -ExecutionPolicy Bypass -File x.ps1"),
        Vec::<String>::new()
    );
    // "id" as UTF-16LE.
    assert_eq!(codes("powershell -enc aQBkAA=="), ["id"]);
    assert_eq!(unsure("powershell -enc aQBkAA=="), [ENCODED]);
    assert_eq!(unsure("echo"), Vec::<&str>::new());
}

#[test]
fn unknown_options_and_stdin_readers_are_unsure() {
    assert_eq!(unsure("watch -Z ls"), [UNSURE_OPTIONS]);
    assert_eq!(unsure("ssh host"), [READS_STDIN]);
    assert!(unsure("ssh -N -L 1:h:2 host").is_empty());
    assert_eq!(unsure("su -"), [READS_STDIN]);
    assert_eq!(unsure("at now"), [READS_STDIN]);
    assert!(unsure("at -l").is_empty());
    assert_eq!(unsure("sudo -s"), [READS_STDIN]);
    assert_eq!(unsure("nsenter -s"), [READS_STDIN]);
    assert_eq!(unsure("machinectl shell box"), [READS_STDIN]);
    assert_eq!(unsure("docker run -i alpine"), [READS_STDIN]);
    assert_eq!(unsure("kubectl run -i --image=alpine x"), [READS_STDIN]);
    assert!(unsure("docker run -d nginx").is_empty());
    assert_eq!(unsure("docker run -i --tty=false alpine"), [READS_STDIN]);
    assert_eq!(unsure("docker start -ai c"), [READS_STDIN]);
    assert_eq!(unsure("docker attach c"), [READS_STDIN]);
    assert!(unsure("docker start c").is_empty());
    assert_eq!(unsure("script -q /dev/null"), [READS_STDIN]);
    assert_eq!(codes("podman exec -l id"), ["id"]);
    assert_eq!(codes("podman exec --latest id"), ["id"]);
    assert_eq!(codes("runuser bob -- -c 'id'"), ["id"]);
}

#[test]
fn git_settings_that_run_commands() {
    assert_eq!(codes("git -c alias.x='!id' x"), ["id"]);
    assert_eq!(codes("git -c core.sshCommand='ssh -v' fetch"), ["ssh -v"]);
    assert!(codes("git -c user.name=x commit -c HEAD").is_empty());
    assert_eq!(codes("git --attr-source HEAD -c alias.x='!id' x"), ["id"]);
    assert_eq!(codes("git -c pager.log='less -R' log"), ["less -R"]);
    assert_eq!(codes("git -c filter.a.smudge=id checkout"), ["id"]);
    assert_eq!(codes("git ls-remote --upload-pack='id;' ."), ["id;"]);
    assert_eq!(codes("git rebase -x 'make test' main"), ["make test"]);
    assert_eq!(codes("git rebase -ix 'make test' main"), ["make test"]);
    assert_eq!(codes("git rebase --exe 'make test' main"), ["make test"]);
    assert_eq!(codes("git fetch --upload-pa=x r"), ["x"]);
    assert_eq!(
        codes("git submodule --quiet foreach 'git pull'"),
        ["git pull"]
    );
    assert_eq!(
        codes("sudo GIT_SSH_COMMAND='ssh -v' timeout 5 git fetch"),
        ["ssh -v"]
    );
    assert_eq!(codes("git submodule foreach 'git pull'"), ["git pull"]);
    assert_eq!(codes("GIT_SSH_COMMAND='ssh -v' git fetch"), ["ssh -v"]);
    assert_eq!(
        unsure("git -c protocol.ext.allow=always fetch"),
        [UNSURE_OPTIONS]
    );
    assert!(codes("git rebase -i main").is_empty());
    assert_eq!(unsure("git clone --templ=/t x"), [UNSURE_OPTIONS]);
    assert_eq!(unsure("git -c init.templateDir=/t init"), [UNSURE_OPTIONS]);
    assert!(unsure("git clone --depth 1 x").is_empty());
}

#[test]
fn commands_in_other_languages() {
    assert_eq!(
        languages::embedded_commands("subprocess.run(['ls', '-l'])"),
        ["ls -l"]
    );
    assert_eq!(languages::embedded_commands("x = `id`"), ["id"]);
    assert_eq!(codes("awk 'BEGIN{system(\"id\")}'"), ["id"]);
    assert!(codes("awk '/a|b/ {print}'").is_empty());
    assert!(unsure("awk '/a|b/ {print}'").is_empty());
    assert!(unsure("awk '{ print $1 / 2, \"a|b\" }'").is_empty());
    assert!(!unsure("awk 'BEGIN { c = \"id\"; c | getline }'").is_empty());
    assert!(!unsure("gawk 'BEGIN { f = \"x\"; @f() }'").is_empty());
    assert!(!unsure("awk '{ print $1 / 2 | \"sh\"; y = 1 / 2 }'").is_empty());
    assert!(!unsure("awk 'BEGIN { a = 1./2; print \"x\" | \"sh\"; b = 1./2 }'").is_empty());
    assert!(!unsure("awk '{ x++/2; print | \"sh\"; x++/2 }'").is_empty());
    assert!(unsure("awk '$1 ~ /a|b/ { n++ } END { print n }'").is_empty());
    assert!(unsure("awk '{ s += $2 / 1024 } END { print s / NR, $1/n, (s)/2 }'").is_empty());
    for hidden in [
        "y = /\"/",
        "y = $/\"/",
        "y = 1 + /\"/",
        "y = 1 ? /\"/ : 0",
        "if (1) /\"/",
    ] {
        let program = format!("awk 'BEGIN {{ {hidden}; print \"x\" | \"sh\"; {hidden} }}'");
        assert!(!unsure(&program).is_empty(), "{program}");
    }
}

#[test]
fn a_command_another_reading_reaches_is_evaluated_once() {
    let forms = [
        "watch watch watch id".to_string(),
        "watch watch id".to_string(),
    ];
    assert_eq!(runner_commands(&forms).codes, ["watch watch id"]);
    let forms = ["watch 'id $(x)'".to_string(), "watch 'id '".to_string()];
    assert_eq!(runner_commands(&forms).codes, ["id $(x)"]);
}

#[test]
fn wrapper_code_options_and_login_shells() {
    assert!(wrapper_code_option("runuser", "-lc"));
    assert!(wrapper_code_option("flock", "--command=id"));
    assert!(!wrapper_code_option("flock", "-w"));
    assert!(!wrapper_code_option("env", "-c"));
    assert!(starts_shell("sudo", "-i"));
    assert!(starts_shell("sudo", "-Es"));
    assert!(!starts_shell("sudo", "-us"));
    assert!(starts_shell("sudo", "--login"));
    assert!(starts_shell("doas", "-s"));
    assert!(starts_shell("sudo", "--lo"));
    assert!(starts_shell("sudo", "--sh"));
    assert!(!starts_shell("sudo", "--li"));
    assert!(starts_shell("systemd-run", "-S"));
    assert!(!starts_shell("systemd-run", "-p"));
    assert!(runuser_names_user("-u"));
    assert!(runuser_names_user("--user=x"));
    assert!(!runuser_names_user("-l"));
}

#[test]
fn option_tables_read_like_getopt_long() {
    let table = passthrough_option_table("systemd-run").expect("table");
    assert_eq!(classify_option(table, "-tp"), OptionWord::TakesNext);
    assert_eq!(classify_option(table, "-pNice=5"), OptionWord::Complete);
    assert_eq!(classify_option(table, "--prop"), OptionWord::TakesNext);
    assert_eq!(classify_option(table, "--property=x"), OptionWord::Complete);
    assert_eq!(classify_option(table, "--on"), OptionWord::Unknown);
    assert_eq!(classify_option(table, "-Z"), OptionWord::Unknown);
    assert_eq!(classify_option(table, "--"), OptionWord::EndOfOptions);
}
