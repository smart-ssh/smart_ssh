use proptest::prelude::*;

use super::*;
use crate::filter::split_top_level_segments;

fn lines(cmd: &str) -> Vec<(String, Option<String>)> {
    display_layout(cmd)
        .unwrap_or_else(|| panic!("expected a layout for {cmd:?}"))
        .into_iter()
        .map(|l| (l.text, l.operator))
        .collect()
}

fn l(text: &str, op: Option<&str>) -> (String, Option<String>) {
    (text.to_string(), op.map(str::to_string))
}

#[test]
fn splits_at_all_top_level_operators() {
    assert_eq!(
        lines("echo a; echo b && rm -f x || true"),
        vec![
            l("echo a", Some(";")),
            l("echo b", Some("&&")),
            l("rm -f x", Some("||")),
            l("true", None),
        ]
    );
}

#[test]
fn pipeline_stays_on_one_line() {
    assert_eq!(
        lines("cat f | grep x | wc -l; ls"),
        vec![l("cat f | grep x | wc -l", Some(";")), l("ls", None)]
    );
    assert_eq!(
        lines("a |& b; c"),
        vec![l("a |& b", Some(";")), l("c", None)]
    );
}

#[test]
fn newline_has_no_operator() {
    assert_eq!(
        lines("echo a\necho b\necho c"),
        vec![l("echo a", None), l("echo b", None), l("echo c", None)]
    );
    // A carriage return is shown visibly, so the command is not reformatted.
    assert_eq!(display_layout("echo a\necho b\r\necho c"), None);
    assert_eq!(
        lines("echo a;\necho b"),
        vec![l("echo a", Some(";")), l("echo b", None)]
    );
}

#[test]
fn background_and_redirections() {
    assert_eq!(
        lines("sleep 1 & ls"),
        vec![l("sleep 1", Some("&")), l("ls", None)]
    );
    assert_eq!(
        lines("cmd 2>&1; ls"),
        vec![l("cmd 2>&1", Some(";")), l("ls", None)]
    );
    assert_eq!(
        lines("cmd &>/dev/null && ls"),
        vec![l("cmd &>/dev/null", Some("&&")), l("ls", None)]
    );
    assert_eq!(
        lines("echo a; echo b;"),
        vec![l("echo a", Some(";")), l("echo b", Some(";"))]
    );
}

#[test]
fn never_splits_inside_quotes_or_substitutions() {
    for cmd in [
        "echo \"a; b\"",
        "echo 'a; b'",
        "echo $(a; b)",
        "echo `a; b`",
        "x=${y:-a;b}",
        "echo <(a; b)",
    ] {
        assert_eq!(display_layout(cmd), None, "{cmd}");
    }
    assert_eq!(
        lines("echo \"a; b\"; echo $(c; d) && x=${y}"),
        vec![
            l("echo \"a; b\"", Some(";")),
            l("echo $(c; d)", Some("&&")),
            l("x=${y}", None),
        ]
    );
    // A default-value expansion makes the command opaque: shown as typed.
    assert_eq!(
        display_layout("echo \"a; b\"; echo $(c; d) && x=${y:-a;b}"),
        None
    );
}

#[test]
fn not_displayable_cases_return_none() {
    for cmd in [
        "",
        "   ",
        "echo a",
        "cat f | grep x",
        "cat <<EOF\na; b\nEOF",
        "bash -c \"a; b\"",
        "echo \"a; b",
        "echo a;\x07 echo b",
        r"a\; b",
        "a; \\\nb",
        "a # c; b",
        "a; # c\nb",
        "a;; b",
        "; a; b",
        "a && b &&",
        "a && && b",
        "x=${a;rm;}; b",
        // Writing `&>`/`&>>`/`>&` redirections are not a background `&`.
        "echo k &>>/root/.ssh/authorized_keys; ls",
        "echo k &>f; ls",
        "ls >&file; ls",
        "ls; echo k >&file",
        "cat <&3; ls",
        "cat 0<&3; ls",
        "exec 3<&-; ls",
        // Shells read the words behind the target differently.
        "ls &>/dev/null rm x; pwd",
    ] {
        assert_eq!(display_layout(cmd), None, "{cmd:?}");
    }
}

