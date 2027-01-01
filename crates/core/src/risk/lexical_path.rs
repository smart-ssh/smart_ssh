//! Lexical path normalisation for the secret-path checks, in one pass over the
//! text: `//` → `/`, `/./` → `/`, `x/../` → `` (purely lexical).

use super::classifier::word_value;

/// Normalises path-like parts inside whole command text. A component with a
/// shell separator in it is not resolved (`credentials</../dev/null` must not
/// drop `credentials`). Deliberately separate from the path normaliser of the
/// filter/execution path, `filter::normalize_lexical_path`, which takes one
/// path string.
pub(super) fn normalize_path(text: &str) -> String {
    normalize(text, is_shell_separator, false)
}

/// [`normalize_path`] for one word after quote removal: blanks and shell
/// operators are ordinary characters of its path components there.
pub(super) fn normalize_word_path(word: &str) -> String {
    normalize(word, |_| false, false)
}

fn is_shell_separator(c: char) -> bool {
    c.is_whitespace() || "<>|&;()".contains(c)
}

/// The path with the descriptor directory `dev/fd` followed by `..` read as
/// what it is, the process's own `/proc` directory. `None` if that changes
/// nothing. Checked in addition to the plain form, never instead of it.
pub(super) fn descriptor_form(path: &str) -> Option<String> {
    if !path.contains("fd") || !path.contains("..") {
        return None;
    }
    let rewritten = normalize(path, |_| false, true);
    (rewritten != normalize_word_path(path)).then_some(rewritten)
}

fn normalize(text: &str, ends_name: fn(char) -> bool, descriptor: bool) -> String {
    let mut kept: Vec<&str> = Vec::new();
    let mut components = text.split('/').enumerate().peekable();
    while let Some((index, component)) = components.next() {
        let last = components.peek().is_none();
        if matches!(component, "" | ".") && index > 0 && !last {
            continue;
        }
        if component == ".." {
            if descriptor && kept.ends_with(&["dev", "fd"]) {
                kept.truncate(kept.len() - 2);
                kept.extend(["proc", "self", "fd"]);
            }
            let removable = kept
                .last()
                .is_some_and(|name| !matches!(*name, "" | "..") && !name.contains(ends_name));
            if removable {
                kept.pop();
                // A run of three or more slashes after a removal at the start
                // leaves the path absolute (`a/..///etc` → `/etc`).
                let mut following = components.clone();
                let run = following.next().is_some_and(|(_, c)| c.is_empty())
                    && following.next().is_some_and(|(_, c)| c.is_empty())
                    && following.next().is_some();
                if last || (kept.is_empty() && run) {
                    kept.push("");
                }
                continue;
            }
        }
        kept.push(component);
    }
    kept.join("/")
}

/// The paths a word can name: the value behind the first `=` (`if=x`), the
/// whole word when `=` is part of the path, and for each the
/// [`descriptor_form`]. An option (`--file=x`) is no path as a whole.
pub(super) fn word_paths(word: &str) -> Vec<String> {
    let value = word_value(word);
    let mut paths = vec![value.to_string()];
    if value != word && !word.starts_with('-') {
        paths.push(word.to_string());
    }
    let rewritten: Vec<String> = paths.iter().filter_map(|p| descriptor_form(p)).collect();
    paths.extend(rewritten);
    paths
}

/// An option without a value: no path of its own.
pub(super) fn is_bare_option(word: &str) -> bool {
    word.starts_with('-') && !word.contains('=')
}

#[cfg(test)]
mod tests {
    use super::{descriptor_form, normalize_path, normalize_word_path};
    use proptest::prelude::*;

    /// The former implementation: one regex pass per removed parent step.
    fn repeated_passes(text: &str) -> String {
        let parent =
            regex::Regex::new(r"(?P<keep>^|/)(?P<name>[^/\s<>|&;()]+)/\.\.(?:/|$)").unwrap();
        let mut current = text.to_string();
        loop {
            let mut next = current.replace("//", "/").replace("/./", "/");
            if let Some(caps) = parent
                .captures_iter(&next)
                .find(|caps| &caps["name"] != "..")
            {
                let whole = caps.get(0).unwrap();
                let keep = caps["keep"].to_string();
                next = format!("{}{keep}{}", &next[..whole.start()], &next[whole.end()..]);
            }
            if next == current {
                return current;
            }
            current = next;
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4000))]
        #[test]
        fn one_pass_gives_the_same_result_as_repeated_passes(
            parts in proptest::collection::vec(
                prop_oneof![Just("/"), Just("."), Just(".."), Just("a"), Just(" "), Just(";")],
                0..16,
            )
        ) {
            let path = parts.concat();
            // Longer runs of slashes: see `a_run_of_slashes_after_a_removal`.
            prop_assume!(!path.contains("///"));
            prop_assert_eq!(normalize_path(&path), repeated_passes(&path));
        }
    }

    #[test]
    fn a_run_of_slashes_after_a_removal() {
        for path in ["a/..///etc/shadow", "./..///etc/shadow"] {
            assert_eq!(normalize_path(path), "/etc/shadow", "{path}");
            assert_eq!(repeated_passes(path), "/etc/shadow", "{path}");
        }
    }

    #[test]
    fn operators_are_part_of_a_word() {
        assert_eq!(normalize_word_path("/etc/a;b/../shadow"), "/etc/shadow");
        assert_eq!(normalize_path("/etc/a;b/../shadow"), "/etc/a;b/../shadow");
    }

    #[test]
    fn the_descriptor_directory_leads_into_proc() {
        for path in [
            "/dev/fd/../environ",
            "/dev//fd/./../environ",
            "/dev/x/../fd/../environ",
        ] {
            assert_eq!(
                descriptor_form(path).as_deref(),
                Some("/proc/self/environ"),
                "{path}"
            );
        }
        assert_eq!(descriptor_form("/dev/fd/1"), None);
    }
}
