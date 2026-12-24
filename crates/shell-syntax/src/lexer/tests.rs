//! Unit tests of the tokenizer: one block per construct.

use super::*;
use crate::token::{FlagKind, ParamOpKind, ParamPrefix, PartKind, RedirectFd, RedirectOp, Word};

fn lex(input: &str) -> Tokenized {
    Lexer::tokenize(input, DialectSet::BASH)
}

/// Short names for the kinds of the tokens, with the text of words and
/// operators.
fn shape(input: &str) -> Vec<String> {
    lex(input)
        .tokens
        .iter()
        .map(|token| {
            let text = token.span.slice(input).unwrap_or("?");
            match &token.kind {
                TokenKind::Word(_) => format!("W:{text}"),
                TokenKind::Operator(_) => format!("O:{text}"),
                TokenKind::Redirect(_) => format!("R:{text}"),
                TokenKind::Newline => "NL".to_string(),
                TokenKind::Comment => format!("C:{text}"),
                TokenKind::HereDocBody(_) => format!("H:{text:?}"),
                TokenKind::Error(reason) => format!("E:{reason:?}"),
                TokenKind::Eof => "EOF".to_string(),
            }
        })
        .collect()
}

fn words(input: &str) -> Vec<Word> {
    lex(input)
        .tokens
        .into_iter()
        .filter_map(|token| match token.kind {
            TokenKind::Word(word) => Some(word),
            _ => None,
        })
        .collect()
}

fn kinds(word: &Word) -> Vec<&PartKind> {
    word.parts.iter().map(|part| &part.kind).collect()
}

fn error_of(input: &str) -> LexError {
    match lex(input).tokens.last().map(|token| token.kind.clone()) {
        Some(TokenKind::Error(reason)) => reason,
        other => panic!("{input:?}: expected an error, got {other:?}"),
    }
}

// ---- words and their parts ---------------------------------------------------

#[test]
fn plain_words_and_blanks() {
    assert_eq!(shape("ls  -la\t/tmp"), ["W:ls", "W:-la", "W:/tmp"]);
    assert!(shape("").is_empty());
    assert!(shape("  \t ").is_empty());
}

#[test]
fn single_quoted_part() {
    let w = &words("a'b c'd")[0];
    assert_eq!(w.parts.len(), 3);
    assert_eq!(w.parts[1].kind, PartKind::SingleQuoted);
    assert_eq!(w.parts[1].span.slice("a'b c'd"), Some("'b c'"));
}

#[test]
fn double_quoted_part_holds_nested_parts() {
    let input = r#""a $x ${y} $(z) `w` \$ \n""#;
    let w = &words(input)[0];
    let PartKind::DoubleQuoted(inner) = &w.parts[0].kind else {
        panic!("not double quoted")
    };
    let inner_kinds: Vec<_> = inner.iter().map(|p| &p.kind).collect();
    assert!(matches!(inner_kinds[1], PartKind::Parameter(p) if !p.braced));
    assert!(matches!(inner_kinds[3], PartKind::Parameter(p) if p.braced));
    assert!(matches!(inner_kinds[5], PartKind::CommandSubstitution(_)));
    assert!(matches!(inner_kinds[7], PartKind::Backticks(_)));
    assert!(matches!(inner_kinds[9], PartKind::Escape));
    // `\n` is not an escape inside double quotes: the backslash is text.
    assert!(matches!(inner_kinds[10], PartKind::Literal));
}