#[test]
fn surrounding_whitespace_is_trimmed() {
    assert_eq!(
        lines("  a   ;\t b  \n"),
        vec![l("a", Some(";")), l("b", None)]
    );
}

// --- Properties ------------------------------------------------------------

fn token() -> impl Strategy<Value = String> {
    proptest::sample::select(vec![
        "ls",
        "echo",
        "a",
        "-l",
        "x=1",
        "\"a; b\"",
        "'c && d'",
        "$(e; f)",
        "`g; h`",
        "${y:-a;b}",
        "2>&1",
        "&>/dev/null",
        "|",
        "|&",
        ";",
        "&&",
        "||",
        "&",
        "\n",
        "\\",
        "#",
        "<<",
        "(",
        ")",
        "\"",
        "'",
        ">",
        "bash -c",
    ])
    .prop_map(str::to_string)
}

fn command() -> impl Strategy<Value = String> {
    proptest::collection::vec(
        (token(), proptest::sample::select(vec!["", " ", "  ", "\t"])),
        0..14,
    )
    .prop_map(|parts| {
        parts
            .into_iter()
            .map(|(t, ws)| format!("{t}{ws}"))
            .collect::<String>()
    })
}

/// A command built from a small pool of segments (always including one with
/// `${...}`), joined by `;`, `&&` or a newline, in which at least one
/// segment occurs twice. The token generator draws tokens independently, so
/// it rarely yields a `${...}` command that repeats a top-level segment.
fn repeated_segments_command() -> impl Strategy<Value = String> {
    let segment = proptest::sample::select(vec![
        "ls",
        "rm x",
        "echo a | wc",
        "${y:-a;b}",
        "echo ${z}",
        "\"a; b\"",
    ]);
    let separator = proptest::sample::select(vec![";", " ; ", "&&", " && ", "\n", ";\n"]);
    (
        proptest::collection::vec(segment, 1..4),
        proptest::sample::select(vec!["${y:-a;b}", "echo ${z}"]),
        any::<proptest::sample::Index>(),
        any::<proptest::sample::Index>(),
        proptest::collection::vec(separator, 6),
    )
        .prop_map(|(mut segs, expansion, repeat, at, seps)| {
            segs.push(expansion);
            let dup = segs[repeat.index(segs.len())];
            segs.insert(at.index(segs.len() + 1), dup);
            let mut out = String::new();
            for (i, seg) in segs.iter().enumerate() {
                if i > 0 {
                    out.push_str(seps[i - 1]);
                }
                out.push_str(seg);
            }
            out
        })
}

