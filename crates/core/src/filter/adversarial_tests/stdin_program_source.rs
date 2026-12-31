//! Every documented way a shell or interpreter reads its code from stdin
//! needs a confirmation, whichever notation the call uses.

use super::super::parser::{program_source, ProgramSource};
use super::*;
use crate::filter::DEFAULT_MAX_COMMAND_LENGTH;

/// Words that can name stdin, each tried as the script of a shell and as the
/// file of `source` and `.`.
const STDIN_PATHS: &[&str] = &[
    // Notations of the path.
    "//dev/stdin",
    "/dev//stdin",
    "/dev/./stdin",
    "/dev/fd/../stdin",
    "/dev/../dev/stdin",
    "/dev/fd/0",
    "/dev//fd/0",
    "/proc/self/fd/0",
    "/proc/self/./fd//0",
    "/proc/self/fd/../fd/0",
    "/./dev/stdin",
    // Wildcards.
    "/dev/std*",
    "/dev/stdi?",
    "/dev/[s]tdin",
    "/dev/st[a-z]in",
    "/dev/fd/*",
    "/dev/fd/[0-9]",
    "/dev/fd/?",
    "/dev/{stdin,null}",
    "/d*/stdin",
    "/dev/@(stdin|null)",
    "/proc/*/fd/0",
    "/proc/self/fd/*",
    // Relative paths and home prefixes that can lead to the root.
    "../../../../dev/stdin",
    "x/../../dev/stdin",
    "./../dev/fd/0",
    "~/../../../dev/stdin",
    "~/dev/stdin",
    "~/dev/fd/0",
    "$HOME/proc/self/fd/0",
    "$HOME/../../dev/stdin",
    "../dev/stdin",
    // Prefixes that lead back to the root, and `..` behind a prefix of
    // stdin (it counts as written).
    "/proc/self/root/dev/stdin",
    "/proc/self/cwd/dev/stdin",
    "/proc/1/task/1/root/dev/stdin",
    "/proc/self/root/proc/self/root/dev/stdin",
    "/proc/self/r*t/dev/stdin",
    "/dev/fd/../null",
    "/proc/self/fd/../status",
    // More wildcards.
    "/dev/fd/[[:digit:]]",
    "/dev/std[[:alpha:]]n",
    "/proc/*/task/*/fd/0",
    "/proc/**/fd/0",
    "$x/dev/std*",
    // Behind an expansion: the rest ends in `stdin` or a descriptor number,
    // or is itself unknown.
    "$SCRIPT",
    // Expansions that can become several words, so that any name can be the
    // first one.
    "$D/deploy.sh",
    "${D}/deploy.sh",
    "$D.sh",
    "\"$D\"$E/run.sh",
    "\"$@\"/deploy.sh",
    "\"$@/deploy.sh\"",
    "\"${A[@]}/deploy.sh\"",
    "\"${!D}/deploy.sh\"",
    "$HOME/$D/run.sh",
    // A variable file name without a fixed extension.
    "\"$D/$name\"",
    "\"$D/${name}_$i\"",
    "\"$D/st$x\"",
    "\"$D/$name.sh/../stdin\"",
    "$D/stdin",
    "$D/0",
    "$D/fd/*",
    "$D/$F",
    "/dev/$x*",
    // A home directory can be any directory on the way to stdin.
    "~/stdin",
    "~/0",
    "~/fd/0",
    "~/self/fd/0",
    "~root/stdin",
    "~alice/fd/0",
    "$HOME/stdin",
    "${HOME}/std*",
    "~/?",
    "~/1/fd/0",
    "{~,x}/stdin",
    "{$HOME,/tmp}/0",
    "~/./stdin",
    "~/x/../stdin",
    "~/../0",
    "~/../stdin",
    // ... and behind it, `root` or `cwd` can lead back to the root.
    "~/proc/self/root/dev/stdin",
    "~/self/cwd/dev/stdin",
    "~/root/dev/fd/0",
    "$x/root/dev/stdin",
    // A home directory and nothing more: its value is unknown.
    "~",
    "~/",
    "~alice",
    "\"$HOME\"",
    "\"${HOME}\"",
    "\"$HOME/.\"",
    "'~'",
    // Quoted characters in a bracket expression are no operators.
    "/dev/st[d']']in",
    "/dev/['!'s]tdin",
    "/dev/[s]td[i]n",
    // An unfinished bracket expression can stand for anything.
    "/dev/[",
    // What looks like an extended group or a sequence inside brackets does
    // not take the word apart.
    "'/[d@(]ev/[s)]tdin'",
    "'/[d{]ev/std[i..}]n'",
    // A pattern that can match `..` is an unknown directory.
    ".*/dev/stdin",
    "x/.*/.*/dev/stdin",
    "/tmp/.*/dev/stdin",
    "/dev/.[.]/dev/stdin",
    "/tmp/.?/dev/fd/0",
    "'/tmp/@(..)/dev/stdin'",
];

