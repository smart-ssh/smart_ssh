//! Redaction of live command output (issue #325, Spec 0106, ADR 0131).
//!
//! The chat shows the output of a running command while it arrives. That
//! live view must never show a secret that the final, redacted result
//! hides. Redacting each chunk (or each line) on its own is not enough: the
//! redactor has patterns that span lines — a private key block, a quoted
//! value with a line break, a key on one line and its value on the next
//! (`password:` / `hunter2`). [`LiveOutputRedactor`] therefore releases text
//! only in whole lines and only when the redaction of those lines is stable:
//!
//! - **Context before:** the lines are redacted together with up to
//!   [`CONTEXT_BYTES`] of already released output (more for an open block
//!   scalar, see below), so a value whose key was
//!   on an earlier line is still recognised.
//! - **Look-ahead after:** at least one further complete line must have
//!   arrived, and the redaction of the released lines must be a prefix of
//!   the redaction of everything received so far — a match that would reach
//!   into the next line keeps the lines back.
//! - **No match across the cut:** the redactor must call the cut settled
//!   ([`OutputRedactor::cut_is_settled`]); equal redacted text alone does not
//!   show that.
//! - **Line end kept:** the released text must end with a line break. A
//!   match that swallows the line end (an unterminated private key block is
//!   masked up to the end of the text) keeps everything from its start back
//!   until the block ends.
//! - **Never revise:** if the new lines change the redaction of the already
//!   shown context, the released block is replaced by one placeholder
//!   instead of its text.
//!
//! - **Block scalars:** the body of a YAML block scalar is masked together
//!   with its key line, so the context is kept back to that line while the
//!   released tail is such a body (the redactor's header rule, decided on the
//!   decoded line, Spec 0095 A8). A body that would need more than
//!   [`MAX_HELD_BYTES`] of context stalls the stream like any other hold.
//!
//! What is held back appears with the final result when the command ends.
//! The last line of a stream therefore only appears live once the next line
//! follows. Above [`MAX_HELD_BYTES`] held back without a stable cut (or kept as
//! context for a block scalar), the live view of that stream stops (fail-safe)
//! — the final result is unaffected.

use super::redactor::{OutputRedactor, REDACTED_PLACEHOLDER};
use super::redactor_key_names::{ends_in_block_header, indent_of};

/// Already released raw output kept as left context for the next release.
pub const CONTEXT_BYTES: usize = 4096;

/// Upper bound for output held back without a stable cut (e.g. an open
/// private key block that never ends) and for the context kept for an open
/// block scalar. Beyond it the stream stops showing
/// live output, so the redaction work per release stays bounded.
pub const MAX_HELD_BYTES: usize = 256 * 1024;

/// How many cut positions (counted from the newest line backwards) a
/// release tries before it waits for more output.
const MAX_CANDIDATES: usize = 3;

/// Live redaction state of one output stream (stdout or stderr) of one
/// running command. Purely in memory, display only.
#[derive(Debug, Default)]
pub struct LiveOutputRedactor {
    /// Tail of the already released raw output, used as left context.
    context: Vec<u8>,
    /// Received raw output not released yet; starts at a line start.
    pending: Vec<u8>,
    stalled: bool,
}

