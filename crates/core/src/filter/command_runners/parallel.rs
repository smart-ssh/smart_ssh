//! GNU `parallel`: the command line it builds from its command and its
//! arguments.

use super::{languages, program_name, walk, Found, Words, READS_STDIN, UNSURE_OPTIONS};
use crate::filter::wrapper_options::OptionTable;

const PARALLEL_OPTIONS: OptionTable = OptionTable {
    short_value: "aCdEIjJLnNPsS",
    short_optional: "ilD",
    short_flags: "0hkmpqrtuvVxX",
    long: &[
        ("arg-file", true),
        ("arg-file-sep", true),
        ("arg-sep", true),
        ("basefile", true),
        ("bf", true),
        ("bar", false),
        ("bg", false),
        ("block", true),
        ("block-size", true),
        ("cat", false),
        ("colsep", true),
        ("compress", false),
        ("ctagstring", true),
        ("delay", true),
        ("delimiter", true),
        ("dry-run", false),
        ("env", true),
        ("eof", true),
        ("eta", false),
        ("fg", false),
        ("fifo", false),
        ("group", false),
        ("halt", true),
        ("halt-on-error", true),
        ("header", true),
        ("help", false),
        ("jobs", true),
        ("joblog", true),
        ("keep-order", false),
        ("line-buffer", false),
        ("linebuffer", false),
        ("load", true),
        ("max-args", true),
        ("max-chars", true),
        ("max-lines", true),
        ("max-procs", true),
        ("max-replace-args", true),
        ("memfree", true),
        ("memsuspend", true),
        ("nice", true),
        ("no-run-if-empty", false),
        ("null", false),
        ("pipe", false),
        ("pipe-part", false),
        ("pipepart", false),
        ("plus", false),
        ("progress", false),
        ("quote", false),
        ("recend", true),
        ("recstart", true),
        ("replace", true),
        ("res", true),
        ("results", true),
        ("resume", false),
        ("resume-failed", false),
        ("retries", true),
        ("return", true),
        ("round-robin", false),
        ("shuf", false),
        ("silent", false),
        ("sshdelay", true),
        ("sshlogin", true),
        ("sshloginfile", true),
        ("slf", true),
        ("tag", false),
        ("tagstring", true),
        ("tee", false),
        ("timeout", true),
        ("tmpdir", true),
        ("tempdir", true),
        ("transferfile", true),
        ("tf", true),
        ("trim", true),
        ("ungroup", false),
        ("verbose", false),
        ("version", false),
        ("will-cite", false),
        ("wd", true),
        ("workdir", true),
        ("xapply", false),
        ("link", false),
    ],
};