/// Programs that run the code of the file they are given.
const FILE_RUNNERS: &[&str] = &["bash", "source", "."];

fn stdin_calls() -> Vec<String> {
    let paths = FILE_RUNNERS
        .iter()
        .flat_map(|program| STDIN_PATHS.iter().map(move |p| format!("{program} {p}")));
    STDIN_CALLS
        .iter()
        .map(|call| call.to_string())
        .chain(paths)
        .collect()
}

const STDIN_CALLS: &[&str] = &[
    // The stdin option letter in every cluster, also with `+`.
    "bash +s",
    "bash -xs",
    "bash +xs",
    "bash +s x",
    // A later word that names stdin, in both spellings of the home.
    "bash x.sh $HOME/dev/stdin",
    "bash x.sh ${HOME}/dev/stdin",
    "dash +s",
    "ksh +s",
    "zsh -es",
    "csh -s",
    "tcsh -fs",
    // The stdin path in an option value and as an interpreter's script.
    "bash --rcfile /dev//stdin",
    "python3 //dev/stdin",
    "python3 /dev/./stdin",
    "perl /dev/../dev/stdin",
    "node /./dev/stdin",
    "python3 /dev/std*",
    "ruby /dev/fd/[0-9]",
    "source -- /dev/stdin",
    ". -- /dev/std*",
    // csh reads one line of code from stdin with `-t`; the Perl debugger
    // and some Python modules read commands from stdin next to a script.
    "csh -t script.csh",
    "tcsh -ft script.csh",
    "csh -i script.csh",
    "python3 -m asyncio",
    "python3 -m asyncio.__main__",
    "python3 -msqlite3.__main__",
    "python3 -m IPython.__main__",
    "python3 -m sqlite3",
    "perl -d script.pl",
    "perl -wd script.pl",
    "python3 -m code",
    "python3 -m bpdb script.py",
    "python3 -m ipdb script.py",
    "python3 -m idlelib",
    "python3 -m ptpython",
    "python3 -m bpython",
    "python3 -mpdb script.py",
    "python3 -u -m pdb script.py",
    // An expansion that can become several words, in an option, an option
    // value or the script word, wherever it stands in the word.
    "bash $HOME/deploy.sh",
    "bash ${HOME}/bin/x.sh",
    ". $HOME/.cargo/env",
    "bash $HOME/scripts/*.sh",
    "HOME=/dev/stdin bash $HOME",
    "bash scripts/$NAME",
    "bash /opt/app/$NAME",
    "bash scripts/$NAME.sh",
    "bash {x,$D}/deploy.sh",
    "bash ''$D/deploy.sh",
    "bash {-s,x}",
    "bash -- $X",
    "source -- $X",
    "bash -$X deploy.sh",
    // A shell that is read in two ways.
    "sh $HOME/x.sh",
    "sh --rcfile=$X deploy.sh",
    "yash $X",
    "posh $D/x.sh",
    "bash -e$X deploy.sh",
    "bash --rcfile=$X deploy.sh",
    "bash --rcfile x/$X deploy.sh",
    "bash -o $X deploy.sh",
    "bash -O x* deploy.sh",
    "python3 -W ignore::$X deploy.py",
    "node -r ./$X app.js",
    "bash dir/$(x).sh",
    "bash `x`.sh",
    "bash -e $(x) deploy.sh",
    // A quoted `}` or `{` does not close or open a brace list.
    "bash {'}',x}",
    "bash -e {'}',x} deploy.sh",
    "bash --rcfile {'}',x} deploy.sh",
    // An option word with a quoted expansion has unknown letters.
    "bash \"-$X\" deploy.sh",
    "bash -e\"$X\" deploy.sh",
    "bash --rcfile=\"$X\" deploy.sh",
    "python3 \"-W$X\" deploy.py",
    // A substitution in front of the program does not hide it.
    "$(x) bash --rcfile $D/rc deploy.sh",
    "$(x) bash $D/x",
    "`x` sudo bash -e$X y",
    "$(x) env sh {a,b}",
    // A plain name of stdin among the arguments of a module.
    "python3 -m json.tool /dev/stdin",
    "python3 -m json.tool //dev/stdin",
    // A Python module name with an expansion can stand for any module.
    "python3 -m $MOD",
    "python3 -m 'pd*' script.py",
    "python3 -m \"pkg$X.sh\"",
    "python3 -m pdb$X.py script.py",
    "python3 -mpd$X.py script.py",
    "python3 -m {pdb,x}",
    "python3 -m \"pk$(x).sh\"",
    // A substitution behind the program counts also with one in front.
    "$(x) bash $(y)",
    "$(x) bash $(y) deploy.sh",
    "`x` bash x`y`.sh",
    "$(x) sudo bash -e $(y) deploy.sh",
    // A brace alternative is read as written, too.
    "bash '/[d@(]ev/{x,[s)]tdin}'",
    // Every unquoted opening brace counts.
    "bash {x}.sh",
    "bash -e {x} deploy.sh",
    "bash --rcfile {x} deploy.sh",
    "bash {a'}'",
    // The script of a module that runs one is read like a script word.
    "python3 -m cProfile /dev/std*",
    "python3 -m cProfile -o $OUT x.py",
    "python3 -m profile $X",
    "python3 -m cProfile -s time $D/x.py",
    "python3 -m cProfile -o out /dev/fd/?",
    "python3 -mcProfile --sort=time ~",
    "python3 -m cProfile -m pdb script.py",
    "python3 -m cProfile -mpdb script.py",
    "python3 -m trace --trace /dev/std*",
    "python3 -m trace -t ~",
    "python3 -m trace -g -C dir $X",
    "python3 -m trace --unknown value $X",
    // An option value that is only a quoted expansion.
    "python3 -W \"$X\" deploy.py",
    "bash -o \"$X\" deploy.sh",
    // fish reads stdin without a script or code.
    "fish",
    "fish /dev/./stdin",
    "fish --private //dev/stdin",
    "fish /dev/fd/[0-9]",
    // Python's interactive mode, alone and in a cluster.
    "python3 -i",
    "python3 -i script.py",
    "python3 -iu",
    "python3 -ui script.py",
    "python3 -Ei script.py",
    "python -im http.server",
    // Other interpreters with an interactive mode.
    "node -i",
    "node -i script.js",
    "node --interactive script.js",
    "php -a",
];