/// Token soup half the time, repeated top-level segments the other half.
fn generated_command() -> impl Strategy<Value = String> {
    prop_oneof![command(), repeated_segments_command()]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// Every line is a contiguous slice of the original; between two lines
    /// there are only the previous operator (or a line break) and
    /// whitespace, so the original can be rebuilt.
    #[test]
    fn round_trips_to_the_original(cmd in command()) {
        if let Some(ranges) = layout_ranges(&cmd) {
            let chars: Vec<char> = cmd.trim().chars().collect();
            let mut rebuilt = String::new();
            let mut pos = 0usize;
            for r in &ranges {
                prop_assert!(r.start >= pos && r.end > r.start);
                let gap: String = chars[pos..r.start].iter().collect();
                if pos == 0 {
                    prop_assert!(gap.trim().is_empty());
                }
                rebuilt.push_str(&gap);
                rebuilt.extend(&chars[r.start..r.end]);
                pos = r.end;
                let _ = r.operator;
            }
            let tail: String = chars[pos..].iter().collect();
            rebuilt.push_str(&tail);
            prop_assert_eq!(&rebuilt, cmd.trim());

            // Gaps hold exactly the operator + whitespace/newlines.
            let mut pos = 0usize;
            for r in &ranges {
                let gap: String = chars[pos..r.start].iter().collect();
                let ws_only = |s: &str| s.chars().all(char::is_whitespace);
                if pos != 0 {
                    // `pos` is the end of the previous line.
                    let prev = &ranges[ranges.iter().position(|x| x.start == r.start).unwrap() - 1];
                    let op = prev.operator.unwrap_or("");
                    let rest = gap.trim_start_matches(|c: char| c.is_whitespace() && c != '\n' && c != '\r');
                    if op.is_empty() {
                        prop_assert!(ws_only(&gap) && gap.contains(['\n', '\r']));
                    } else {
                        prop_assert!(rest.starts_with(op), "{gap:?} {op:?}");
                        prop_assert!(ws_only(&rest[op.len()..]));
                    }
                }
                pos = r.end;
            }
            let tail: String = chars[pos..].iter().collect();
            let last_op = ranges.last().unwrap().operator.unwrap_or("");
            let tail_t = tail.trim_start();
            prop_assert!(tail_t.starts_with(last_op) && tail_t[last_op.len()..].trim().is_empty());
        }
    }

    /// Splitting each line only at its top-level `|` (`|&` is one pipe
    /// operator) gives exactly the engine's segments for the whole command,
    /// so the display neither under- nor over-splits.
    #[test]
    fn agrees_with_the_engine_segmentation(cmd in generated_command()) {
        if let Some(lines) = display_layout(&cmd) {
            let engine = split_top_level_segments(&cmd).expect("engine splits it");
            let mut from_lines = Vec::new();
            for line in &lines {
                from_lines.extend(split_at_top_level_pipes(&line.text));
            }
            if cmd.contains("${") {
                // Parameter expansions add extra views (their text read as
                // code) to the engine's list, which the display does not
                // show. Every other segment, in each comment mode, must be
                // displayed, and the display may show nothing the engine
                // does not know.
                if let Err(why) = display_agrees_with_engine(&cmd, &engine, &from_lines) {
                    prop_assert!(false, "{}", why);
                }
                return Ok(());
            }
            prop_assert_eq!(from_lines, engine);
        }
    }
}

/// The top-level segments of `cmd`, one list per comment mode that lexes,
/// without the extra views that read a parameter expansion's text as code.
fn top_level_segments(cmd: &str) -> Vec<Vec<String>> {
    use crate::filter::shell_lexer::{lex, scan_top_level_segments, CommentMode};
    [CommentMode::Strip, CommentMode::AsCode]
        .into_iter()
        .filter_map(|mode| lex(cmd, mode))
        .map(|lexed| scan_top_level_segments(&lexed, &lexed.top_level))
        .collect()
}

/// Count-based check for a `${...}` command: the display pieces match
/// engine segments one to one (nothing shown that the engine lacks or
/// that is repeated), and in each comment mode every top-level segment
/// is displayed, once per occurrence.
fn display_agrees_with_engine(
    cmd: &str,
    engine: &[String],
    from_lines: &[String],
) -> Result<(), String> {
    let mut rest = from_lines.to_vec();
    for seg in engine {
        if let Some(i) = rest.iter().position(|p| p == seg) {
            rest.remove(i);
        }
    }
    if !rest.is_empty() {
        return Err(format!("{cmd:?}: display pieces not in engine: {rest:?}"));
    }
    for mode_segments in top_level_segments(cmd) {
        let mut shown = from_lines.to_vec();
        for seg in mode_segments {
            match shown.iter().position(|p| *p == seg) {
                Some(i) => {
                    shown.remove(i);
                }
                None => {
                    return Err(format!(
                        "{cmd:?}: top-level segment {seg:?} is not displayed: {from_lines:?}"
                    ))
                }
            }
        }
    }
    Ok(())
}