/// `parallel [options] [command] ::: args… [::: args…]`.
///
/// With a command, each job runs it in a shell with its arguments in place
/// of the replacement strings (`{}`, `{1}`, `{.}`, or the string of `-I`),
/// or appended. Without a command, each argument is a command (with the
/// arguments of further groups appended, so that case needs `Confirm`).
/// Arguments from a file (`::::`, `-a`) or stdin cannot be read; `{= … =}`
/// is Perl code.
pub(super) fn parallel(words: &Words, found: &mut Found) {
    let walked = walk(words, 1, usize::MAX, &PARALLEL_OPTIONS, false);
    found.unsure_if(walked.unknown);
    let arg_sep = walked.values(&["arg-sep"]).last().unwrap_or(":::");
    let file_sep = walked.values(&["arg-file-sep"]).last().unwrap_or("::::");
    let separator = |word: &str| {
        let word = word.strip_suffix('+').unwrap_or(word);
        if word == arg_sep {
            Some(true)
        } else if word == file_sep {
            Some(false)
        } else {
            None
        }
    };
    let len = words.len();
    let first_group = (walked.end..len)
        .find(|&i| separator(words.text(i)).is_some())
        .unwrap_or(len);
    let template = words.joined(walked.end, first_group);
    let mut groups: Vec<Vec<&str>> = Vec::new();
    let mut from_file = walked.has(&["a", "arg-file"]) || first_group == len;
    let mut literal = true;
    // `:::+` pairs a group with the one before; `:::` combines them.
    let mut linked = walked.has(&["link", "xapply"]);
    for i in first_group..len {
        match separator(words.text(i)) {
            Some(true) => {
                linked |= !groups.is_empty() && words.text(i).ends_with('+');
                groups.push(Vec::new());
                literal = true;
            }
            Some(false) => {
                from_file = true;
                literal = false;
            }
            None if literal => groups
                .last_mut()
                .into_iter()
                .for_each(|g| g.push(words.text(i))),
            None => {}
        }
    }
    if template.contains("{=") {
        found.unsure(UNSURE_OPTIONS);
        languages::embedded_commands(&template)
            .into_iter()
            .for_each(|code| found.code(code));
    }
    if template.is_empty() {
        if from_file {
            found.unsure(READS_STDIN);
        }
        let Some((first, rest)) = groups.split_first() else {
            return;
        };
        let rest: Vec<&str> = rest.iter().flatten().copied().collect();
        if !rest.is_empty() {
            found.unsure(UNSURE_OPTIONS);
        }
        first.iter().for_each(|arg| found.code(*arg));
        rest.iter().for_each(|arg| found.code(*arg));
        if let Some(arg) = first.first().filter(|_| !rest.is_empty()) {
            found.code(format!("{arg} {}", rest.join(" ")));
        }
        return;
    }
    let custom: Vec<&str> = walked
        .values(&["I", "replace"])
        .filter(|marker| !marker.is_empty())
        .collect();
    if from_file && custom.iter().chain(&["{"]).any(|m| template.starts_with(m)) {
        found.unsure(READS_STDIN);
    }
    // Each job runs on its own line, with every replacement string filled
    // in: one line per job, as long as they stay within a bound of the
    // call's length. Lines that hold another `parallel` call are not
    // multiplied, or nested calls would multiply the work at every level;
    // options that put several arguments or columns into one job are not
    // read.
    let nested =
        mentions_parallel(&template) || groups.iter().flatten().any(|a| mentions_parallel(a));
    let several_per_job = walked.has(MULTI_ARGUMENT_OPTIONS);
    let budget = words.form.len() + JOB_SLACK;
    if !nested && !several_per_job {
        if let Some(jobs) = job_lines(&template, &groups, linked, &custom, budget) {
            jobs.into_iter().for_each(|job| found.code(job));
            return;
        }
    }
    // Otherwise `Confirm`, the first job in full (unless it holds another
    // `parallel` call) and each argument once: where the arguments are
    // commands (`{} …`, `sh -c`, `eval`), every further one by itself,
    // otherwise one line holds the command with all of them as data.
    found.unsure(UNSURE_OPTIONS);
    let firsts: Vec<Vec<&str>> = groups
        .iter()
        .map(|g| g.iter().take(1).copied().collect())
        .collect();
    if !nested {
        if let Some(first) = with_arguments(&template, &firsts, &custom, budget, true) {
            found.code(first);
        }
    }
    let budget = words.form.len().saturating_mul(4) + 4096;
    let commands = args_are_commands(&template, &custom);
    let groups_once = if commands { &firsts } else { &groups };
    match with_arguments(&template, groups_once, &custom, budget, false) {
        Some(code) => found.code(code),
        None => found.code(template),
    }
    if commands {
        groups
            .iter()
            .flat_map(|group| group.iter().skip(1))
            .for_each(|arg| found.code(*arg));
    }
}

/// Options that put several arguments, or columns of one, into one job.
const MULTI_ARGUMENT_OPTIONS: &[&str] = &[
    "N",
    "n",
    "max-args",
    "L",
    "l",
    "max-lines",
    "X",
    "m",
    "xargs",
    "C",
    "colsep",
    "plus",
    "max-replace-args",
    "pipe",
    "pipe-part",
    "pipepart",
];

/// Whether `text` may hold the word `parallel` in any spelling a shell
/// turns into it (quotes, backslashes, case, `$'…'` escapes), or in
/// PowerShell code, which may be encoded.
fn mentions_parallel(text: &str) -> bool {
    let lower = text.to_lowercase();
    text.contains("$'")
        || lower.contains("pwsh")
        || lower.contains("powershell")
        || text
            .chars()
            .filter(|c| !matches!(c, '\'' | '"' | '\\'))
            .collect::<String>()
            .to_lowercase()
            .contains("parallel")
}