#[test]
fn test_stdin_notations_are_stdin() {
    for cmd in &stdin_calls() {
        assert_eq!(program_source(cmd), Some(ProgramSource::Stdin), "{cmd}");
    }
}

#[test]
fn test_code_with_stdin_carries_both() {
    let both = |code: &str| Some(ProgramSource::CodeAndStdin(vec![code.to_string()]));
    for (cmd, code) in [
        ("python3 -i -c 'rm x'", "rm x"),
        ("python3 -ic 'rm x'", "rm x"),
        ("python3 -c 'rm x' -i", "rm x"),
        ("node -i -e 'rm x'", "rm x"),
        ("node --interactive -p 'rm x'", "rm x"),
        ("php -a -r 'rm x'", "rm x"),
        ("bash +s -c 'rm x'", "rm x"),
        ("bash --rcfile //dev/stdin -c 'rm x'", "rm x"),
        ("bash --rcfile $D/rc -c 'rm x'", "rm x"),
        // The code word can split as well.
        ("bash -c $X", "$X"),
        ("bash -c x{a,b}", "x{a,b}"),
    ] {
        assert_eq!(program_source(cmd), both(code), "{cmd}");
    }
}

/// Words that are costly to expand or match, up to a command at the length
/// limit, are decided quickly and need a confirmation.
#[tokio::test]
async fn test_costly_words_are_decided_quickly() {
    let braces = |n: usize| "{a,b}".repeat(n);
    let words = [
        format!("/dev/{}{}", "[[:".repeat(250), braces(10)),
        format!("/dev/{}{}", "@(".repeat(900), braces(9)),
        format!("/dev/{}{}", "{".repeat(1800), braces(9)),
        format!("/dev/{}{}", "a/".repeat(900), braces(9)),
        format!("/proc/self/root/dev/{}stdin", "b/../".repeat(300)),
        format!("~/{}{}", "root/".repeat(300), braces(9)),
        format!("/dev/{}x", "*".repeat(5000)),
        format!("/dev/{}", braces(60)),
    ];
    // Each word alone, and repeated up to the length limit.
    let mut commands: Vec<String> = Vec::new();
    for word in &words {
        commands.push(format!("bash {word}"));
        commands.push(repeat_to_limit(&format!("bash {word}; ")));
    }
    let start = std::time::Instant::now();
    for cmd in &commands {
        let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
        assert_ne!(decision, Decision::AutoExec, "{:.80}", cmd);
    }
    // Words that name something else, a long one and a repeated one that
    // expands: only the time matters.
    for cmd in [
        format!("bash /dev/{}", "*a".repeat(300)),
        repeat_to_limit(&format!("bash /dev/{}; ", braces(7))),
    ] {
        engine(vec![allow_all()]).evaluate(&cmd, &ctx()).await;
    }
    // Generous for a loaded debug build: without the limits a single one of
    // these commands takes longer.
    assert!(
        start.elapsed() < std::time::Duration::from_secs(60),
        "{:?}",
        start.elapsed()
    );
}