impl LiveOutputRedactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends raw output as it arrives. Ignored once the stream stalled.
    pub fn push(&mut self, bytes: &[u8]) {
        if !self.stalled {
            self.pending.extend_from_slice(bytes);
        }
    }

    /// `true` once more than [`MAX_HELD_BYTES`] were held back without a
    /// stable cut; no further live output for this stream.
    pub fn is_stalled(&self) -> bool {
        self.stalled
    }

    /// Returns the redacted text that may be shown now (possibly empty) and
    /// removes it from the pending output. See the module documentation for
    /// the rules.
    pub fn release(&mut self, redactor: &dyn OutputRedactor) -> String {
        if self.stalled {
            return String::new();
        }
        let ends = line_ends(&self.pending);
        let n = ends.len();
        if n >= 2 {
            let context_red = redact(redactor, &self.context, &[]);
            let text = decode(&self.context, &self.pending[..ends[n - 1]]);
            let full = redactor.redact_text(&text);
            for k in (1..n).rev().take(MAX_CANDIDATES) {
                let cut = ends[k - 1];
                let candidate = redact(redactor, &self.context, &self.pending[..cut]);
                if !(candidate.ends_with('\n') || candidate.ends_with('\r'))
                    || !full.starts_with(&candidate)
                    || !redactor
                        .cut_is_settled(&text, decode(&self.context, &self.pending[..cut]).len())
                {
                    continue;
                }
                let released = match candidate.strip_prefix(context_red.as_str()) {
                    Some(new_part) => new_part.to_string(),
                    // The new lines change how the already shown context
                    // is redacted — it cannot be taken back, so the new
                    // block is masked as a whole.
                    None => format!("{REDACTED_PLACEHOLDER}\n"),
                };
                let lines: Vec<u8> = self.pending.drain(..cut).collect();
                self.context.extend_from_slice(&lines);
                if !trim_context(&mut self.context) {
                    // An open block scalar is longer than the context may
                    // grow: stop showing live output instead of showing its
                    // body unmasked.
                    self.stall();
                }
                return released;
            }
        }
        if self.pending.len() > MAX_HELD_BYTES {
            self.stall();
        }
        String::new()
    }

    /// Stops the live output of this stream and frees what it held.
    fn stall(&mut self) {
        self.stalled = true;
        self.pending = Vec::new();
        self.context = Vec::new();
    }
}

fn redact(redactor: &dyn OutputRedactor, context: &[u8], lines: &[u8]) -> String {
    redactor.redact_text(&decode(context, lines))
}

/// `context` and `lines` as the redactor gets them.
fn decode(context: &[u8], lines: &[u8]) -> String {
    let mut text = Vec::with_capacity(context.len() + lines.len());
    text.extend_from_slice(context);
    text.extend_from_slice(lines);
    // Lines are cut only at `\n`/`\r`, which never occur inside a UTF-8
    // sequence — lossy decoding therefore sees complete sequences only.
    String::from_utf8_lossy(&text).into_owned()
}

/// End positions (exclusive) of all complete lines. A line ends with `\n`,
/// `\r\n` or a lone `\r` (progress output). A trailing `\r` is not yet a
/// line end: a following `\n` may still arrive in the next chunk.
fn line_ends(data: &[u8]) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'\n' => ends.push(i + 1),
            b'\r' => match data.get(i + 1) {
                Some(b'\n') => {}
                Some(_) => ends.push(i + 1),
                None => break,
            },
            _ => {}
        }
        i += 1;
    }
    ends
}

/// Keeps at most [`CONTEXT_BYTES`] of the released tail, starting at a line
/// start when the tail contains one. The cut moves further back, up to the
/// key line, while the tail is the body of a YAML block scalar (Spec 0095,
/// A8): the body is masked only together with its key line. Returns `false`
/// when that would keep more than [`MAX_HELD_BYTES`].
fn trim_context(context: &mut Vec<u8>) -> bool {
    if context.len() <= CONTEXT_BYTES {
        return true;
    }
    let mut start = context.len() - CONTEXT_BYTES;
    if let Some(pos) = context[start..context.len() - 1]
        .iter()
        .position(|b| *b == b'\n' || *b == b'\r')
    {
        start += pos + 1;
    }
    let start = block_scalar_start(context, start);
    if context.len() - start > MAX_HELD_BYTES {
        return false;
    }
    context.drain(..start);
    true
}

/// One view of the redactor: whether it removes the escape sequences and
/// whether it removes the format characters.
type LineView = (bool, bool);

/// The views the redactor masks the union of (`terminal_escapes`).
const LINE_VIEWS: [LineView; 4] = [(false, false), (true, true), (true, false), (false, true)];

