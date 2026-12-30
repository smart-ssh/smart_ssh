//! Known secret values beside the patterns (issue #2334): the result is never
//! masked less than by masking the literal values first and running the
//! patterns on that text.

use regex::Regex;

use super::REDACTED_PLACEHOLDER;
use super::{mask_literal_values, DefaultOutputRedactor, KnownSecrets, OutputRedactor};

/// The parts the generated inputs and known values are put together from.
const PARTS: &[&str] = &[
    "password",
    "passwd",
    "token",
    "api_key",
    "secret",
    "key",
    "Bearer",
    "Authorization",
    "Basic",
    "=",
    ": ",
    ":",
    " ",
    "  ",
    "\n",
    "\t",
    "'",
    "\"",
    "@",
    "/",
    "//",
    "?",
    "&",
    ",",
    ";",
    "|",
    "-",
    "--",
    "_",
    ".",
    "$",
    "{",
    "}",
    "[",
    "]",
    "postgres",
    "://",
    "bob",
    "db",
    "mysql ",
    "-p",
    "sshpass ",
    "curl ",
    "-u ",
    "AKIA",
    "ABCDEFGHIJKLMNOP",
    "ghp_",
    "sk-ant-",
    "Sup3rS3cretValue99",
    "zz9",
    "pa ss",
    "abc",
    "x",
    "1",
    "-----BEGIN ",
    "PRIVATE KEY-----",
    "-----END ",
    "\u{1b}[31m",
    "\u{1b}[0m",
    "\u{1b}",
    "ü",
];

/// A small deterministic generator (xorshift), so a failure repeats.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % n as u64).unwrap()
    }

    fn text(&mut self, parts: usize) -> String {
        (0..=self.below(parts))
            .map(|_| PARTS[self.below(PARTS.len())])
            .collect()
    }
}

/// `true` if every readable character of `text` is, in order, readable in
/// `other` as well. Placeholders do not count, nor do the separators that rules
/// write themselves (`${scheme}://${user}:[REDACTED]@`).
fn readable_in(text: &str, other: &str) -> bool {
    let visible = |s: &str| -> String {
        s.replace(REDACTED_PLACEHOLDER, "")
            .chars()
            .filter(|c| !"=:/@'\"".contains(*c))
            .collect()
    };
    let other = visible(other);
    let mut other = other.chars();
    visible(text).chars().all(|c| other.any(|o| o == c))
}

/// Masking `literals` first and then running the patterns.
fn literals_first(redactor: &dyn OutputRedactor, input: &str, literals: &[&str]) -> String {
    let masked = mask_literal_values(input.as_bytes(), literals);
    redactor.redact_text(&String::from_utf8_lossy(&masked))
}

const CASES: usize = 10_000;

#[test]
fn known_values_never_mask_less_than_masking_them_first() {
    let mut random = Random(0x2334_2334_2334_2334);
    // A sudo password is compiled into the pattern and matched anywhere, but
    // not masked in front. Few of them, as compiling the rules is slow.
    let redactors: Vec<_> = [None, Some("password"), Some("pa ss"), Some("abc=")]
        .into_iter()
        .map(|sudo: Option<&str>| {
            let patterns = sudo.map(|s| Regex::new(&regex::escape(s)).unwrap());
            (
                sudo,
                DefaultOutputRedactor::with_extra_patterns(patterns.into_iter().collect()),
            )
        })
        .collect();
    for case in 0..CASES {
        let input = random.text(14);
        let mut literals: Vec<String> = (0..=random.below(3))
            .map(|_| match random.below(2) {
                0 => random.text(3),
                _ => {
                    let chars: Vec<char> = input.chars().collect();
                    let from = random.below(chars.len());
                    let len = 1 + random.below(12);
                    chars.iter().skip(from).take(len).collect()
                }
            })
            .collect();
        // A value inside the placeholder would cut placeholders apart.
        literals.retain(|v| !REDACTED_PLACEHOLDER.contains(v.as_str()));
        literals.sort_by_key(|v| std::cmp::Reverse(v.len()));
        let literals: Vec<&str> = literals.iter().map(String::as_str).collect();
        let (sudo, redactor) = &redactors[random.below(redactors.len())];
        let mut anywhere = literals.clone();
        anywhere.extend(*sudo);
        let known = KnownSecrets {
            anywhere: &anywhere,
            in_front: &literals,
        };

        let shown = redactor.redact_text_knowing(&input, known);
        let before = literals_first(redactor, &input, &literals);
        assert!(
            readable_in(&shown, &before),
            "case {case}: input {input:?}, literals {literals:?}, sudo {sudo:?}\n\
             shown  {shown:?}\nbefore {before:?}"
        );
    }
}

/// A pattern takes the unknown secret into its value only over the placeholder
/// of the known one, which only the view with the value masked in front shows.
/// Each case is `(input, known value)`.
const CONTEXT_CASES: &[(&str, &str)] = &[
    ("password=pw ;Unknown99x", "pw "),
    ("secret: | ;Unknown99x", "| "),
    ("token=Bearer ;Unknown99x", "Bearer "),
    ("secret=a b;Unknown99x", "a b"),
    ("secret=(x) ;Unknown99x", "(x) "),
];

#[test]
fn a_secret_next_to_a_known_value_stays_masked_in_text_and_output() {
    let redactor = DefaultOutputRedactor::new();
    for &(input, value) in CONTEXT_CASES {
        let values = [value];
        let known = KnownSecrets {
            anywhere: &values,
            in_front: &values,
        };
        let text = redactor.redact_text_knowing(input, known);
        assert!(!text.contains("Unknown99x"), "{input:?}: {text:?}");
        let output = redactor.redact_knowing(
            &crate::ssh::CommandOutput {
                stdout: input.into(),
                stderr: format!("\u{1b}[31m{input}\u{1b}[0m").into(),
                exit_code: Some(0),
                truncated: false,
            },
            known,
        );
        for stream in [output.stdout, output.stderr] {
            let stream = String::from_utf8_lossy(&stream);
            assert!(!stream.contains("Unknown99x"), "{input:?}: {stream:?}");
        }
    }
}