/// All words of one command share one work limit. A command of many short
/// brace words uses it up: the words after it count as stdin, so the call
/// needs a confirmation, although none of them names stdin. The risk rating
/// works under the same limit.
#[tokio::test]
async fn test_many_short_brace_words_share_one_limit() {
    let mut command = String::new();
    for i in 0.. {
        let segment = format!("bash x{i}{}; ", "{,}".repeat(8));
        if command.len() + segment.len() > DEFAULT_MAX_COMMAND_LENGTH {
            break;
        }
        command.push_str(&segment);
    }
    crate::filter::take_last_budget_exhausted();
    let decision = engine(vec![allow_all()]).evaluate(&command, &ctx()).await;
    assert!(matches!(decision, Decision::Confirm { .. }), "{decision:?}");
    assert_eq!(crate::filter::take_last_budget_exhausted(), Some(true));
    crate::risk::RuleBasedRiskClassifier.classify(&command);
    assert_eq!(crate::filter::take_last_budget_exhausted(), Some(true));
    // The limit is per command: the next one starts afresh.
    let decision = engine(vec![allow_all()])
        .evaluate("bash 'x0{,}'", &ctx())
        .await;
    assert!(matches!(decision, Decision::AutoExec), "{decision:?}");
}

/// A repeated word is matched once and then costs nothing: the same brace
/// word up to the length limit stays within it.
#[tokio::test]
async fn test_a_repeated_word_is_charged_once() {
    // Quoted, so the shell keeps it one word and the call stays allowed.
    let command = repeat_to_limit(&format!("bash 'x{}'; ", "{,}".repeat(8)));
    crate::filter::take_last_budget_exhausted();
    let decision = engine(vec![allow_all()]).evaluate(&command, &ctx()).await;
    assert!(matches!(decision, Decision::AutoExec), "{decision:?}");
    assert_eq!(crate::filter::take_last_budget_exhausted(), Some(false));
}