/// How `view` sees a line of the context: its indentation (`None` for a blank
/// line) and whether it ends in a block scalar header.
fn seen_as(line: &[u8], (strip_escapes, strip_format): LineView) -> (Option<usize>, bool) {
    let text = super::terminal_escapes::strip(line, strip_escapes, strip_format);
    (indent_of(&text), ends_in_block_header(&text))
}

/// The line start from which the context has to be kept: `start` itself, or
/// the start of the outermost block scalar header line that the tail from
/// `start` on may be the body of (a line that is less indented than the key
/// line ends the block, so only deeper lines can belong to one). The redactor
/// masks a block in each of its [`LINE_VIEWS`] and shows the union, so each
/// view is followed on its own and the earliest start wins.
fn block_scalar_start(context: &[u8], start: usize) -> usize {
    // A tail that begins inside a line is judged by the whole line.
    let from = context[..start]
        .iter()
        .rposition(|b| *b == b'\n' || *b == b'\r')
        .map_or(0, |p| p + 1);
    LINE_VIEWS
        .into_iter()
        .filter_map(|view| header_line(context, from, view))
        .min()
        .map_or(start, |header| header.min(start))
}

/// The start of the outermost block scalar header line behind which the lines
/// from `from` on are indented deeper, as `view` sees them.
fn header_line(context: &[u8], from: usize, view: LineView) -> Option<usize> {
    // A blank-only tail has no limit yet: the next lines may still be the
    // body of the header in front of it.
    let mut limit = context[from..]
        .split(|b| *b == b'\n' || *b == b'\r')
        .filter_map(|line| seen_as(line, view).0)
        .min()
        .unwrap_or(usize::MAX);
    if limit == 0 {
        return None;
    }
    // The first line of the tail is kept whole, so its own header counts.
    let first = context[from..]
        .split(|b| *b == b'\n' || *b == b'\r')
        .next()
        .unwrap_or_default();
    let mut found = seen_as(first, view).1.then_some(from);
    // Lines before `from`, newest first.
    let mut end = from;
    while end > 0 {
        let begin = context[..end - 1]
            .iter()
            .rposition(|b| *b == b'\n' || *b == b'\r')
            .map_or(0, |p| p + 1);
        let (indent, header) = seen_as(&context[begin..end - 1], view);
        if let Some(indent) = indent.filter(|i| *i < limit) {
            if header {
                found = Some(begin);
            }
            if indent == 0 {
                break;
            }
            limit = indent;
        }
        end = begin;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::DefaultOutputRedactor;
    use crate::ssh::CommandOutput;

    fn final_redaction(raw: &str) -> String {
        let output = CommandOutput {
            stdout: raw.as_bytes().to_vec(),
            stderr: Vec::new(),
            exit_code: Some(0),
            truncated: false,
        };
        String::from_utf8(DefaultOutputRedactor::new().redact(&output).stdout).unwrap()
    }

    /// Feeds `raw` in chunks of `chunk` bytes, releasing after every chunk,
    /// and returns everything the live view showed.
    fn live_view(raw: &str, chunk: usize) -> String {
        let redactor = DefaultOutputRedactor::new();
        let mut live = LiveOutputRedactor::new();
        let mut shown = String::new();
        for part in raw.as_bytes().chunks(chunk) {
            live.push(part);
            shown.push_str(&live.release(&redactor));
        }
        shown
    }

    /// Every chunk size, so each secret is also split at every position.
    fn assert_never_shows(raw: &str, secret: &str) {
        assert!(
            !final_redaction(raw).contains(secret),
            "precondition: the final result masks {secret:?}"
        );
        for chunk in 1..=raw.len() {
            let shown = live_view(raw, chunk);
            assert!(
                !shown.contains(secret),
                "chunk size {chunk}: live view showed {secret:?}: {shown:?}"
            );
        }
    }

    #[test]
    fn test_lines_are_released_once_the_next_line_arrives() {
        let redactor = DefaultOutputRedactor::new();
        let mut live = LiveOutputRedactor::new();
        live.push(b"1\n");
        assert_eq!(live.release(&redactor), "");
        live.push(b"2\n");
        assert_eq!(live.release(&redactor), "1\n");
        live.push(b"3\n4\n");
        assert_eq!(live.release(&redactor), "2\n3\n");
    }

    #[test]
    fn test_partial_lines_are_never_released() {
        let redactor = DefaultOutputRedactor::new();
        let mut live = LiveOutputRedactor::new();
        live.push(b"a\nb\npartial AKIA");
        assert_eq!(live.release(&redactor), "a\n");
        live.push(b"1234");
        assert_eq!(live.release(&redactor), "");
    }

    #[test]
    fn test_carriage_return_ends_a_progress_line() {
        let redactor = DefaultOutputRedactor::new();
        let mut live = LiveOutputRedactor::new();
        live.push(b"10%\r20%\r30%");
        assert_eq!(live.release(&redactor), "10%\r");
    }

    #[test]
    fn test_crlf_counts_as_one_line_end() {
        assert_eq!(line_ends(b"a\r\nb\r\n"), vec![3, 6]);
        assert_eq!(line_ends(b"a\r"), Vec::<usize>::new());
        assert_eq!(line_ends(b"a\rb"), vec![2]);
    }

    #[test]
    fn test_multibyte_characters_split_across_chunks_stay_intact() {
        let shown = live_view("Grüße ✓\nnächste Zeile\nende\n", 1);
        assert_eq!(shown, "Grüße ✓\nnächste Zeile\n");
    }

    #[test]
    fn test_single_line_secret_is_masked_at_every_split() {
        assert_never_shows(
            "start\naws key AKIAIOSFODNN7EXAMPLE here\nnext\nend\n",
            "AKIAIOSFODNN7EXAMPLE",
        );
    }

    #[test]
    fn test_value_on_the_line_after_its_key_is_masked() {
        // `password:` alone on one line, the value on the next one.
        assert_never_shows(
            "config\npassword:\nhunter2secret\nmore\nend\n",
            "hunter2secret",
        );
    }

    #[test]
    fn test_value_after_blank_lines_is_masked_through_the_context() {
        assert_never_shows(
            "config\npassword:\n\n\n\nhunter2secret\nmore\nend\n",
            "hunter2secret",
        );
    }

    #[test]
    fn test_private_key_block_is_never_shown() {
        let raw = "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\nQUJDREVGR0hJSktMTU5PUA\n-----END OPENSSH PRIVATE KEY-----\nafter\nend\n";
        assert_never_shows(raw, "b3BlbnNzaC1rZXktdjEAAAAA");
        assert_never_shows(raw, "QUJDREVGR0hJSktMTU5PUA");
        let shown = live_view(raw, 7);
        assert!(shown.starts_with("before\n"), "{shown:?}");
        assert!(shown.ends_with("after\n"), "{shown:?}");
    }

    #[test]
    fn test_unterminated_private_key_block_is_held_back() {
        let redactor = DefaultOutputRedactor::new();
        let mut live = LiveOutputRedactor::new();
        live.push(b"before\n-----BEGIN RSA PRIVATE KEY-----\nMIIEsecretbody\nmore body\n");
        let shown = live.release(&redactor);
        assert_eq!(shown, "before\n");
        live.push(b"MIIEanotherbody\n");
        assert_eq!(live.release(&redactor), "");
    }

    #[test]
    fn test_quoted_value_spanning_two_lines_is_masked() {
        // A quoted command-line password with a line break: only the
        // closing quote on the next line makes the earlier part a match.
        let raw = "$ sshpass -p 'firstHalf\nsecondHalf' ssh host\nok\nend\n";
        assert_never_shows(raw, "firstHalf");
        assert_never_shows(raw, "secondHalf");
    }

    #[test]
    fn test_stream_stalls_when_too_much_is_held_back() {
        let redactor = DefaultOutputRedactor::new();
        let mut live = LiveOutputRedactor::new();
        live.push(b"-----BEGIN PRIVATE KEY-----\n");
        let body = "QUJD\n".repeat(MAX_HELD_BYTES / 5 + 10);
        live.push(body.as_bytes());
        assert_eq!(live.release(&redactor), "");
        assert!(live.is_stalled());
        live.push(b"-----END PRIVATE KEY-----\nafter\nend\n");
        assert_eq!(live.release(&redactor), "");
    }

    #[test]
    fn test_context_is_trimmed_to_a_line_start() {
        let mut context = b"x".repeat(CONTEXT_BYTES).to_vec();
        context.extend_from_slice(b"\nlast line\n");
        trim_context(&mut context);
        assert_eq!(context, b"last line\n");
    }

    #[test]
    fn test_block_scalar_longer_than_the_context_is_never_shown() {
        // The body is longer than `CONTEXT_BYTES`: the key line leaves the
        // plain context long before the body ends.
        let mut raw = String::from("app:\n  password: |\n");
        for i in 0..400 {
            raw.push_str(&format!("    blockword{i} filler filler\n"));
        }
        raw.push_str("  next: visible\nend\n");
        assert!(raw.len() > 3 * CONTEXT_BYTES);
        assert!(!final_redaction(&raw).contains("blockword"));
        for chunk in [7, 100, 1000, 100_000] {
            let shown = live_view(&raw, chunk);
            assert!(
                !shown.contains("blockword"),
                "chunk size {chunk}: live view showed the block body"
            );
            assert!(shown.contains("next: visible"), "chunk size {chunk}");
        }
    }

    /// The header forms, colours and format characters of the redactor's header
    /// rule are decided on the decoded line, so a long body is never shown for any of them.
    #[test]
    fn test_block_scalar_header_forms_and_colours_are_never_shown_live() {
        for header in [
            "  password: |2",
            "  password: >+ # note",
            "  db_password_file: |",
            // Issue #1956: a format character in the header line.
            "  password: |\u{200B}",
            "  \x1b[1mpassword\x1b[0m: |",
            "\x1b[32m  password:\x1b[m |-\x1b[K",
            "  SECRET_KEY: >-",
            "  \x1b]0;t\x07password: |",
        ] {
            let mut raw = format!("app:\n{header}\n");
            for i in 0..400 {
                raw.push_str(&format!("    blockword{i} filler filler\n"));
            }
            raw.push_str("  next: visible\nend\n");
            assert!(!final_redaction(&raw).contains("blockword"), "{header:?}");
            for chunk in [7, 100, 1000, 100_000] {
                let shown = live_view(&raw, chunk);
                assert!(
                    !shown.contains("blockword"),
                    "{header:?}, chunk size {chunk}: live view showed the block body"
                );
            }
        }
    }

    /// Issue #1956: headers that combine an escape sequence with a format
    /// character, with a body longer than the context limit.
    #[test]
    fn test_block_scalar_headers_with_escapes_and_format_characters() {
        for (header, indent) in [
            ("  \x1b[1mpassword\x1b[0m: |\u{200B}", "    "),
            // Seen only with the escape sequences removed and the format
            // characters kept: the latter take the header's indentation.
            ("\u{200B}  password: \x1b[m|", "  "),
            // Seen only the other way round: the sequence takes the
            // indentation, the format character hides the header.
            ("\x1b[m  password: |\u{200B}", "  "),
        ] {
            let mut raw = format!("app:\n{header}\n");
            for i in 0..200 {
                raw.push_str(&format!("{indent}blockword{i} filler filler\n"));
            }
            raw.push_str("next: visible\nend\n");
            assert!(raw.len() > CONTEXT_BYTES + 1000);
            assert!(!final_redaction(&raw).contains("blockword"), "{header:?}");
            for chunk in [97, 1000] {
                let shown = live_view(&raw, chunk);
                assert!(
                    !shown.contains("blockword"),
                    "{header:?}, chunk size {chunk}: live view showed the block body"
                );
            }
        }
    }

    /// The live view must not show `word`, which the final result masks, for
    /// any of the chunk sizes.
    fn assert_live_never_shows(raw: &str, word: &str) {
        assert!(!final_redaction(raw).contains(word), "precondition");
        for chunk in [97, 1000, 4000] {
            let shown = live_view(raw, chunk);
            assert!(
                !shown.contains(word),
                "chunk size {chunk}: live view showed {word:?}"
            );
        }
    }

    fn filler_lines(prefix: &str, count: usize) -> String {
        (0..count)
            .map(|i| format!("{prefix}blockword{i} filler filler filler\n"))
            .collect()
    }

    /// Body lines that start with a colour code are a body in the stripped
    /// view only; the raw view alone would end the block at the first one.
    #[test]
    fn test_block_scalar_body_lines_with_a_leading_escape_are_never_shown() {
        let raw = format!(
            "app:\n  password: |\n{}  next: visible\nend\n",
            filler_lines("\x1b[0m    ", 300)
        );
        assert_live_never_shows(&raw, "blockword299");
    }

    /// The tail of the context starts inside one very long body line.
    #[test]
    fn test_block_scalar_after_a_very_long_body_line_is_never_shown() {
        let raw = format!(
            "password: |\n    {}\n{}  next: visible\nend\n",
            "x".repeat(2 * CONTEXT_BYTES),
            filler_lines("    ", 3)
        );
        assert_live_never_shows(&raw, "blockword2");
    }

    /// Only blank lines are left of the context, the body follows.
    #[test]
    fn test_block_scalar_after_a_blank_tail_is_never_shown() {
        let raw = format!(
            "password: |\n    first\n{}{}  next: visible\nend\n",
            "\n".repeat(CONTEXT_BYTES + 100),
            filler_lines("    ", 3)
        );
        assert_live_never_shows(&raw, "blockword2");
    }

    /// An inner header whose body ends with lines of the outer block.
    #[test]
    fn test_block_scalar_nested_in_another_one_is_never_shown() {
        let raw = format!(
            "password: |\n  secret: |\n{}  tailword\n  more\nnext: visible\nend\n",
            filler_lines("    ", 300)
        );
        assert_live_never_shows(&raw, "tailword");
    }

    #[test]
    fn test_block_scalar_beyond_the_hold_limit_stalls_the_live_view() {
        let mut raw = String::from("password: |\n");
        while raw.len() < 2 * MAX_HELD_BYTES {
            raw.push_str("  blockword filler filler filler filler\n");
        }
        let shown = live_view(&raw, 10_000);
        assert!(!shown.contains("blockword"));
    }

    /// Crafted output of repeated keys is masked in the live view as in the
    /// final result: the budget of the nested-key search is counted per line,
    /// so it does not depend on where the view starts, and past it the rest of
    /// the line of the key is masked.
    #[test]
    fn test_live_view_of_repeated_keys_is_masked_like_the_final_result() {
        let word = "apiKey=".repeat(580);
        let raw = format!("{word}\n").repeat(40);
        let shown = live_view(&raw, 4096);
        assert!(!shown.contains("apiKey=apiKey"), "unmasked values");
        // The last line appears only with the final result.
        let last = final_redaction(&raw);
        assert!(
            last.starts_with(&shown),
            "live view differs from the result"
        );
        assert!(shown.lines().count() >= 38, "{}", shown.lines().count());
    }

    /// The work of the live view on the reported shape (about 1 MB of lines of
    /// repeated keys, chunks of 4096 bytes) is counted, not timed. Each release
    /// redacts a few views of a few lines, and each line is charged at most
    /// twice its own length plus one key, but at least 512 bytes (values searched again, plus a cost per key), so
    /// the work is a small multiple of the text. With only a cap per line of
    /// 32 KB the same shape counts about 50 million, and without a budget about
    /// 1.8 billion. The per-line counting itself is proved by the tests of
    /// `redactor_key_names` and the next test.
    #[test]
    fn test_live_view_work_on_crafted_repeated_keys_is_bounded() {
        let raw = format!("{}\n", "apiKey=".repeat(580)).repeat(260);
        assert!(raw.len() > 1_000_000);
        super::super::redactor_key_names::work_count::take();
        let shown = live_view(&raw, 4096);
        let searched = super::super::redactor_key_names::work_count::take();
        assert!(!shown.contains("apiKey=apiKey"), "unmasked values");
        assert!(shown.lines().count() >= 258, "{}", shown.lines().count());
        // The live view redacts each line a few times (window and context):
        // about 6 times the text at this head, 8 or more times the text with
        // a budget that only the cap of 32 KB bounds.
        let bound = 8 * raw.len();
        assert!(searched > 0 && searched <= bound, "{searched} > {bound}");
    }

    /// After many lines of nested keys the next line is redacted the same in
    /// the live view and in the final result: the live view starts at a later
    /// line than the final result, and what a line shows does not depend on the
    /// lines in front of it.
    #[test]
    fn test_live_view_after_many_lines_of_nested_keys_matches_the_final_result() {
        let busy = format!("{}z\n", "apiKey=".repeat(15)).repeat(200);
        let raw = format!(
            "{busy}apiKey={} visible words\nnext line\nlast line\n",
            "z".repeat(300)
        );
        let result = final_redaction(&raw);
        assert!(result.contains("visible words"), "{result:?}");
        for chunk in [97, 1000, 4096] {
            let shown = live_view(&raw, chunk);
            assert!(shown.contains("visible words"), "chunk {chunk}");
            assert!(
                result.starts_with(&shown),
                "chunk {chunk}: differs from the result"
            );
        }
    }

    #[test]
    fn test_released_text_equals_final_result_for_plain_output() {
        let raw: String = (0..200).map(|i| format!("line {i}\n")).collect();
        let shown = live_view(&raw, 13);
        let all_but_last: String = (0..199).map(|i| format!("line {i}\n")).collect();
        assert_eq!(shown, all_but_last);
    }

    #[test]
    fn test_coloured_secret_across_chunks_is_never_shown_nor_half_escape() {
        let raw = "ok\n\x1b[01;31m\x1b[Kpassword \x1b[m\x1b[K= hunter2\nnext\nmore\n";
        assert_never_shows(raw, "hunter2");
        for chunk in 1..=raw.len() {
            let shown = live_view(raw, chunk);
            assert!(!shown.contains('\u{1b}'), "chunk {chunk}: {shown:?}");
            assert!(!shown.contains("[01;31m"), "chunk {chunk}: {shown:?}");
            assert!(!shown.contains("[K"), "chunk {chunk}: {shown:?}");
        }
    }

    /// Issue #1951 inputs the rule list already masks: a keyword glued to
    /// the right of other text, and empty keys in front of the filled one.
    /// Guards that the combined redactor keeps masking them in the final
    /// result and, at every chunk size, in the live view.
    #[test]
    fn test_glued_keyword_and_empty_keys_never_show_the_value() {
        let token = format!("{}_{}", "ghp", "Secret123");
        for (raw, secret) in [
            (
                "foo=SECRETVALUEtoken=xyz\nnext\nmore\n".to_string(),
                "xyz".to_string(),
            ),
            (
                "X=abcPASSWORD=hunter2\nnext\nmore\n".to_string(),
                "hunter2".to_string(),
            ),
            (
                format!(
                    "environment:\n  DB_PASSWORD:\n  TOKEN:\n  GITHUB_TOKEN: {token}\nnext\nmore\n"
                ),
                token,
            ),
        ] {
            assert_never_shows(&raw, &secret);
        }
    }
}
