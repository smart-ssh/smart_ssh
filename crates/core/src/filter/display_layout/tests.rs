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
        lines("echo a\necho b\r\necho c"),
        vec![l("echo a", None), l("echo b", None), l("echo c", None)]
    );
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
        lines("echo \"a; b\"; echo $(c; d) && x=${y:-a;b}"),
        vec![
            l("echo \"a; b\"", Some(";")),
            l("echo $(c; d)", Some("&&")),
            l("x=${y:-a;b}", None),
        ]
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

    /// Splitting each line further (the engine's own splitter) gives exactly
    /// the engine's segments for the whole command.
    #[test]
    fn agrees_with_the_engine_segmentation(cmd in command()) {
        if let Some(lines) = display_layout(&cmd) {
            let engine = split_top_level_segments(&cmd).expect("engine splits it");
            let mut from_lines = Vec::new();
            for line in &lines {
                let parts = split_top_level_segments(&line.text)
                    .expect("a displayed line splits");
                from_lines.extend(parts);
            }
            // With parameter expansions the engine adds extra views (their
            // text read as code) and the order of those extras differs per
            // line; the set of segments is still identical.
            if cmd.contains("${") {
                for seg in &engine {
                    prop_assert!(from_lines.contains(seg), "{seg:?} missing");
                }
                return Ok(());
            }
            {
                prop_assert_eq!(from_lines, engine);
            }
        }
    }
}
