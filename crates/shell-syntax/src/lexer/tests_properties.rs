//! Property tests: the tokenizer terminates, never panics, covers the input
//! and does work linear in its length.

use super::tests::assert_covers;
use super::*;
use proptest::prelude::*;

/// Characters that matter to the tokenizer, so random inputs hit its rules.
const ALPHABET: &[&str] = &[
    "a", "b", " ", "\t", "\n", "\r", "\\", "'", "\"", "`", "$", "(", ")", "{", "}", "[", "]", "<",
    ">", "&", "|", ";", "#", "~", "*", "?", "=", ":", "-", "!", "@", ",", "/", "%", "^", "0", "1",
    "é", "\u{200b}", "<<", "$(", "${", "$((", "))", ";;", "EOF", "case", "in", "esac", "<<EOF\n",
    "\\\n",
];

/// The work allowed per input byte. Each byte is read once; the inside of
/// backticks and unquoted here-document bodies a second time (a body inside
/// the expansions of a body once more), and the rewinds of `$((` that is not
/// arithmetic add at most the input length. These stack in the worst case.
const C: usize = 12;

fn check(input: &str) {
    let mut lexer = Lexer::new(input, DialectSet::BASH);
    let tokens = lexer.top_level();
    assert_covers(input, &tokens);
    assert!(
        lexer.work() <= C * input.len() + 16,
        "{input:?}: work {} for {} bytes",
        lexer.work(),
        input.len()
    );
    for flag in lexer.take_flags() {
        assert!(input.is_char_boundary(flag.pos));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn arbitrary_text(input in ".{0,2000}") {
        check(&input);
    }

    #[test]
    fn shell_alphabet(pieces in proptest::collection::vec(proptest::sample::select(ALPHABET), 0..400)) {
        check(&pieces.concat());
    }

}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn large_shell_input(pieces in proptest::collection::vec(proptest::sample::select(ALPHABET), 40_000..44_000)) {
        check(&pieces.concat());
    }
}