/// Plain words up to the length limit, all different, stay within it.
#[tokio::test]
async fn test_many_plain_operands_stay_within_the_limit() {
    let mut command = String::from("python3 deploy.py");
    for i in 0.. {
        let word = format!(" {i:x}");
        if command.len() + word.len() > DEFAULT_MAX_COMMAND_LENGTH {
            break;
        }
        command.push_str(&word);
    }
    crate::filter::take_last_budget_exhausted();
    let decision = engine(vec![allow_all()]).evaluate(&command, &ctx()).await;
    assert!(matches!(decision, Decision::AutoExec), "{decision:?}");
    assert_eq!(crate::filter::take_last_budget_exhausted(), Some(false));
}

/// Code that only shows in a further resolved form of the call is checked
/// also when the call as written reads stdin.
#[tokio::test]
async fn test_code_from_a_resolved_form_is_kept_next_to_stdin() {
    for cmd in [
        "bash --rcfile $(x) -c 'rm -rf \"$x\"'",
        "bash --rcfile $(x) -c '~/x; rm -rf /tmp/0'",
        "bash --rcfile `x` -c 'rm -rf \"$x\"'",
    ] {
        let decision = engine(vec![allow_all(), deny_rm()])
            .evaluate(cmd, &ctx())
            .await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {decision:?}"
        );
    }
}

fn repeat_to_limit(segment: &str) -> String {
    segment.repeat((DEFAULT_MAX_COMMAND_LENGTH / segment.len()).max(1))
}

/// fish: code in an argument stays code, an operand that names stdin does
/// not turn it into a read of stdin.
#[test]
fn test_fish_table() {
    let code = |c: &str| Some(ProgramSource::Code(vec![c.to_string()]));
    assert_eq!(program_source("fish -c 'rm x'"), code("rm x"));
    assert_eq!(program_source("fish --command 'rm x'"), code("rm x"));
    assert_eq!(program_source("fish -c 'rm x' /dev/stdin"), code("rm x"));
    assert_eq!(
        program_source("fish script.fish"),
        Some(ProgramSource::Operand)
    );
}

/// Calls that run a script or code argument and read no stdin keep their
/// reading.
#[test]
fn test_ordinary_calls_keep_their_source() {
    for cmd in [
        "bash deploy.sh",
        "bash ./deploy.sh",
        "bash /opt/app/deploy.sh --verbose",
        "bash deploy.sh -s",
        "bash -e deploy.sh",
        "bash -x ./deploy.sh arg",
        "bash scripts/*.sh",
        "bash /dev/null",
        "bash /dev/fd",
        "bash /devs/stdin",
        "bash ~/deploy.sh",
        "bash ~/bin/x.sh",
        "bash ~/stdin.sh",
        "bash ~/0/backup.sh",
        "bash ~/fd/notes",
        "source ~/.bashrc",
        "python3 -m http.server.x",
        "bash dev/stdin",
        "bash x/../dev/stdin",
        "bash /proc/self/status",
        "bash /proc/self/root/etc/passwd",
        "bash x.sh *",
        "source -- ./env.sh",
        "fish script.fish",
        "csh script.csh",
        "perl script.pl",
        "python3 -m http.server",
        "bash /tmp/stdin",
        "python3 deploy.py",
        "python3 -u deploy.py",
        "python3 -m http.server",
        "node app.js",
        "php index.php",
        "source ./env.sh",
        ". /etc/profile",
        "source ~/.profile",
        "bash \"$APP_DIR/deploy.sh\"",
        ". \"$NVM_DIR/nvm.sh\"",
        "source \"${APP_DIR}/env.sh\"",
        "python3 \"$DIR/main.py\"",
        "bash \"$HOME/$APP/run.sh\"",
        "bash \"$DIR/$name.sh\"",
        "bash \"$name.sh\"",
        ". \"${APP_DIR}/${name}.env\"",
        "python3 \"$DIR/${name}_$i.py\"",
        "bash '$D/deploy.sh'",
        "bash \\$D/deploy.sh",
        "bash x.sh $DIR/file",
        "bash deploy.sh $@",
        "bash **/deploy.sh",
        "bash \"$(dirname \"$0\")/deploy.sh\"",
        "bash x.sh $(date)",
        "bash -e deploy.sh {a,b}",
        "bash '{-s,x}'",
        "bash {}",
        "python3 -m pytest \"$PORT\"",
        "python3 -m venv \"$DIR\"",
        "python3 -m json.tool \"$FILE\"",
        "python3 -m pytest $ARGS",
        "python3 -m venv ~",
        "bash x.sh \"$HOME\"",
        "bash find.sh {}",
        // Behind a module, options are its arguments.
        "python3 -m pytest -i",
        "python3 -m pytest -m pdb",
        "python3 -m pytest -W \"$X\"",
        "python3 -m pytest -W $X",
        "python3 -m pytest -W /dev/std*",
        // Behind the script of a module that runs one, too.
        "python3 -m cProfile x.py $ARGS",
        "python3 -m cProfile -o \"$OUT\" x.py",
        "python3 -m trace -t x.py $ARGS",
        "python3 -m trace -g -C dir x.py -i",
    ] {
        assert_eq!(program_source(cmd), Some(ProgramSource::Operand), "{cmd}");
    }
    assert_eq!(
        program_source("python3 -u -c 'x'"),
        Some(ProgramSource::Code(vec!["x".to_string()]))
    );
}