/// How much longer than the call all its job lines together may be.
const JOB_SLACK: usize = 1024;

/// One line per job (`template` with the job's argument of each group in
/// every replacement string; every combination of the groups, or with
/// `linked` the n-th of each), or `None` if together they exceed `budget`
/// bytes.
fn job_lines(
    template: &str,
    groups: &[Vec<&str>],
    linked: bool,
    custom: &[&str],
    budget: usize,
) -> Option<Vec<String>> {
    if groups.iter().all(Vec::is_empty) {
        return Some(vec![template.to_string()]);
    }
    let mut lines = Vec::new();
    let mut total = 0usize;
    let mut index = vec![0usize; groups.len()];
    loop {
        let args: Vec<Vec<&str>> = groups
            .iter()
            .zip(&index)
            .map(|(group, &i)| group.get(i).or(group.last()).into_iter().copied().collect())
            .collect();
        let line = with_arguments(template, &args, custom, budget.checked_sub(total)?, true)?;
        total += line.len();
        lines.push(line);
        if !next_job(&mut index, groups, linked) {
            return Some(lines);
        }
    }
}

/// Moves `index` (the argument of each group) to the next job; `false`
/// after the last one.
fn next_job(index: &mut [usize], groups: &[Vec<&str>], linked: bool) -> bool {
    if linked {
        let jobs = groups.iter().map(Vec::len).max().unwrap_or(0);
        let next = index.first().map_or(jobs, |i| i + 1);
        index.iter_mut().for_each(|i| *i = next);
        return next < jobs;
    }
    for (i, group) in index.iter_mut().zip(groups).rev() {
        if *i + 1 < group.len() {
            *i += 1;
            return true;
        }
        *i = 0;
    }
    false
}

/// Whether the arguments of `template` are commands or shell code: the
/// replacement string (or the appended argument) is the command word, or
/// follows `sh -c` or `eval`.
fn args_are_commands(template: &str, custom: &[&str]) -> bool {
    const MARK: &str = "\u{1}";
    let Some(probe) = with_arguments(template, &[vec![MARK]], custom, usize::MAX, true) else {
        return false;
    };
    let words: Vec<&str> = probe.split_whitespace().collect();
    let shells = ["sh", "bash", "dash", "zsh", "ksh", "ash", "eval"];
    words.iter().enumerate().any(|(i, word)| {
        word.contains(MARK)
            && (i == 0
                || words[i - 1] == "-c"
                || words[..i]
                    .iter()
                    .any(|w| shells.contains(&program_name(w).as_str())))
    })
}

/// A replacement string in `text` (`{}`, `{.}`, `{2}`, `{2/.}`, …): where it
/// starts, its length and the argument group it stands for (`None`: all).
fn next_replacement(text: &str, custom: &[&str]) -> Option<(usize, usize, Option<usize>)> {
    let custom = custom
        .iter()
        .filter_map(|marker| text.find(marker).map(|at| (at, marker.len(), None)))
        .min_by_key(|hit| hit.0);
    let mut from = 0;
    let mut brace = None;
    while let Some(open) = text[from..].find('{').map(|at| at + from) {
        let Some(close) = text[open..].find('}').map(|at| at + open) else {
            break;
        };
        let inner = &text[open + 1..close];
        if inner.contains(char::is_whitespace) || inner.starts_with('=') {
            from = open + 1;
            continue;
        }
        let digits: String = inner.chars().take_while(char::is_ascii_digit).collect();
        let group = digits.parse::<usize>().ok().filter(|&n| n > 0);
        brace = Some((open, close + 1 - open, group));
        break;
    }
    [custom, brace]
        .into_iter()
        .flatten()
        .min_by_key(|hit| hit.0)
}