#[test]
fn ansi_c_and_locale_quoted_parts() {
    let w = &words(r#"$'a\nb' $"x $y""#);
    assert_eq!(w[0].parts[0].kind, PartKind::AnsiCQuoted);
    assert_eq!(w[0].span.len(), 7);
    assert!(matches!(&w[1].parts[0].kind, PartKind::LocaleQuoted(inner) if inner.len() == 2));
    // Inside double quotes `$'` is text, not an ANSI-C string.
    let quoted = &words(r#""$'a'""#)[0];
    let PartKind::DoubleQuoted(inner) = &quoted.parts[0].kind else {
        panic!()
    };
    assert!(inner.iter().all(|p| p.kind == PartKind::Literal));
}

#[test]
fn backslash_escape_and_line_continuation() {
    let w = &words(r"a\ b")[0];
    assert_eq!(w.parts.len(), 3);
    let input = "echo r\\\nm -rf";
    let w = &words(input)[1];
    assert_eq!(
        kinds(w),
        [
            &PartKind::Literal,
            &PartKind::LineContinuation,
            &PartKind::Literal
        ]
    );
    assert_eq!(shape(input), ["W:echo", "W:r\\\nm", "W:-rf"]);
    assert_eq!(shape("a \\\n b"), ["W:a", "W:b"]);
}

#[test]
fn line_continuation_inside_double_quotes() {
    let input = "\"a\\\nb\"";
    let PartKind::DoubleQuoted(inner) = &words(input)[0].parts[0].kind else {
        panic!()
    };
    assert_eq!(inner[1].kind, PartKind::LineContinuation);
}

#[test]
fn simple_parameters() {
    let input = "$a1 $1 $10 $@ $# $? $$ $- $! $ $,";
    let w = words(input);
    let names: Vec<_> = w
        .iter()
        .map(|w| match &w.parts[0].kind {
            PartKind::Parameter(p) => p.name.slice(input).unwrap().to_string(),
            _ => "literal".to_string(),
        })
        .collect();
    assert_eq!(
        names,
        ["a1", "1", "1", "@", "#", "?", "$", "-", "!", "literal", "literal"]
    );
    // `$10` is `$1` followed by `0`.
    assert_eq!(w[2].parts.len(), 2);
}

#[test]
fn braced_parameter_operators() {
    let cases = [
        ("${a}", None),
        ("${a:-x}", Some(ParamOpKind::UseDefault)),
        ("${a-x}", Some(ParamOpKind::UseDefault)),
        ("${a:=x}", Some(ParamOpKind::AssignDefault)),
        ("${a:?x}", Some(ParamOpKind::ErrorIfUnset)),
        ("${a:+x}", Some(ParamOpKind::UseAlternative)),
        ("${a:1:2}", Some(ParamOpKind::Substring)),
        ("${a##x}", Some(ParamOpKind::TrimPrefix)),
        ("${a%%x}", Some(ParamOpKind::TrimSuffix)),
        ("${a//x/y}", Some(ParamOpKind::Replace)),
        ("${a^^}", Some(ParamOpKind::UpperCase)),
        ("${a,}", Some(ParamOpKind::LowerCase)),
        ("${a@Q}", Some(ParamOpKind::Transform)),
    ];
    for (input, expected) in cases {
        let PartKind::Parameter(p) = &words(input)[0].parts[0].kind else {
            panic!("{input}")
        };
        assert!(p.braced, "{input}");
        assert_eq!(p.op.map(|op| op.kind), expected, "{input}");
    }
}

#[test]
fn parameter_prefix_subscript_and_special_names() {
    let input = "${#a} ${!a} ${a[1]} ${#} ${!a*} ${a[$i]:-x}";
    let w = words(input);
    let param = |i: usize| match &w[i].parts[0].kind {
        PartKind::Parameter(p) => p.clone(),
        _ => panic!(),
    };
    assert_eq!(param(0).prefix, ParamPrefix::Length);
    assert_eq!(param(1).prefix, ParamPrefix::Indirect);
    assert!(param(2).subscript.is_some());
    assert_eq!(param(3).name.slice(input), Some("#"));
    assert_eq!(
        param(4).op.map(|op| op.kind),
        Some(ParamOpKind::PrefixNames)
    );
    assert!(matches!(
        param(5).subscript.as_ref().map(|s| &s[0].kind),
        Some(PartKind::Parameter(_))
    ));
}

#[test]
fn quotes_nest_inside_parameter_expansions() {
    // The `}` inside the inner quotes does not end the expansion.
    let input = r#"${a:-"x}y"} ${a:-'}'} ${a:-$(echo "}")} ${a:-\}}"#;
    let w = words(input);
    assert_eq!(w.len(), 4, "{w:?}");
    assert!(w.iter().all(|w| w.parts.len() == 1));
}

#[test]
fn invalid_parameter_forms_are_errors() {
    assert_eq!(error_of("echo ${a;rm;}"), LexError::InvalidParameter);
    assert_eq!(error_of("${a|b}"), LexError::InvalidParameter);
    assert_eq!(error_of("${}"), LexError::InvalidParameter);
    assert_eq!(error_of("${a"), LexError::InvalidParameter);
}

#[test]
fn command_substitution_holds_its_tokens() {
    let input = "echo $(ls -l; pwd)x";
    let w = words(input);
    let PartKind::CommandSubstitution(tokens) = &w[1].parts[0].kind else {
        panic!()
    };
    let inner: Vec<_> = tokens
        .iter()
        .map(|t| t.span.slice(input).unwrap())
        .collect();
    assert_eq!(inner, ["ls", "-l", ";", "pwd"]);
    assert_eq!(w[1].parts[0].span.slice(input), Some("$(ls -l; pwd)"));
    assert_eq!(w[1].parts[1].span.slice(input), Some("x"));
}

#[test]
fn nested_quotes_inside_command_substitution() {
    let input = r#"echo $(echo ")" ')' \) # ) 
)"#;
    let w = words(input);
    assert_eq!(w.len(), 2);
    assert_eq!(w[1].span.end, input.len());
}

#[test]
fn a_case_statement_inside_command_substitution_is_refused() {
    // Compound commands in a nested list are refused until the parser reads
    // them (ADR 0179); the `)` of a pattern would end the list otherwise.
    for input in [
        "echo $(case x in a) echo 1;; b|c) echo 2;; esac) done",
        "echo $(case x in a) echo 1 ; esac) done",
        "echo $(case x in a) (ls) ;; b) case y in c) :;; esac ;; esac) z",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
}

#[test]
fn process_substitution_inside_a_word_stays_in_the_word() {
    let input = "diff <(a) >(b)";
    let w = words(input);
    assert!(matches!(
        &w[1].parts[0].kind,
        PartKind::ProcessSubstitution { input: true, .. }
    ));
    assert!(matches!(
        &w[2].parts[0].kind,
        PartKind::ProcessSubstitution { input: false, .. }
    ));
    // bash: `echo a<(true)` is one word (`a/dev/fd/63`).
    assert_eq!(shape("a<(b)"), ["W:a<(b)"]);
    assert_eq!(shape("2>(b)"), ["W:2>(b)"]);
    assert_eq!(shape("a >(b)c"), ["W:a", "W:>(b)c"]);
}

#[test]
fn backticks_with_and_without_escape() {
    let input = "echo `ls a` `ls \\`x\\``";
    let w = words(input);
    assert!(matches!(
        &w[1].parts[0].kind,
        PartKind::Backticks(tokens) if tokens.len() == 2
    ));
    assert_eq!(w.len(), 2);
}

#[test]
fn backticks_with_a_backslash_are_an_error_in_every_context() {
    for input in [
        "echo `ls \\`x\\``",
        "echo \"`ls \\`x\\``\"",
        "echo $(echo `ls \\`x\\``)",
        "echo $(( `echo \\`1\\`` ))",
        "echo ${a:-`ls \\`x\\``}",
        "cat <<E\n`ls \\`x\\``\nE\n",
        "echo `echo \\$HOME`",
    ] {
        assert_eq!(error_of(input), LexError::EscapedBackticks, "{input:?}");
    }
    assert!(LexError::EscapedBackticks.is_refusal());
}

#[test]
fn arithmetic_expansions() {
    let input = "echo $((1 + (2*3))) $(( $n + 1 ))";
    let w = words(input);
    assert!(matches!(&w[1].parts[0].kind, PartKind::Arithmetic(_)));
    let PartKind::Arithmetic(inner) = &w[2].parts[0].kind else {
        panic!()
    };
    assert!(inner
        .iter()
        .any(|p| matches!(p.kind, PartKind::Parameter(_))));
    // The value of a substitution in it is evaluated again, and can hold a
    // subscript with a command: refused (ADR 0184).
    for input in [
        "echo $(( $(echo 1) ))",
        "echo $[ $(echo 1) ]",
        "echo $(( ${x:-1} ))",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
}

#[test]
fn double_paren_that_is_not_arithmetic_is_refused() {
    for input in ["echo $((echo a) ; (echo b))", "echo $((a) b)"] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
}

#[test]
fn tilde_glob_and_brace_parts() {
    let w = words("~ ~user/x ~\"a\" a*b? [a] {a,b}c");
    assert_eq!(w[0].parts[0].kind, PartKind::Tilde);
    assert_eq!(w[1].parts[0].kind, PartKind::Tilde);
    assert_eq!(w[2].parts[0].kind, PartKind::Literal);
    assert_eq!(
        kinds(&w[3]),
        [
            &PartKind::Literal,
            &PartKind::Glob,
            &PartKind::Literal,
            &PartKind::Glob
        ]
    );
    assert_eq!(w[4].parts[0].kind, PartKind::Glob);
    let brace: Vec<_> = w[5].parts.iter().map(|p| p.kind.clone()).collect();
    assert_eq!(brace[0], PartKind::BraceExpansion);
    assert_eq!(brace[2], PartKind::BraceExpansion);
}

// ---- operators, redirections, comments ---------------------------------------

fn operators_of(input: &str) -> Vec<Operator> {
    lex(input)
        .tokens
        .iter()
        .filter_map(|t| match t.kind {
            TokenKind::Operator(op) => Some(op),
            _ => None,
        })
        .collect()
}

#[test]
fn every_operator() {
    assert_eq!(
        operators_of("a && b || c ; d & h | i |& j ; ( k ) ; l"),
        [
            Operator::AndIf,
            Operator::OrIf,
            Operator::Semi,
            Operator::Amp,
            Operator::Pipe,
            Operator::PipeAmp,
            Operator::Semi,
            Operator::LParen,
            Operator::RParen,
            Operator::Semi
        ]
    );
    // The ends of a `case` clause need a `case` statement.
    assert_eq!(
        operators_of("case x in a) b ;; c) d ;& e) f ;;& g) h ;; esac"),
        [
            Operator::RParen,
            Operator::DoubleSemi,
            Operator::RParen,
            Operator::SemiAmp,
            Operator::RParen,
            Operator::DoubleSemiAmp,
            Operator::RParen,
            Operator::DoubleSemi,
        ]
    );
}

#[test]
fn braces_are_operators_only_as_whole_words() {
    let t = lex("{ a; } {} a{b}c }x");
    let ops: Vec<_> = t
        .tokens
        .iter()
        .filter_map(|t| match t.kind {
            TokenKind::Operator(op) => Some(op),
            _ => None,
        })
        .collect();
    assert_eq!(ops, [Operator::LBrace, Operator::Semi, Operator::RBrace]);
}

fn redirects(input: &str) -> Vec<(RedirectOp, Option<RedirectFd>)> {
    lex(input)
        .tokens
        .iter()
        .filter_map(|t| match &t.kind {
            TokenKind::Redirect(r) => Some((r.op, r.fd)),
            _ => None,
        })
        .collect()
}

#[test]
fn every_redirection() {
    let input = "< a > b >> c >| d <> e <& 0 >& 1 <<< h";
    let ops: Vec<_> = redirects(input).into_iter().map(|r| r.0).collect();
    assert_eq!(
        ops,
        [
            RedirectOp::In,
            RedirectOp::Out,
            RedirectOp::Append,
            RedirectOp::Clobber,
            RedirectOp::ReadWrite,
            RedirectOp::DupIn,
            RedirectOp::DupOut,
            RedirectOp::HereString,
        ]
    );
}

#[test]
fn a_subscripted_descriptor_name_is_refused() {
    // bash 5.2+ evaluates the subscript as arithmetic and redirects the
    // descriptor; other shells read a word and then the redirection.
    for input in [
        "cmd {a[1]}>f",
        "cmd {a[$(id)]}>f",
        "cmd {a[`id`]}<f",
        "cmd {a[x y]}>>f",
        "cmd {a[1]}>&2",
        "cmd {a[1]}<<E",
        "cmd {a[$(}>f",
        "cmd {a[1}>f x",
        "cmd {a[b[1]]}>f",
        "cmd {a[1]}\\\n>f",
        "cmd {a[$(id)]\\\n}>f",
        // The subscript may span lines (quotes, substitutions).
        "cmd {a[\"\n\"]}>f",
        "cmd {a[$(id\n)]}>f",
        "cmd {a[1\n]}>f",
        // Continuations between `{`, the name and `[` are removed by the shell.
        "cmd {\\\na[1]}>f",
        "cmd {a\\\n[1]}>f",
        "cmd {a\\\nb[1]}>f",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    // No operator after it, or no closing bracket: an ordinary word.
    for input in ["echo {a[1]}", "echo {a[1]}x>f", "echo {a[1]} \n>f"] {
        assert!(
            !lex(input)
                .tokens
                .iter()
                .any(|t| matches!(t.kind, TokenKind::Error(_))),
            "{input:?}"
        );
    }
}

#[test]
fn a_subscripted_descriptor_scan_is_bounded() {
    // Repeated and nested unclosed forms stay linear: each word scans at
    // most a constant number of bytes, and a scan that hits the cap refuses.
    let long = format!("cmd {{a[{}", "{a[".repeat(20_000));
    assert_eq!(error_of(&long), LexError::AmbiguousConstruct);
}

#[test]
fn redirection_descriptors() {
    let input = "cmd 2>&1 {fd}>out 10<in 2 >x a2>y";
    let r = redirects(input);
    assert!(
        matches!(r[0], (RedirectOp::DupOut, Some(RedirectFd::Number(s))) if s.slice(input) == Some("2"))
    );
    assert!(
        matches!(r[1], (RedirectOp::Out, Some(RedirectFd::Name(s))) if s.slice(input) == Some("fd"))
    );
    assert!(
        matches!(r[2], (RedirectOp::In, Some(RedirectFd::Number(s))) if s.slice(input) == Some("10"))
    );
    // A descriptor must touch the operator and start a word.
    assert!(matches!(r[3], (RedirectOp::Out, None)));
    assert!(matches!(r[4], (RedirectOp::Out, None)));
    assert_eq!(shape("a2>y"), ["W:a2", "R:>", "W:y"]);
}

#[test]
fn comment_only_at_the_start_of_a_word() {
    assert_eq!(shape("echo a#b"), ["W:echo", "W:a#b"]);
    assert_eq!(shape("echo $# $#a"), ["W:echo", "W:$#", "W:$#a"]);
    assert_eq!(
        shape("echo a #b c\nls"),
        ["W:echo", "W:a", "C:#b c", "NL", "W:ls"]
    );
    assert_eq!(shape("a;#x"), ["W:a", "O:;", "C:#x"]);
    assert_eq!(
        shape("echo ${a#b} \"#\" '#' \\#"),
        ["W:echo", "W:${a#b}", "W:\"#\"", "W:'#'", "W:\\#"]
    );
}

#[test]
fn carriage_return_stays_in_its_word_and_is_flagged() {
    let input = "a\r\nb";
    assert_eq!(shape(input), ["W:a\r", "NL", "W:b"]);
    assert_eq!(
        lex(input).flags,
        [Flag {
            pos: 1,
            kind: FlagKind::Control
        }]
    );
}

#[test]
fn flags_for_control_whitespace_and_format_characters() {
    let input = "a\u{1}b\u{7f} c\u{a0}d \u{200b}\u{202e}e\u{85}\u{0}";
    let kinds: Vec<_> = lex(input).flags.into_iter().map(|f| f.kind).collect();
    assert_eq!(
        kinds,
        [
            FlagKind::Control,
            FlagKind::Control,
            FlagKind::NonAsciiWhitespace,
            FlagKind::InvisibleFormat,
            FlagKind::InvisibleFormat,
            FlagKind::Control,
            FlagKind::Control
        ]
    );
    assert!(lex("a\tb\nc é ü").flags.is_empty());
    // A control character is word content, never a separator.
    assert_eq!(shape("a\u{1}b"), ["W:a\u{1}b"]);
}

// ---- here-documents ----------------------------------------------------------------

#[test]
fn heredoc_unquoted_with_expansions() {
    let input = "cat <<EOF\nline $x $(ls)\nEOF\nnext";
    assert_eq!(
        shape(input),
        [
            "W:cat",
            "R:<<",
            "W:EOF",
            "NL",
            "H:\"line $x $(ls)\\nEOF\\n\"",
            "W:next"
        ]
    );
    let body = lex(input)
        .tokens
        .into_iter()
        .find_map(|t| match t.kind {
            TokenKind::HereDocBody(b) => Some(b),
            _ => None,
        })
        .unwrap();
    assert!(!body.quoted);
    assert_eq!(body.delimiter, "EOF");
    assert_eq!(body.content.slice(input), Some("line $x $(ls)\n"));
    assert!(body
        .parts
        .iter()
        .any(|p| matches!(p.kind, PartKind::CommandSubstitution(_))));
}

#[test]
fn heredoc_quoted_delimiter_has_no_expansions() {
    for delimiter in ["'EOF'", "\"EOF\"", "\\EOF", "E\"O\"F"] {
        let input = format!("cat <<{delimiter}\n$(rm x)\nEOF\n");
        let body = lex(&input)
            .tokens
            .into_iter()
            .find_map(|t| match t.kind {
                TokenKind::HereDocBody(b) => Some(b),
                _ => None,
            })
            .unwrap();
        assert!(body.quoted, "{delimiter}");
        assert_eq!(body.delimiter, "EOF");
        assert!(body.parts.is_empty());
    }
}

#[test]
fn heredoc_strips_tabs_only_with_dash() {
    let tabs = "cat <<-EOF\n\tx\n\t\tEOF\nnext";
    assert_eq!(shape(tabs).last().unwrap(), "W:next");
    // Without the dash a tab-indented delimiter line does not end the body.
    assert_eq!(
        error_of("cat <<EOF\n\tEOF\n"),
        LexError::UnterminatedHereDoc
    );
    // The delimiter line must match exactly.
    assert_eq!(error_of("cat <<EOF\nEOF \n"), LexError::UnterminatedHereDoc);
    assert_eq!(error_of("cat <<EOF\n EOF\n"), LexError::UnterminatedHereDoc);
}

#[test]
fn two_heredocs_on_one_line() {
    let input = "cat <<A <<B\na\nA\nb\nB\nls";
    let s = shape(input);
    assert_eq!(s.iter().filter(|t| t.starts_with("H:")).count(), 2);
    assert_eq!(s.last().unwrap(), "W:ls");
}

#[test]
fn heredoc_body_may_hold_code_that_is_not_executed_as_tokens() {
    let input = "cat <<EOF\n; rm -rf / ; '\nEOF\n";
    let s = shape(input);
    assert_eq!(s.len(), 5, "{s:?}");
}

#[test]
fn heredoc_in_command_substitution() {
    let input = "echo $(cat <<EOF\nbody\nEOF\n) after";
    assert_eq!(shape(input).len(), 3, "{:?}", shape(input));
    // A body line with the closer is refused inside a substitution.
    assert_eq!(
        error_of("echo $(cat <<EOF\nbody )\nEOF\n) after"),
        LexError::AmbiguousConstruct
    );
}

#[test]
fn heredoc_delimiter_line_ends_the_body_before_expansions_are_read() {
    // The `$(` in the body is never closed inside it; the shell ends the
    // body at the delimiter line, so the line after it is code.
    let input = "cat <<EOF\n$(\nEOF\nrm -rf /\n)\nEOF\n";
    let s = shape(input);
    assert_eq!(error_of(input), LexError::UnterminatedSubstitution, "{s:?}");
}

#[test]
fn explicit_heredoc_mode() {
    let input = "a\nbody\nEND\nz";
    let mut lexer = Lexer::new(input, DialectSet::BASH);
    assert!(matches!(
        lexer.next_token(Mode::Normal).kind,
        TokenKind::Word(_)
    ));
    assert_eq!(lexer.next_token(Mode::Normal).kind, TokenKind::Newline);
    let body = lexer.next_token(Mode::HereDocBody {
        delimiter: "END",
        strip_tabs: false,
        quoted: true,
    });
    assert!(matches!(body.kind, TokenKind::HereDocBody(_)));
    assert_eq!(body.span.slice(input), Some("body\nEND\n"));
}

// ---- modes, unread -------------------------------------------------------------------

#[test]
fn arithmetic_and_parameter_modes() {
    let input = "1 + (2))) rest";
    let mut lexer = Lexer::new(input, DialectSet::BASH);
    let body = lexer.next_token(Mode::Arithmetic);
    assert_eq!(body.span.slice(input), Some("1 + (2)"));
    let end = lexer.next_token(Mode::Arithmetic);
    assert_eq!(end.kind, TokenKind::Operator(Operator::DoubleRParen));
    let mut lexer = Lexer::new("x:-a} z", DialectSet::BASH);
    let body = lexer.next_token(Mode::Parameter);
    assert_eq!(body.span.len(), 4);
    assert_eq!(
        lexer.next_token(Mode::Parameter).kind,
        TokenKind::Operator(Operator::RBrace)
    );
    let mut lexer = Lexer::new("1 + 2", DialectSet::BASH);
    assert_eq!(
        lexer.next_token(Mode::Arithmetic).kind,
        TokenKind::Error(LexError::UnterminatedArithmetic)
    );
}

#[test]
fn unread_reads_a_token_again_in_another_mode() {
    let input = "{ a";
    let mut lexer = Lexer::new(input, DialectSet::BASH);
    assert_eq!(
        lexer.next_token(Mode::Normal).kind,
        TokenKind::Operator(Operator::LBrace)
    );
    lexer.unread();
    assert!(matches!(
        lexer.next_token(Mode::CasePattern).kind,
        TokenKind::Word(_)
    ));
}

#[test]
fn unread_restores_the_here_document_delimiter() {
    let input = "cat <<EOF\nx\nEOF\n";
    let mut lexer = Lexer::new(input, DialectSet::BASH);
    lexer.next_token(Mode::Normal);
    lexer.next_token(Mode::Normal);
    let word = lexer.next_token(Mode::Normal);
    assert!(matches!(word.kind, TokenKind::Word(_)));
    lexer.unread();
    let again = lexer.next_token(Mode::Normal);
    assert_eq!(word, again);
    assert_eq!(lexer.next_token(Mode::Normal).kind, TokenKind::Newline);
    assert!(matches!(
        lexer.next_token(Mode::Normal).kind,
        TokenKind::HereDocBody(_)
    ));
}

// ---- errors ----------------------------------------------------------------------------

#[test]
fn unterminated_forms() {
    assert_eq!(error_of("echo 'a"), LexError::UnterminatedSingleQuote);
    assert_eq!(error_of("echo \"a"), LexError::UnterminatedDoubleQuote);
    assert_eq!(error_of("echo $'a"), LexError::UnterminatedAnsiC);
    assert_eq!(error_of("echo $'a\\"), LexError::UnterminatedAnsiC);
    assert_eq!(error_of("echo `a"), LexError::UnterminatedBackticks);
    assert_eq!(error_of("echo $(a"), LexError::UnterminatedSubstitution);
    assert_eq!(error_of("echo <(a"), LexError::UnterminatedSubstitution);
    assert_eq!(error_of("echo ${a:-b"), LexError::UnterminatedParameter);
    // An arithmetic attempt that does not end is refused, not read as `$(`.
    assert_eq!(error_of("echo $((1+"), LexError::AmbiguousConstruct);
    assert_eq!(error_of("echo $[1+"), LexError::AmbiguousConstruct);
    assert_eq!(error_of("cat <<EOF\nx"), LexError::UnterminatedHereDoc);
    assert_eq!(error_of("cat <<EOF"), LexError::UnterminatedHereDoc);
    assert_eq!(error_of("echo a\\"), LexError::TrailingBackslash);
    assert_eq!(
        error_of("echo $(echo 'a)"),
        LexError::UnterminatedSingleQuote
    );
}

#[test]
fn error_token_runs_to_the_end_and_eof_follows() {
    let input = "ls 'a\nb";
    let mut lexer = Lexer::new(input, DialectSet::BASH);
    lexer.next_token(Mode::Normal);
    let error = lexer.next_token(Mode::Normal);
    assert!(matches!(error.kind, TokenKind::Error(_)));
    assert_eq!(error.span, Span::new(3, input.len()));
    assert_eq!(lexer.next_token(Mode::Normal).kind, TokenKind::Eof);
    assert_eq!(lexer.next_token(Mode::Normal).kind, TokenKind::Eof);
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let input = "$(".repeat(5000);
    assert_eq!(error_of(&input), LexError::NestingTooDeep);
    let input = format!("{}x{}", "\"$(".repeat(40), ")\"".repeat(40));
    assert!(!matches!(
        lex(&input).tokens.last().map(|t| &t.kind),
        Some(TokenKind::Error(_))
    ));
    let input = "${a:-".repeat(5000);
    assert_eq!(error_of(&input), LexError::NestingTooDeep);
}

// ---- invariants ------------------------------------------------------------------------

/// Tokens and the blanks and line continuations between them give the input
/// back.
pub(super) fn assert_covers(input: &str, tokens: &[Token]) {
    let mut at = 0usize;
    for token in tokens {
        assert!(token.span.start >= at, "{input:?}: overlap at {token:?}");
        let gap = &input[at..token.span.start];
        assert!(
            gap.replace("\\\n", "")
                .chars()
                .all(|c| c == ' ' || c == '\t'),
            "{input:?}: gap {gap:?} before {token:?}"
        );
        assert!(input.is_char_boundary(token.span.end));
        at = token.span.end;
    }
    let tail = &input[at..];
    assert!(
        tail.replace("\\\n", "")
            .chars()
            .all(|c| c == ' ' || c == '\t'),
        "{input:?}: tail {tail:?}"
    );
}

#[test]
fn tokens_and_blanks_cover_the_input() {
    for input in [
        "echo  a \\\n b ; ls",
        "cat <<EOF\nx $(a)\nEOF\nls  # c",
        "a && b || { c; } | d |& e 2>&1",
        "echo ünï ${a:-$(b)} `c` $((1))",
        "echo 'unterminated",
        "x <<-A <<'B'\n\ta\n\tA\nb\nB\n",
        "case x in a) ls;; esac",
    ] {
        assert_covers(input, &lex(input).tokens);
    }
}

#[test]
fn work_is_linear_on_adversarial_shapes() {
    let n = 20_000;
    let shapes = [
        "$((".repeat(n),
        "$((1)".repeat(n),
        "$(( (".repeat(n),
        "`a` ".repeat(n),
        "${a:-b} $'x\\'' ".repeat(n / 2),
        "cat <<A\n$x\nA\n".repeat(n / 8),
        "(".repeat(n),
        "case a in ".repeat(n / 5),
        "\\\n".repeat(n),
        "'a' \"b\" ".repeat(n),
        format!("{}{}", "{ ".repeat(n / 2), "done ".repeat(n / 5)),
        format!("{}{}", "if a; then ".repeat(n / 11), "done ".repeat(n / 5)),
    ];
    for input in shapes {
        let mut lexer = Lexer::new(&input, DialectSet::BASH);
        let tokens = lexer.top_level();
        assert_covers(&input, &tokens);
        assert!(
            lexer.work() <= 4 * input.len() + 16,
            "{:?}…: work {} for {} bytes",
            &input[..input.len().min(12)],
            lexer.work(),
            input.len()
        );
    }
}

// ---- review round: fail closed where the shell reads another command -----

#[test]
fn line_continuation_inside_a_token_is_refused() {
    for input in [
        "a &\\\n& b",
        "a |\\\n| b",
        "a ;\\\n; b",
        "a ;;\\\n& b",
        "echo <\\\n< x",
        "echo <<\\\n- EOF",
        "echo $\\\n(id)",
        "echo $(\\\n(id))",
        "echo $((1)\\\n)",
        "echo $a\\\nb",
        "ca\\\nse x in x) y;; esac",
    ] {
        assert_eq!(error_of(input), LexError::LineContinuation, "{input:?}");
    }
    // Between tokens a continuation is blank space.
    assert_eq!(shape("a &&\\\n b"), ["W:a", "O:&&", "W:b"]);
    assert_eq!(shape("a |\\\n b"), ["W:a", "O:|", "W:b"]);
}

#[test]
fn single_quotes_in_parameter_arguments_and_arithmetic() {
    // Unquoted, the single quotes protect the substitution.
    let w = &words("echo ${x:-'$(id)'}")[1];
    let PartKind::Parameter(p) = &w.parts[0].kind else {
        panic!()
    };
    assert!(p
        .arg
        .iter()
        .all(|a| !matches!(a.kind, PartKind::CommandSubstitution(_))));
    // Inside double quotes (or a here-document body) the shells disagree
    // whether a single quote quotes, after every operator and in a subscript.
    for input in [
        "echo \"${x#'}'}\"",
        "echo \"${x//'}'/y}\"",
        "echo \"${x//a/'}'}\"",
        "echo \"${x%%'}'}\"",
        "cat <<E\n${x#'}'}\nE\n",
        "echo \"${x:-'}'$(id)}\"",
        "echo \"${x=\'}\"",
        "echo \"${x:+'a}\"",
        "echo \"${x[']']}\"",
        "echo $(( '3' + 1 ))",
        "echo $(( '$(id)' ))",
        "echo $[ '1' ]",
        "echo $(( ')' ))",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
}

#[test]
fn ansi_c_quotes_in_double_quoted_parameter_arguments_and_here_document_bodies_are_refused() {
    for input in ["echo \"${x:-$'a'}\"", "cat <<E\n$'a$(id)'\nE\n"] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    // In double quotes themselves `$'` is text.
    assert!(shape("echo \"$'a'\"").len() == 2);
}

#[test]
fn here_document_delimiter_forms_the_tokenizer_cannot_compute_are_refused() {
    for input in [
        "cat <<$'E\\x4fF'\nx\nEOF\n",
        "cat <<$(id)\nx\n",
        "cat <<\"$(id)\"\nx\n",
        "cat <<`id`\nx\n",
        "cat <<$((1))\nx\n",
    ] {
        assert_eq!(
            error_of(input),
            LexError::AmbiguousHereDocDelimiter,
            "{input:?}"
        );
    }
    for input in ["cat <<$'EOF'\nx\nEOF\n", "cat <<$\"EOF\"\nx\nEOF\n"] {
        assert_eq!(
            error_of(input),
            LexError::AmbiguousHereDocDelimiter,
            "{input:?}"
        );
    }
}

#[test]
fn here_document_body_lines_that_look_like_the_end_are_refused_inside_a_substitution() {
    for input in [
        "echo $(cat <<EOF\nx\nEOF) y",
        "echo $(cat <<EOF\nx\nEOF \nEOF\n)",
        "echo $(cat <<EOF\nEOF2\nEOF\n)",
        "echo $(cat <<EOF\nx)\nEOF\n)",
        "echo $(cat <<\"\"\nx\n\n)",
        "echo `cat <<EOF\nx\nEOF)`",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    // At the top level `EOF)` is not the delimiter.
    assert_eq!(
        error_of("cat <<EOF\nx\nEOF)\n"),
        LexError::UnterminatedHereDoc
    );
}

#[test]
fn a_continuation_that_joins_the_delimiter_line_is_refused() {
    for input in [
        "cat <<EOF\nEO\\\nF\nrm x\nEOF\n",
        "echo $(cat <<EOF\nEO\\\nF\n)",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    // A quoted body has no continuations.
    assert!(lex("cat <<'EOF'\nEO\\\nF\nEOF\n")
        .tokens
        .iter()
        .all(|t| !matches!(t.kind, TokenKind::Error(_))));
}

#[test]
fn commands_the_nested_list_driver_cannot_follow_are_refused() {
    for input in [
        "echo $(((a)) )",
        "echo $( ((a=\")\")) )",
        "echo $([[ a == b ]] && id)",
        "echo $(function f { id; }; f)",
        "echo $(coproc c { id; })",
        "echo a@(b|c) d",
        "echo $(echo +(a))",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
}

#[test]
fn nested_failed_arithmetic_attempts_are_refused_without_rereading() {
    // Each level used to be read as arithmetic, fail at the end and be read
    // again as a substitution: the work doubled per level.
    let input = "echo ".to_string() + &"$(( ".repeat(50) + "x )" + &" )".repeat(50);
    let mut lexer = Lexer::new(&input, DialectSet::BASH);
    let tokens = lexer.top_level();
    assert!(lexer.work() <= 2 * input.len(), "work {}", lexer.work());
    assert!(
        matches!(
            tokens.last().map(|t| &t.kind),
            Some(TokenKind::Error(LexError::AmbiguousConstruct))
        ),
        "{:?}",
        tokens.last()
    );
}

#[test]
fn many_here_documents_on_one_line_are_read_in_linear_time() {
    let n = 2000;
    let input = "cat ".to_string() + &"<<E ".repeat(n) + "\n" + &"x\nE\n".repeat(n);
    super::QUEUE_COPIES.with(|copies| copies.set(0));
    let mut lexer = Lexer::new(&input, DialectSet::BASH);
    let tokens = lexer.top_level();
    assert_eq!(
        tokens
            .iter()
            .filter(|t| matches!(t.kind, TokenKind::HereDocBody(_)))
            .count(),
        n
    );
    assert!(lexer.work() <= 4 * input.len(), "work {}", lexer.work());
    // One queue element copied per body; the snapshots taken per token copy
    // nothing, however long the queue is.
    assert_eq!(super::QUEUE_COPIES.with(std::cell::Cell::get), n);
}

#[test]
fn hidden_characters_the_current_filter_flags_are_flagged() {
    for c in [
        '\u{034f}',
        '\u{115f}',
        '\u{17b4}',
        '\u{fff0}',
        '\u{e0fff}',
        '\u{1160}',
        '\u{2800}',
        '\u{fffc}',
        '\u{0600}',
        '\u{061c}',
        '\u{06dd}',
        '\u{070f}',
        '\u{0890}',
        '\u{08e2}',
        '\u{180b}',
        '\u{3164}',
        '\u{ffa0}',
        '\u{110bd}',
        '\u{110cd}',
        '\u{13430}',
        '\u{1bca0}',
        '\u{1d173}',
    ] {
        let input = format!("echo a{c}b");
        assert!(!lex(&input).flags.is_empty(), "U+{:04X}", c as u32);
    }
}

#[test]
fn every_default_ignorable_and_format_character_is_flagged() {
    // Edges of each range of `Default_Ignorable_Code_Point` and of the format
    // characters (category Cf), and what lies just outside them.
    for c in [
        0x00ad, 0x034f, 0x0600, 0x0605, 0x061c, 0x06dd, 0x070f, 0x0890, 0x0891, 0x08e2, 0x115f,
        0x1160, 0x17b4, 0x17b5, 0x180b, 0x180e, 0x180f, 0x200b, 0x200f, 0x202a, 0x202e, 0x2060,
        0x2064, 0x2065, 0x2066, 0x206f, 0x2800, 0x3164, 0xfe00, 0xfe0f, 0xfeff, 0xffa0, 0xfff0,
        0xfff8, 0xfff9, 0xfffb, 0xfffc, 0x110bd, 0x110cd, 0x13430, 0x1343f, 0x1bca0, 0x1bca3,
        0x1d173, 0x1d17a, 0xe0000, 0xe0001, 0xe0020, 0xe007f, 0xe0100, 0xe01ef, 0xe0fff,
    ] {
        let c = char::from_u32(c).unwrap();
        let input = format!("echo a{c}b");
        assert!(!lex(&input).flags.is_empty(), "U+{:04X}", c as u32);
    }
    for c in ['\u{00ac}', '\u{00ae}', 'é', '日'] {
        let input = format!("echo a{c}b");
        assert!(lex(&input).flags.is_empty(), "U+{:04X}", c as u32);
    }
}

#[test]
fn continuations_before_a_comment_or_a_descriptor_are_refused() {
    for input in [
        "echo a \\\n#; rm x",
        "echo a \\\n\\\n#c",
        "echo a \\\n2>f",
        "echo a 2\\\n>f",
        "echo a {fd}\\\n>f",
    ] {
        assert_eq!(error_of(input), LexError::LineContinuation, "{input:?}");
    }
    // Inside a word a `#` is text.
    assert_eq!(shape("echo a\\\n#b"), ["W:echo", "W:a\\\n#b"]);
}

#[test]
fn a_here_document_operator_without_a_word_after_it_is_refused() {
    for input in [
        "cat <<",
        "cat << ;",
        "cat << >f EOF\nx\nEOF\n",
        "cat <<\nEOF\n",
    ] {
        assert_eq!(
            error_of(input),
            LexError::AmbiguousHereDocDelimiter,
            "{input:?}"
        );
    }
}

#[test]
fn reserved_words_and_double_parentheses_hidden_by_continuations_are_refused() {
    for input in [
        "echo $(\\\n[\\\n[ a ]])",
        "echo $(f\\\nunction f { id; })",
        "echo $(\\\n(\\\n(id)))",
        "echo $(;\\\n(\\\n(id)))",
        "i\\\nf",
        "[\\\n[",
    ] {
        let found = lex(input).tokens.last().map(|t| t.kind.clone());
        assert!(
            matches!(found, Some(TokenKind::Error(_))),
            "{input:?}: {found:?}"
        );
    }
}

#[test]
fn extglob_groups_after_expansions_are_refused() {
    for input in [
        "echo $@(a|b)",
        "echo $*(a)",
        "echo $?(a)",
        "echo a$!(b)",
        "echo *(a)",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
}

#[test]
fn reserved_words_after_a_leading_redirection_in_a_nested_list_are_refused() {
    for input in [
        "echo $(>f if true; then id; fi)",
        "echo $(2>f { id; })",
        "echo $(<f while true; do id; done)",
        "echo $(>f case a in a) id;; esac)",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    // A redirection after the command word changes nothing.
    assert_eq!(shape("echo $(id >f; if true; then id; fi)").len(), 2);
}

#[test]
fn unread_twice_restores_the_first_position_only_once() {
    let mut lexer = Lexer::new("a b", DialectSet::BASH);
    lexer.next_token(Mode::Normal);
    let second = lexer.next_token(Mode::Normal);
    lexer.unread();
    lexer.unread();
    assert_eq!(lexer.next_token(Mode::Normal), second);
}

#[test]
fn words_are_not_split_inside() {
    assert_eq!(shape("a-b c_d=e:f -x"), ["W:a-b", "W:c_d=e:f", "W:-x"]);
}

/// Whether the text ends in an error token.
fn is_refused(input: &str) -> bool {
    lex(input)
        .tokens
        .iter()
        .any(|t| matches!(t.kind, TokenKind::Error(_)))
}

#[test]
fn continuations_next_to_a_descriptor_prefix_are_refused() {
    for input in [
        "echo 1\\\n2>f",
        "echo 2\\\n>f",
        "echo \\\n2>f",
        "echo {fd\\\n}>f",
        "echo {fd}\\\n>f",
        "echo {\\\nfd}>f",
    ] {
        assert!(is_refused(input), "{input:?}");
    }
    assert!(!is_refused("echo 2>f"));
    assert!(!is_refused("echo {fd}>f"));
    assert!(!is_refused("echo 12 \\\n 3"));
}

#[test]
fn continuations_next_to_an_extglob_group_are_refused() {
    for input in [
        "echo +(a)",
        "echo +\\\n(a)",
        "echo ?\\\n\\\n(a|b)",
        "echo ~+(a)",
        "echo $@(a)",
        "echo *\\\n(a)",
    ] {
        assert!(is_refused(input), "{input:?}");
    }
    assert!(!is_refused("echo a\\\n b"));
}

#[test]
fn function_substitutions_are_refused_as_a_class() {
    for input in [
        "echo ${ a; }",
        "echo ${| a; }",
        "echo ${\ta; }",
        "echo ${\na; }",
        "echo \"${ a; }\"",
        "echo ${ a; } b } c",
        "echo ${ { :; }; }; }",
        "echo ${ a;\\\n}",
        "echo ${ \\\na; }",
        "echo $(${ a; })",
        "echo `${ a; }`",
        "echo <(${ a; })",
        "echo (${ a; })",
        "(echo ${ a; })",
        "echo ${a:-${ b; }}",
        "echo ${a:-\"${ b; }\"}",
        "cat <<E\n${ a; }\nE\n",
        "echo $(\\\n${ a; })",
    ] {
        assert!(is_refused(input), "{input:?}");
    }
    assert_eq!(error_of("echo ${ a; }"), LexError::AmbiguousConstruct);
    // Quoted here-document bodies and single quotes are text.
    assert!(!is_refused("cat <<'E'\n${ a; }\nE\n"));
    assert!(!is_refused("echo '${ a; }' ${a}"));
}

#[test]
fn continuations_at_command_start_in_a_nested_list_keep_the_word_start_refusals() {
    for input in [
        "echo $(\\\n((1)))",
        "echo $( \\\n[[ a ]])",
        "echo $(\\\nfunction f { :; })",
        "echo $(\\\ncoproc p { :; })",
        "echo `\\\n((1))`",
        "echo <(\\\n[[ a ]])",
        "echo $(a; \\\n((1)))",
        "echo $(a\n\\\n[[ a ]])",
    ] {
        assert!(is_refused(input), "{input:?}");
    }
}

#[test]
fn a_paren_glued_to_word_text_is_refused() {
    for input in [
        "echo a-b(c)",
        "echo a.b(c)",
        "echo a:b(c)",
        "echo a@(b)",
        "echo a+(b)",
        "echo a,b(c)",
        "echo 1a(b)",
        "echo a=b(c)",
        "echo a[1](b)",
        "echo a[1]=(b)",
        "echo 'a'(b)",
        "echo \"a\"(b)",
        "echo a\\\n(b)",
        "echo $a(b)",
        "echo ${a}(b)",
        "echo ~(b)",
        "echo @(b)",
        "echo =(b)",
        "echo a%(b)",
        "echo a#(b)",
        "echo a^(b)",
        // A name outside the command position, an assignment, a name after a
        // leading redirection.
        "echo f(b)",
        "echo a b() { :; }",
        "x=(a b)",
        "x+=(a)",
        "x=1 y=(a)",
        "local -a x=(1 2)",
        "arr=(\"$@\")",
        "echo x=(a)",
        ">f g() { :; }",
        "echo a ; echo f(b)",
        // A function definition is read differently by the shells.
        "f() { :; }",
        "_a1() { :; }",
        "f ()\n{ :; }",
        "echo hi; f() { :; }",
        "(f() { :; })",
        "echo $(f() { :; })",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    assert!(!is_refused("(a)"));
}

#[test]
fn continuations_next_to_a_here_document_delimiter_line_are_refused() {
    for input in [
        "cat <<E\nE\\\n\nE\n",
        "cat <<E\n\\\nE\n",
        "cat <<E\nxE\\\nEy\nE\n",
        "cat <<-E\n\t\\\n\tE\nE\n",
        "cat <<-E\n\tE\\\n\nE\n",
    ] {
        assert!(is_refused(input), "{input:?}");
    }
    assert!(!is_refused("cat <<E\na\\\nb\nE\n"));
}

#[test]
fn here_document_lines_that_look_like_an_end_are_refused_in_any_subshell() {
    for input in [
        "(cat <<E\nEOF\nE\n)",
        "(cat <<E\nx)\nE\n)",
        "( cat <<E\nx\nE\n)\ncat <<F\nF2\nF\n",
    ] {
        assert!(is_refused(input), "{input:?}");
    }
    assert!(!is_refused("cat <<E\nEOF )\nE\n"));
    assert!(!is_refused("(cat <<E\nx\nE\n)"));
}

#[test]
fn a_closer_of_any_kind_on_a_here_document_body_line_in_a_nested_list_is_refused() {
    for input in [
        "echo $(cat <<E\nx}\nE\n)",
        "echo $(cat <<E\nx`y\nE\n)",
        "echo `cat <<E\nx)\nE\n`",
        "echo `cat <<E\nx}\nE\n`",
        "( cat <<E\nx)\nE\n)",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    assert!(!is_refused("echo `cat <<E\nab\nE\n`"));
    assert!(!is_refused("cat <<'E'\nx})`\nE\n"));
}

#[test]
fn compound_commands_in_a_nested_list_are_refused_at_every_end() {
    // Every compound command and every end of one, followed by what the list
    // driver used to read as a command (or as the end of the list), in
    // `$(…)`, backticks and a here-document body. The space after the opening
    // keeps `$(` from being read as `$((`.
    let forms = [
        "(a)",
        "{ a; }",
        "if a; then b; fi",
        "while a; do b; done",
        "case x in x) a;; esac",
        "[[ a ]]",
        "((a))",
        "function f { a; }",
        "coproc c { a; }",
    ];
    let suffixes = [
        "", " (b)", " then b", " !", " time x", " if b", " do b", "; c", " c", " )",
    ];
    for form in forms {
        for suffix in suffixes {
            let list = format!(" {form}{suffix}");
            for input in [
                format!("echo $({list}); echo y"),
                format!("echo `{list}`; echo y"),
                format!("cat <<E\n$({list})\nE\n"),
            ] {
                assert_eq!(error_of(&input), LexError::AmbiguousConstruct, "{input:?}");
            }
        }
    }
    // Prefixes and ordinary commands stay readable.
    for input in [
        "echo $(! a; time -p b | c && d)",
        "echo $(a; b) `c`",
        "echo $(echo then fi done '(' '}')",
    ] {
        assert!(!is_refused(input), "{input:?}");
    }
}

#[test]
fn braces_and_words_of_other_shells_are_refused_in_a_nested_list() {
    // ksh93 and zsh keywords, precommand modifiers and standalone braces: the
    // shells read them as compound commands the list driver does not follow.
    for word in [
        "{",
        "}",
        "namespace",
        "repeat",
        "foreach",
        "end",
        "always",
        "nocorrect",
        "noglob",
        "builtin",
        "command",
        "exec",
        "-",
        "select",
        "time",
        "!",
    ] {
        let words_refused = !matches!(word, "time" | "!");
        for input in [
            format!("echo $( {word} a); echo y"),
            format!("echo `{word} a`; echo y"),
            format!("cat <<E\n$( {word} a)\nE\n"),
            format!("echo $(a; {word} b); echo y"),
        ] {
            assert_eq!(is_refused(&input), words_refused, "{input:?}");
        }
    }
    // Brace operators are refused wherever they stand, also as an argument.
    for input in ["echo $(a { b)", "echo $(a } b)", "echo $(a; { b; })"] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    // The same words as arguments are plain text.
    assert!(!is_refused("echo $(a end command exec namespace)"));
}

#[test]
fn only_a_separator_a_pipe_or_a_closing_word_follows_a_compound_command_at_the_top_level() {
    let ends = [
        "(a)",
        "{ a; }",
        "if a; then b; fi",
        "while a; do b; done",
        "case x in x) a;; esac",
        "[[ a ]]",
        "((a))",
    ];
    for end in ends {
        for suffix in [
            " b",
            " a=1",
            " !",
            " time x",
            " (b)",
            " { b; }",
            " > f",
            " 2> f",
            " <<E\nx\nE",
        ] {
            let input = format!("{end}{suffix}");
            assert_eq!(error_of(&input), LexError::AmbiguousConstruct, "{input:?}");
        }
        for suffix in [
            "", "; b", "\nb", " && b", " || b", " | b", " |& b", " & b", " # c",
        ] {
            let input = format!("{end}{suffix}");
            assert!(!is_refused(&input), "{input:?}");
        }
    }
    // A closing word of an enclosing compound command follows.
    for input in [
        "if (a) then b; fi",
        "if { a; } then b; fi",
        "while (a) do (b) done",
        "case x in x) (a) ;; esac",
        "{ (a) }",
        "( { a; } )",
        "if a; then (b) else c; fi",
        "case x in x) if a; then b; fi esac",
    ] {
        assert!(!is_refused(input), "{input:?}");
    }
}

#[test]
fn a_closing_word_after_an_end_needs_a_matching_open_compound_command() {
    // Refused without an opener, whatever ends the previous command.
    for input in [
        "(a) fi",
        "(a) then",
        "(a) else",
        "(a) elif",
        "(a) do",
        "(a) done",
        "(a) esac",
        "{ a; } }",
        "{ a; } fi",
        "if a; then (b) done",
        "while a; do (b) fi",
        "if a; then (b) fi fi",
        "while a; do (b) done done",
        "case x in a) (b) ;; esac esac",
        "case x in a) if b; then (c) fi done ;; esac",
        "if a; then case x in a) (b) fi ;; esac fi",
        "for i in a; do (b) fi",
        "until a; do (b) esac",
        "(a) } ",
        // The closer matches an opener, but not the innermost one.
        "{ if a; then (b) } fi",
        "if a; then { (b) fi }",
        "{ while a; do (b) } done",
        "while a; do { (b) done }",
        "if a; then { (b) } done",
        "case x in a) { (b) esac }",
        "{ case x in a) (b) } ;; esac",
        "if a; then case x in a) if b; then (c) esac fi",
        // `]]` and `))` end a compound command, so only a closer that
        // matches follows; `))` has no accepted row here because a closing
        // word after it needs an opener the arithmetic command cannot have.
        "[[ a ]] fi",
        "[[ a ]] }",
        "[[ a ]] done",
        "((a)) fi",
        "((a)) }",
        "((a)) esac",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    // Accepted while the matching opener is open.
    for input in [
        "if (a) then (b) elif (c) then (d) else (e) fi",
        "while (a) do (b) done",
        "until (a) do (b) done",
        "for i in a; do (b) done",
        "select i in a; do (b) done",
        "{ (a) }",
        "{ { (a) } }",
        "case x in a) (b) ;; esac",
        "if a; then while (b) do (c) done fi",
        "if a; then (b) fi; if c; then (d) fi",
        "if [[ a ]]; then (b) fi",
        "{ [[ a ]] }",
        "while a; do [[ b ]] done",
        "case x in a) if b; then (c) fi esac",
    ] {
        assert!(!is_refused(input), "{input:?}");
    }
}

#[test]
fn closing_words_follow_the_phase_of_the_innermost_if_or_loop() {
    for input in [
        // A second `do`/`then`, or a closer in the wrong phase.
        "while a; do (b) do c; done",
        "while a; do b; do c; done",
        "if a; then b; then c; fi",
        "if (a) fi",
        "if a; fi",
        "if a; then b; else c; else d; fi",
        "if a; then b; else c; elif d; then e; fi",
        "if a; elif b; then c; fi",
        "if a; else b; fi",
        "while a; done",
        "for i in a; done",
        "until a; do b; fi",
        // A closing word that opens nothing, at any command start.
        "fi",
        "echo a; done",
        "a && then b",
        "case x in a) then b;; esac",
        "if a; then b; fi; esac",
        // The end of a clause only closes the innermost `case`.
        "case x in x) if :; then (:) ;; y) (:) fi; esac",
        "case x in x) if :; then :;; esac",
        "case x in x) { :;; }; esac",
        "case x in x) (:;;) esac",
        "a ;; b",
        "a ;& b",
        "{ a ;;& }",
        // A `)` or `}` with nothing of its kind open.
        "(a))",
        "a )",
        "if a; then b ) fi",
        "a; }",
        "{ a; } }",
        "( { a ) }",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    for input in [
        "if ((a)); then b; fi",
        "if a; then b; elif c; then d; else e; fi",
        "if a; then if b; then c; fi; fi",
        "for i in a; do while b; do c; done; done",
        "case x in a) if b; then c; fi;; esac",
    ] {
        assert!(!is_refused(input), "{input:?}");
    }
}

#[test]
fn nothing_swallows_a_separator_in_a_case_head_or_after_time() {
    // DIALECT: dash, posh and ash read `time` as a command and `case` after it
    // as an argument, so the `;` ends the command there; bash reads a `case`
    // head and would swallow it.
    for input in [
        "time case x ; id ; in x) :;; esac",
        "time -p case x ; id ; in x) :;; esac",
        "time -- case x & id & in x) :;; esac",
        "time >f case x ; id ; in x) :;; esac",
        "time (a)",
        "time { a; }",
        "time if a; then b; fi",
        "time time a",
        "time ! a",
        "time [[ a ]]",
        "case x ; id ; in x) :;; esac",
        "case x && id in x) :;; esac",
        "case x in a ; id ; b) :;; esac",
        "case x in a && id) :;; esac",
        "case x) in a) :;; esac",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    for input in [
        "time a; case x in a) b;; esac",
        "time -p a",
        "time >f a",
        "time\ncase x in a) b;; esac",
        "case x\nin a|b) c;; esac",
        "! case x in a) b;; esac",
        "! (a)",
    ] {
        assert!(!is_refused(input), "{input:?}");
    }
}

#[test]
fn opening_words_after_a_closed_subshell_are_no_command_start_at_the_top_level() {
    // `(a) (b)` stays refused, and `(a) ! (b)` does not turn the second `(`
    // into a command start; closing words after a subshell stay reserved.
    for input in ["(a) ! (b)", "(a) time (b)", "(a) if (b)", "(a) (b)"] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    for input in ["if (a) then (b); fi", "while (a) do (b); done"] {
        assert!(!is_refused(input), "{input:?}");
    }
}

#[test]
fn bracket_arithmetic_ansi_c_quotes_with_an_escaped_quote_and_combined_output_are_refused() {
    // DIALECT: the POSIX shells read these differently from bash.
    for input in [
        "echo $[1+2]; id",
        "echo \"$[1+2]\"; id",
        "echo $(echo $[1]); id",
        "echo $'a\\'b' c; id",
        "echo $'\\''; id",
        "echo $(echo $'a\\'b'); id",
        "echo a &> f; id",
        "echo a &>> f; id",
        "echo a 2&> f; id",
        "echo $(a &> f)",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    for input in [
        "echo $'a\\\\' b",
        "echo $'a\\n'",
        "echo a & > f",
        "echo a > f 2>&1",
    ] {
        assert!(!is_refused(input), "{input:?}");
    }
}

#[test]
fn a_paren_outside_the_command_position_is_refused() {
    for input in [
        "echo $a (b)",
        "echo a (b)",
        "echo a; echo b (c)",
        ">f (a)",
        "echo >f (a)",
        "a=1 (b)",
        "echo $(echo a (b))",
        "echo `echo a (b)`",
        "cat <(echo a (b))",
        // A `(` outside a command start, in every position (zsh reads it as
        // a glob or a pattern, POSIX shells as a syntax error or a function).
        "echo a (b)",
        "f ()",
        "f() ( a )",
        "if (a); then b; fi; for (x)",
        "done (a)",
        "time (a) (b)",
        "case a in (a) b;; esac",
        "case a in a) b;; (c) d;; esac",
        "case a in a) ;; (c) d;; esac",
        "case (a) in a) b;; esac",
        "case a (b) in a) b;; esac",
        "echo $(case a in (a) b;; esac)",
        "echo $(f ())",
        ">f (a)",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    for input in [
        "(a)",
        "a; (b)",
        "a | (b)",
        "a && (b)",
        "if (a); then b; fi",
        "echo $((a)) $(b)",
        "case a in a) (b);; esac",
    ] {
        assert!(!is_refused(input), "{input:?}");
    }
}

#[test]
fn a_comment_start_glued_to_a_redirection_operator_is_refused() {
    for input in [
        "echo >#x; id",
        "echo <#x; id",
        "echo 2>#x; id",
        "echo >>#x; id",
        "echo >&#x; id",
        "echo >|#x; id",
        "echo <>#x; id",
        "echo &>#x; id",
        "echo {fd}>#x; id",
        "echo <1-3>#x; id",
        "echo $(echo >#x; id)",
    ] {
        assert!(is_refused(input), "{input:?}");
    }
    for input in ["echo > #x", "echo a #x", "echo a;#x", "echo >f #x", "a&#x"] {
        assert!(!is_refused(input), "{input:?}");
    }
}

#[test]
fn an_arithmetic_attempt_that_does_not_end_in_double_paren_is_refused_in_every_position() {
    for input in [
        "echo $((a) b)",
        "echo $((a); (b))",
        "echo $((a)",
        "echo \"$((a) b)\"",
        "echo $(( $((a) b) ))",
        "echo $(( $(( (a) )) ",
        "echo $(echo $((a); b))",
        "echo `echo $((a); b)`",
        "echo ${x:-$((a); b)}",
        "echo $(( \"a ))",
        "echo $(( ${a;id;} ))",
    ] {
        assert!(is_refused(input), "{input:?}");
    }
    for input in ["echo $((a))", "echo $(( (a) ))", "echo $((1)) $((2))"] {
        assert!(!is_refused(input), "{input:?}");
    }
}

#[test]
fn a_function_substitution_hidden_by_a_continuation_is_refused() {
    for input in [
        "echo ${\\\n rm; }",
        "echo ${\\\n\trm; }",
        "echo ${\\\n| rm; }",
        "echo \"${\\\n rm; }\"",
    ] {
        assert_eq!(error_of(input), LexError::LineContinuation, "{input:?}");
    }
}

#[test]
fn a_reserved_word_or_brace_after_a_leading_redirect_is_refused() {
    for input in [
        ">f if a; then b; fi",
        "<f while a; do b; done",
        "2>&1 case x in a) b;; esac",
        ">f time ls",
        ">f ! ls",
        ">f [[ a ]]",
        ">f { a; }",
        ">f for i in a; do b; done",
        "a; >f if b; then c; fi",
    ] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    for input in [">f ls", "a >f b if", "echo if >f", ">f echo { a }"] {
        assert!(
            !matches!(
                lex(input).tokens.last().map(|t| t.kind.clone()),
                Some(TokenKind::Error(_))
            ),
            "{input:?}"
        );
    }
}

#[test]
fn a_pipe_in_a_case_head_is_refused() {
    for input in ["case | in a) b;; esac", "case x | in a) b;; esac"] {
        assert_eq!(error_of(input), LexError::AmbiguousConstruct, "{input:?}");
    }
    assert!(!matches!(
        lex("case x in a|b) c;; esac")
            .tokens
            .last()
            .map(|t| t.kind.clone()),
        Some(TokenKind::Error(_))
    ));
}

/// Whether the tokens end in an error (the top level refuses the input).
fn is_refused_at_top_level(input: &str) -> bool {
    matches!(
        lex(input).tokens.last().map(|t| t.kind.clone()),
        Some(TokenKind::Error(LexError::AmbiguousConstruct))
    )
}

#[test]
fn a_reserved_word_after_a_leading_redirect_is_refused_in_every_position() {
    for input in [
        "! >f if a; then b; fi",
        "a && >f if b; then c; fi",
        "a || >f while b; do c; done",
        "a | >f case x in a) b;; esac",
        "a |& >f { b; }",
        "a & >f if b; then c; fi",
        "a\n>f if b; then c; fi",
        "a;\n>f time ls",
        "2>&1 if a; then b; fi",
        "<f if a; then b; fi",
        "<<<x if a; then b; fi",
        "{fd}>f if a; then b; fi",
        ">>f while a; do b; done",
        ">&2 { a; }",
        "<>f [[ a ]]",
        ">f >g if a; then b; fi",
        "if a; then >f fi; fi",
        ">f if",
    ] {
        assert!(is_refused_at_top_level(input), "{input:?}");
    }
}

#[test]
fn a_word_of_another_shell_that_opens_a_command_is_refused() {
    for word in ["namespace", "repeat", "foreach", "end", "always"] {
        for input in [
            format!("{word} 3 {{ a; }}"),
            format!("a; {word} 3 {{ a; }}"),
            format!("a && {word} x"),
            format!(">f {word} 3 {{ a; }}"),
            format!("2>&1 {word} x"),
            format!("<<<x {word} x"),
        ] {
            assert!(is_refused_at_top_level(&input), "{input:?}");
        }
        // An argument or a name is no command start.
        assert!(!is_refused_at_top_level(&format!("echo {word} x")));
        assert!(!is_refused_at_top_level(&format!("a >f {word}")));
    }
    for word in ["nocorrect", "noglob", "builtin", "command", "exec", "-"] {
        for input in [format!(">f {word} ls"), format!("2>&1 {word} ls")] {
            assert!(is_refused_at_top_level(&input), "{input:?}");
        }
        // The prefix is refused whole: zsh runs the command after it, in a
        // position the driver does not track.
        for input in [
            format!("{word} ls"),
            format!("a; {word} ls"),
            format!("a && {word} repeat 3 echo"),
            format!("time {word} ls"),
            format!("if {word} a; then b; fi"),
        ] {
            assert!(is_refused_at_top_level(&input), "{input:?}");
        }
        assert!(
            !is_refused_at_top_level(&format!("echo {word} ls")),
            "{word}"
        );
    }
}

#[test]
fn a_command_word_with_a_line_continuation_is_refused_at_the_top_level() {
    for input in [
        "repe\\\nat 3 echo a",
        "no\\\nglob repeat 3 echo",
        "\\\nrepeat 3 echo",
        "a; ec\\\nho b",
        "a && l\\\ns",
        "(a); b\\\nc",
        ">f ec\\\nho b",
        "time e\\\ncho",
        "if e\\\ncho; then b; fi",
        "if a; then b; fi; ec\\\nho",
        "case x in a) ec\\\nho;; esac",
        "ec\\\nho",
    ] {
        assert!(is_refused_at_top_level(input), "{input:?}");
    }
    // Arguments, redirection targets and case patterns are no command words.
    for input in [
        "echo a\\\nb",
        "echo >f\\\ng",
        "case x in a\\\nb) c;; esac",
        "echo repe\\\nat",
    ] {
        assert!(!is_refused_at_top_level(input), "{input:?}");
    }
}

#[test]
fn an_assignment_word_at_a_command_start_is_refused_at_the_top_level() {
    for input in [
        "a=1 echo x",
        "a=1",
        "a+=1 echo",
        "a[1]=x echo",
        "_a1=x echo",
        "a=1 nocorrect echo x",
        "a=1 b=2 echo x",
        "a=1 ec\\\nho x",
        "x; a=1 echo",
        "x && a=1 echo",
        ">f a=1 echo",
        "time a=1 echo",
        "if a=1 echo; then b; fi",
        "case x in a) b=1 echo;; esac",
        "(a); b=1 echo",
        "1a=1 echo",
        "é=1 echo",
        "a-b=1 echo",
        "0=1 coproc c { :; }",
        "é=1 function f { :; }",
    ] {
        assert!(is_refused_at_top_level(input), "{input:?}");
    }
    // Arguments, quoted names and non-names are no assignment prefixes.
    for input in [
        "echo a=1",
        "export a=1",
        "echo >f a=1",
        "\"a\"=1 echo",
        "a\\=1 echo",
        "a$b=1 echo",
        "'a'=1 echo",
        "=1 echo",
        "a echo",
        "case a=1 in a=1) b;; esac",
    ] {
        assert!(!is_refused_at_top_level(input), "{input:?}");
    }
}

#[test]
fn function_and_coproc_are_refused_at_every_top_level_command_start() {
    for input in [
        "function f { :; }",
        "coproc c { :; }",
        "coproc",
        "function",
        "coproc c\\\nat",
        "coproc {",
        "coproc { :; }",
        "function {",
        "x; coproc c { :; }",
        "! coproc c { :; }",
        "if a; then coproc c { :; }; fi",
        "echo; function f { :; }",
    ] {
        assert!(is_refused_at_top_level(input), "{input:?}");
    }
    for input in ["echo function", "echo coproc c", "echo a; echo function"] {
        assert!(!is_refused_at_top_level(input), "{input:?}");
    }
}

#[test]
fn a_case_head_with_an_operator_is_refused_in_every_form() {
    for input in [
        "case | in a) b;; esac",
        "case x | in a) b;; esac",
        "case x |\nin a) b;; esac",
        "case x;\nin a) b;; esac",
        "case x\n| in a) b;; esac",
        "case x |",
        "case |",
        "case x &",
        "case x &&\nin a) b;; esac",
        "case x || in a) b;; esac",
        "case x ) in a) b;; esac",
        "a | case x | in a) b;; esac",
    ] {
        assert!(is_refused_at_top_level(input), "{input:?}");
    }
    for input in ["case x in a|b) c;; esac", "case x\nin a) b;; esac"] {
        assert!(!is_refused_at_top_level(input), "{input:?}");
    }
}