/// At the end of a pipe, with an allow rule for everything, each of these
/// calls needs a confirmation.
#[tokio::test]
async fn test_stdin_notations_at_the_end_of_a_pipe_need_confirmation() {
    for cmd in stdin_calls() {
        let cmd = format!("echo x | {cmd}");
        let decision = engine(vec![allow_all()]).evaluate(&cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: expected Confirm, got {decision:?}"
        );
    }
}

/// A deny rule that matches the content of a here-string still bites.
#[tokio::test]
async fn test_here_string_to_stdin_notations_is_denied() {
    for shell in [
        "bash +s",
        "bash -xs",
        "bash //dev/stdin",
        "bash /dev/./stdin",
        "bash /dev/std*",
        "bash /dev/fd/[0-9]",
        "bash ~/stdin",
        "source ~root/fd/0",
        "source /dev//stdin",
        ". /proc/self/fd/../fd/0",
        // Code in an argument next to a read from stdin.
        "bash +s -c 'ls'",
        "bash --rcfile //dev/stdin -c 'ls'",
        // The same through an expansion that can become several words.
        "bash --rcfile $D/rc -c ls",
        // The other notations of the table above.
        "bash ~",
        "bash \"$HOME\"",
        "bash {'}',x}",
        "bash /dev/st[d']']in",
        "bash /dev/['!'s]tdin",
        "bash /dev/[s]td[i]n",
        "bash \"-$X\" deploy.sh",
        "bash --rcfile=\"$X\" deploy.sh",
        "$(x) bash --rcfile $D/rc",
        "`x` bash --rcfile $D/rc",
        "$(x) bash $D/x",
        "`x` sudo bash -e$X y",
        "$(x) env sh {a,b}",
        // A substitution can become any words, too.
        "bash dir/$(x).sh",
        "bash -e `x` deploy.sh",
        "bash '/[d@(]ev/[s)]tdin'",
        "bash '/[d{]ev/std[i..}]n'",
        "bash .*/dev/stdin",
        "bash x/.*/.*/dev/stdin",
        "$(x) bash $(y)",
        "$(x) bash $(y) deploy.sh",
        "`x` bash x`y`.sh",
        "$(x) sudo bash -e $(y) deploy.sh",
        "bash {x}.sh",
        "bash -e {x} deploy.sh",
    ] {
        let cmd = format!("{shell} <<< 'rm -rf /'");
        let decision = engine(vec![allow_all(), deny_rm()])
            .evaluate(&cmd, &ctx())
            .await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {decision:?}"
        );
    }
}