/// `template` with its replacement strings replaced by the arguments (all
/// of them, or of one group), or all arguments appended if it has none;
/// quoted as `parallel` does, unless they are the command itself. Unless
/// `every`, only the first replacement string of each group is filled and
/// later ones are left empty, so each argument is in the result once.
/// `None` if the result would exceed `budget` bytes.
fn with_arguments(
    template: &str,
    groups: &[Vec<&str>],
    custom: &[&str],
    budget: usize,
    every: bool,
) -> Option<String> {
    let is_command = custom
        .iter()
        .chain(&["{"])
        .any(|marker| template.starts_with(marker));
    let quote = |arg: &&str| {
        if is_command {
            arg.to_string()
        } else {
            shell_words::quote(arg).into_owned()
        }
    };
    let arguments = |group: Option<usize>| -> String {
        let args: Vec<String> = match group {
            Some(n) => groups.get(n - 1).into_iter().flatten().map(quote).collect(),
            None => groups.iter().flatten().map(quote).collect(),
        };
        args.join(" ")
    };
    let mut result = String::with_capacity(template.len());
    let mut rest = template;
    let mut replaced = false;
    let mut used: Vec<Option<usize>> = Vec::new();
    while let Some((at, len, group)) = next_replacement(rest, custom) {
        result.push_str(&rest[..at]);
        if every || (!used.contains(&group) && !used.contains(&None)) {
            result.push_str(&arguments(group));
            used.push(group);
        }
        rest = &rest[at + len..];
        replaced = true;
        if result.len() > budget {
            return None;
        }
    }
    result.push_str(rest);
    if !replaced && !groups.is_empty() {
        result.push(' ');
        result.push_str(&arguments(None));
    }
    (result.len() <= budget).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(template: &str, args: &[&str]) -> String {
        with_arguments(template, &[args.to_vec()], &[], 10_000, false).unwrap_or_default()
    }

    #[test]
    fn arguments_take_the_place_of_replacement_strings() {
        assert_eq!(filled("cp {} {.}.bak", &["f"]), "cp f .bak");
        assert_eq!(filled("sh -c", &["id; ls"]), "sh -c 'id; ls'");
        assert_eq!(filled("{}", &["id; ls"]), "id; ls");
        assert_eq!(filled("gzip", &["a", "b"]), "gzip a b");
        assert_eq!(
            with_arguments("XX -l", &[vec!["ls"]], &["XX"], 100, false).as_deref(),
            Some("ls -l")
        );
        let groups = [vec!["a"], vec!["b c"]];
        assert_eq!(
            with_arguments("x {2} {1}", &groups, &[], 100, false).as_deref(),
            Some("x 'b c' a")
        );
        assert_eq!(
            with_arguments("{};{};{}", &groups, &[], 100, false).as_deref(),
            Some("a b c;;")
        );
        assert_eq!(
            with_arguments(&"x".repeat(200), &groups, &[], 100, false),
            None
        );
    }

    #[test]
    fn one_line_per_job() {
        let groups = [vec!["a", "b"], vec!["x"]];
        assert_eq!(
            job_lines("cat {1} {1} {2}", &groups, false, &[], 100),
            Some(vec!["cat a a x".to_string(), "cat b b x".to_string()])
        );
        let crossed = [vec!["a", "b"], vec!["x", "y"]];
        assert_eq!(
            job_lines("{1}{2}", &crossed, false, &[], 100),
            Some(vec!["ax".into(), "ay".into(), "bx".into(), "by".into()])
        );
        assert_eq!(
            job_lines("{1}{2}", &crossed, true, &[], 100),
            Some(vec!["ax".into(), "by".into()])
        );
        assert_eq!(job_lines("cat {}", &groups, false, &[], 5), None);
        assert!(mentions_parallel("p\\a'r'\"ALLEL\""));
    }

    #[test]
    fn arguments_that_are_commands() {
        assert!(args_are_commands("{}", &[]));
        assert!(args_are_commands("XX -l", &["XX"]));
        assert!(args_are_commands("sh -c", &[]));
        assert!(args_are_commands("bash -c {}", &[]));
        assert!(args_are_commands("eval", &[]));
        assert!(!args_are_commands("gzip {}", &[]));
        assert!(!args_are_commands("echo", &[]));
    }
}