/// Splits a displayed line at its top-level `|` / `|&` only.
fn split_at_top_level_pipes(line: &str) -> Vec<String> {
    let lexed =
        crate::filter::shell_lexer::lex(line, crate::filter::shell_lexer::CommentMode::Strip)
            .expect("a displayed line lexes");
    let chars: Vec<char> = line.chars().collect();
    assert_eq!(lexed.top_level.len(), chars.len());
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        if lexed.top_level[i] && chars[i] == '|' {
            assert!(
                chars.get(i + 1) != Some(&'|') || !lexed.top_level[i + 1],
                "a displayed line holds a top-level `||`: {line:?}"
            );
            // `|&>/dev/null` is a pipe followed by the redirection
            // `&>/dev/null`; otherwise `|&` is one pipe operator (the engine's
            // `non_writing_redirection_len` rule).
            let len = if chars.get(i + 1) == Some(&'&')
                && !(chars.get(i + 2) == Some(&'>')
                    && crate::filter::parser::non_writing_redirection_len(&chars, i + 2).is_some())
            {
                2
            } else {
                1
            };
            out.push(
                chars[start..i]
                    .iter()
                    .collect::<String>()
                    .trim()
                    .to_string(),
            );
            i += len;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push(chars[start..].iter().collect::<String>().trim().to_string());
    // Like the engine, empty pieces (`(| x`) are not segments.
    out.retain(|p| !p.is_empty());
    out
}

#[test]
fn pipe_ampersand_before_redirection_agrees_with_the_engine() {
    for cmd in ["|&>;ls", "ls;|&>", "ls |&>/dev/null; ls |&>f", "ls||&ls"] {
        if let Some(lines) = display_layout(cmd) {
            let engine = split_top_level_segments(cmd).expect("engine splits it");
            let from_lines: Vec<String> = lines
                .iter()
                .flat_map(|l| split_at_top_level_pipes(&l.text))
                .collect();
            assert_eq!(from_lines, engine, "{cmd:?}");
        }
    }
}

#[test]
fn double_pipe_then_ampersand_is_not_displayed() {
    // The engine reads `||` then a background `&`: an empty command between.
    assert_eq!(display_layout("ls||&ls"), None);
}

#[test]
fn opaque_encodings_are_not_displayed() {
    // Trimming a line would hide the non-breaking space / bidi character.
    for cmd in [
        "rm -rf /tmp/x\u{00A0}; ls",
        "ls;\u{00A0}rm -rf /tmp/x",
        "ls \u{202E}; echo a",
        "echo \u{200B}a; echo b",
        "echo $'\\x72m'; ls",
    ] {
        assert_eq!(display_layout(cmd), None, "{cmd:?}");
    }
    assert!(display_layout("rm -rf /tmp/x; ls").is_some());
}

/// A `${...}` command: every top-level segment is displayed. A display that
/// drops one (also one containing a `${...}` or repeated inside one) fails.
#[test]
fn parameter_expansion_commands_keep_every_top_level_segment() {
    fn shown(cmd: &str) -> Vec<String> {
        display_layout(cmd)
            .expect("layout")
            .iter()
            .flat_map(|l| split_at_top_level_pipes(&l.text))
            .collect()
    }
    for cmd in [
        "x=${a}&&ls",
        "x=${a:-b;c}; ls | wc",
        "echo ${a} || rm x; ${b}",
        "ls; rm -rf ${d}/x",
        "x=${a:-ls}&&ls",
        "x=${y:-a;b}; ls; a",
        "x=${a}; rm x; rm x",
    ] {
        // An expansion other than `${name}` makes the command opaque; it is
        // shown as typed, so no segment can be dropped.
        if display_layout(cmd).is_none() {
            assert!(
                crate::filter::parser::opaque_encoding_reason(cmd).is_some(),
                "{cmd:?}"
            );
            continue;
        }
        let engine = split_top_level_segments(cmd).expect("engine splits it");
        if let Err(why) = display_agrees_with_engine(cmd, &engine, &shown(cmd)) {
            panic!("{why}");
        }
    }
    // A display that drops a segment, drops one of two identical segments,
    // or repeats a piece is rejected.
    let strs = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    for (cmd, display) in [
        ("ls; rm -rf ${d}/x", strs(&["ls"])),
        ("x=${a:-ls}&&ls", strs(&["x=${a:-ls}"])),
        ("x=${a}; rm x; rm x", strs(&["x=${a}", "rm x"])),
        ("ls;${y:-a;b}", strs(&["ls", "${y:-a;b}", "ls"])),
    ] {
        let engine = split_top_level_segments(cmd).expect("engine splits it");
        assert!(
            display_agrees_with_engine(cmd, &engine, &display).is_err(),
            "{cmd:?}: {display:?} was accepted"
        );
    }
}