/// Code in an argument is still checked when the call also reads stdin.
#[tokio::test]
async fn test_code_argument_with_stdin_is_checked_and_confirmed() {
    for cmd in [
        "python3 -i -c 'rm -rf /'",
        "node -i -e 'rm -rf /'",
        "bash +s -c 'rm -rf /'",
        // A command the interpreter code starts.
        "python3 -i -c 'import os; os.system(\"rm -rf /\")'",
        "node -i -e 'require(\"child_process\").execSync(\"rm -rf /\")'",
    ] {
        let decision = engine(vec![allow_all(), deny_rm()])
            .evaluate(cmd, &ctx())
            .await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {decision:?}"
        );
    }
    for cmd in [
        "python3 -i -c 'print(1)'",
        "node -i -e '1'",
        "bash +s -c 'ls'",
    ] {
        let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: expected Confirm, got {decision:?}"
        );
    }
}

/// A here-string does not hide code that only shows in a further resolved
/// form of the call.
#[tokio::test]
async fn test_resolved_form_code_is_checked_next_to_a_here_string() {
    for cmd in [
        "bash -s $(x) -c 'rm -rf \"$x\"' <<< ls",
        "bash -s $(x) -c 'eval \"rm -rf /tmp/a\"' <<< ls",
        "bash -s $(x) -c 'bash -c \"rm -rf /tmp/a\"' <<< ls",
    ] {
        let decision = engine(vec![allow_all(), deny_rm()])
            .evaluate(cmd, &ctx())
            .await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {decision:?}"
        );
    }
}

/// A shell that is read in two ways keeps the code of a resolved form when
/// the two readings disagree, and reads a here-string when one of them reads
/// stdin and the other a script.
#[tokio::test]
async fn test_two_readings_keep_code_and_here_string() {
    for cmd in [
        // The call as written gives no code, a resolved form does.
        "sh +o $(x) -c 'rm -rf \"$x\"'",
        "sh +o $(x) -c 'eval \"rm -rf /tmp/a\"'",
        // One reading takes stdin, the other a script.
        "sh -oerrexit -s ls <<< 'rm -rf /'",
    ] {
        let decision = engine(vec![allow_all(), deny_rm()])
            .evaluate(cmd, &ctx())
            .await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {decision:?}"
        );
    }
}

/// The code of a call that also reads stdin is found in the pieces of an
/// over-long command and by the risk rating, too.
#[tokio::test]
async fn test_code_with_stdin_in_over_long_text_and_risk_rating() {
    let call = "bash +s -c 'rm -rf /'";
    let long = format!("{call}; echo {}", "a".repeat(DEFAULT_MAX_COMMAND_LENGTH));
    let decision = engine(vec![allow_all(), deny_rm()])
        .evaluate(&long, &ctx())
        .await;
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
    let risk = crate::risk::RuleBasedRiskClassifier.classify("bash +s -c 'reboot'");
    assert_eq!(risk.server_risk, crate::risk::RiskLevel::Red);
}

/// Ordinary script calls keep their decision under an allow rule.
#[tokio::test]
async fn test_ordinary_script_calls_keep_their_decision() {
    for cmd in [
        "bash deploy.sh",
        "bash ./deploy.sh --verbose",
        "bash /opt/app/deploy.sh -s",
        "bash -e deploy.sh",
        "python3 deploy.py",
        "python3 -u deploy.py -i",
        "bash \"$APP_DIR/deploy.sh\"",
        ". \"$NVM_DIR/nvm.sh\"",
        "source \"${APP_DIR}/env.sh\"",
        "python3 \"$DIR/main.py\"",
        "bash \"$HOME/$APP/run.sh\"",
        "bash \"$DIR/$name.sh\"",
        "bash x.sh $DIR/file",
        "python3 -m pytest \"$PORT\"",
        "python3 -m venv \"$DIR\"",
        "python3 -m json.tool \"$FILE\"",
        "python3 -m pytest $ARGS",
        "python3 -m venv ~",
        "bash x.sh \"$HOME\"",
        "bash find.sh {}",
        // Behind a module, options are its arguments.
        "python3 -m pytest -i",
        "python3 -m pytest -m pdb",
        "python3 -m pytest -W \"$X\"",
        "python3 -m pytest -W $X",
        "python3 -m pytest -W /dev/std*",
        // Behind the script of a module that runs one, too.
        "python3 -m cProfile x.py $ARGS",
        "python3 -m cProfile -o \"$OUT\" x.py",
        "python3 -m trace -t x.py $ARGS",
        "python3 -m trace -g -C dir x.py -i",
    ] {
        let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::AutoExec),
            "{cmd:?} is a script call and keeps its own decision, got {decision:?}"
        );
    }
}

/// Behind a Python module, what asked or was denied as an option still does.
#[tokio::test]
async fn test_words_behind_a_module_keep_their_earlier_decision() {
    for cmd in [
        "python3 -m pytest --bind $H",
        "python3 -m pytest -c 'print(1)'",
        "python3 -m json.tool -",
        "python3 -m pytest -W /dev/stdin",
    ] {
        let decision = engine(vec![allow_all()]).evaluate(cmd, &ctx()).await;
        assert!(
            matches!(decision, Decision::Confirm { .. }),
            "{cmd:?}: expected Confirm, got {decision:?}"
        );
    }
    let cmd = "python3 -m pytest -c 'import os; os.system(\"rm -rf /\")'";
    let decision = engine(vec![allow_all(), deny_rm()])
        .evaluate(cmd, &ctx())
        .await;
    assert!(matches!(decision, Decision::Deny { .. }), "{decision:?}");
}

/// The reason for a confirmation says that stdin is read only when it is.
#[tokio::test]
async fn test_reason_mentions_stdin_only_when_it_is_read() {
    let reason = |cmd: &'static str| async move {
        match engine(vec![allow_all()]).evaluate(cmd, &ctx()).await {
            Decision::Confirm { reason, .. } => reason,
            other => panic!("{cmd:?}: expected Confirm, got {other:?}"),
        }
    };
    assert!(reason("python3 -i -c 'print(1)'")
        .await
        .contains("Standardeingabe"));
    assert!(!reason("python3 -c 'print(1)'")
        .await
        .contains("Standardeingabe"));
}

/// Text the parser does not split is evaluated like a segment as a whole, so
/// a here-string takes no check away: the commands other programs run, and
/// the rules and the hard blacklist on every resolved form.
#[tokio::test]
async fn test_here_string_keeps_every_check_of_the_whole_text() {
    for cmd in [
        "bash $(x) -x rm -rf / <<< x",
        "flock /tmp/l zsh $X -c 'rm -rf /' <<< ls",
        "flock /tmp/l sh $X -c 'eval \"rm x\"' <<< ls",
        "sudo -p $(x) sh -m $M -c 'rm -rf /' <<< x",
        "sudo -D $(x) . -- $D/x -c 'watch rm x' <<< x",
    ] {
        // The first call is denied only by a rule on its resolved form.
        let deny_trace = rule("deny-trace", "bash -x*", RuleAction::Deny, 0);
        let decision = engine(vec![allow_all(), deny_rm(), deny_trace])
            .evaluate(cmd, &ctx())
            .await;
        assert!(
            matches!(decision, Decision::Deny { .. }),
            "{cmd:?}: expected Deny, got {decision:?}"
        );
    }
}

/// Code that the trace of unsplit text holds already is not evaluated a
/// second time for the whole text: that would double the work at every
/// nesting level.
#[tokio::test]
async fn test_whole_text_does_not_evaluate_checked_code_again() {
    let deny_bash = rule("deny-bash", "bash *", RuleAction::Deny, 0);
    let trace = engine(vec![allow_all(), deny_bash])
        .evaluate_explained("bash -c 'ls -l'", &ctx())
        .await;
    let whole = trace
        .sub_command_traces
        .iter()
        .find(|sub| sub.segment_index == Some(0))
        .expect("the denied whole text is in the trace");
    assert!(whole.sub_command_traces.is_empty(), "{whole:#?}");
}
