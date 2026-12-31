//! [`RedactedContext`]: the only request type an [`AiProvider`](super::AiProvider)
//! accepts (issue #833, security invariant 11).
//!
//! A raw [`SessionContext`] has public fields and can be built anywhere. This
//! wrapper has private fields and no `Deserialize`/`Default`, so a request can
//! only come from one of two constructors (plus the test-only ones):
//!
//! - [`RedactedContext::seal`]: the general entry point. Seals extension
//!   parts, then re-applies redaction to every part of the history.
//!   [`RedactedContext::seal_with_text_boundary`] is the same path with one
//!   extra parameter (a split point inside a text), not a separate one.
//!   [`RedactedContext::seal_plain`] is the same without an extension sealer.
//! - [`RedactedContext::unredacted_command_for_second_opinion`]: the single
//!   named exception (see its doc comment).
//!
//! ```compile_fail
//! use ssh_manager_core::ai::{RedactedContext, SessionContext};
//! // private fields: no struct literal outside the core
//! let _ = RedactedContext {
//!     inner: SessionContext {
//!         system_context: String::new(),
//!         history: Vec::new(),
//!         available_actions: Vec::new(),
//!         max_tokens_hint: None,
//!     },
//! };
//! ```

use std::convert::Infallible;
use std::ops::Range;

use super::fence_markers;
use super::fencing;
use super::redactor::{OutputRedactor, REDACTED_PLACEHOLDER};
use super::request_meta::{AiRequestPurpose, RequestMeta};
use super::terminal_escapes;
use super::types::{
    ActionSchema, ChatMessage, MessageContent, SessionContext, WebActivity, WebSource,
};

/// Turns extension parts of a send copy into sealed content (in the app layer,
/// which owns the extension registry). It may only replace `Extension` parts;
/// whatever it returns is redacted again by [`RedactedContext::seal`], and
/// `Sealed` content is constructible only in the core.
#[async_trait::async_trait]
pub trait ExtensionSealer: Sync {
    /// Why the send must stop (nothing is sent).
    type Error;

    async fn seal_extensions(
        &self,
        history: Vec<ChatMessage>,
        redactor: &dyn OutputRedactor,
    ) -> Result<Vec<ChatMessage>, Self::Error>;
}

/// Sealer for requests that carry no extension content: history passes
/// through unchanged (extension parts, if any, still get their label redacted
/// in [`RedactedContext::seal`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoExtensionSealer;

#[async_trait::async_trait]
impl ExtensionSealer for NoExtensionSealer {
    type Error = Infallible;

    async fn seal_extensions(
        &self,
        history: Vec<ChatMessage>,
        _redactor: &dyn OutputRedactor,
    ) -> Result<Vec<ChatMessage>, Infallible> {
        Ok(history)
    }
}

/// A provider request whose content went through the redaction and sealing
/// entry point. See the module documentation.
#[derive(Debug, Clone, PartialEq)]
pub struct RedactedContext {
    inner: SessionContext,
    /// Issue #1638: request metadata, never content.
    meta: RequestMeta,
}

impl RedactedContext {
    /// The general entry point: call it as the **last** step before
    /// `AiProvider::send`, after any app-authored instruction message was
    /// appended. Order: extension parts are sealed first, then every part of
    /// the history is redacted again (additive only, invariant 11).
    pub async fn seal<S: ExtensionSealer + ?Sized>(
        context: SessionContext,
        meta: RequestMeta,
        redactor: &dyn OutputRedactor,
        sealer: &S,
    ) -> Result<Self, S::Error> {
        Self::seal_inner(context, meta, redactor, sealer, None).await
    }

    /// [`RedactedContext::seal`] with a hard boundary at byte `boundary` of
    /// each text message (the `\n` joining stdout and stderr of the injection
    /// check, Issue #2341): a text with a `\n` at that byte is redacted in
    /// the two parts on either side, so no pattern matches across the
    /// boundary, exactly like the AI context redacts the streams one by one.
    /// The boundary byte is kept. Every other step is that of `seal`; a
    /// `boundary` that is not a `\n` on a char boundary of a text redacts that
    /// text as a whole.
    pub async fn seal_with_text_boundary<S: ExtensionSealer + ?Sized>(
        context: SessionContext,
        meta: RequestMeta,
        redactor: &dyn OutputRedactor,
        sealer: &S,
        boundary: usize,
    ) -> Result<Self, S::Error> {
        Self::seal_inner(context, meta, redactor, sealer, Some(boundary)).await
    }

    async fn seal_inner<S: ExtensionSealer + ?Sized>(
        context: SessionContext,
        meta: RequestMeta,
        redactor: &dyn OutputRedactor,
        sealer: &S,
        boundary: Option<usize>,
    ) -> Result<Self, S::Error> {
        let SessionContext {
            system_context,
            history,
            available_actions,
            max_tokens_hint,
        } = context;
        let history = sealer.seal_extensions(history, redactor).await?;
        Ok(Self {
            meta,
            inner: SessionContext {
                // Deliberately not redacted (THREAT-MODEL.md §2).
                system_context,
                history: reapply_redaction(history, redactor, boundary),
                available_actions,
                max_tokens_hint,
            },
        })
    }

    /// [`RedactedContext::seal`] for requests without extension content (no
    /// session): cannot fail.
    pub async fn seal_plain(
        context: SessionContext,
        meta: RequestMeta,
        redactor: &dyn OutputRedactor,
    ) -> Self {
        let Ok(sealed) = Self::seal(context, meta, redactor, &NoExtensionSealer).await;
        sealed
    }

    /// The single named exception to [`RedactedContext::seal`]: the risk second
    /// opinion sends the command / path text **as is**, because redacting it
    /// would change what the model is asked to judge (THREAT-MODEL.md §1,
    /// "What is sent to the AI provider"). Only `second_opinion.rs` may call
    /// this; every other request goes through `seal`.
    pub fn unredacted_command_for_second_opinion(
        system_prompt: String,
        text: String,
        max_tokens_hint: Option<u32>,
    ) -> Self {
        Self {
            meta: RequestMeta::new(AiRequestPurpose::RiskSecondOpinion, None),
            inner: SessionContext {
                system_context: system_prompt,
                history: vec![ChatMessage {
                    role: super::Role::User,
                    content: MessageContent::Text(text),
                }],
                available_actions: Vec::new(),
                max_tokens_hint,
            },
        }
    }

    /// Appends app-authored instruction text to the system context (issue
    /// #1637: the text-action fallback wrapper adds its marker format
    /// description). Like the system context itself this text is not
    /// redacted; the history is untouched, so nothing unredacted is added.
    pub fn with_system_text_appended(mut self, text: &str) -> Self {
        self.inner.system_context.push_str(text);
        self
    }

    /// Issue #1637: the same context without the structured action schemas
    /// (a text-only provider behind the fallback wrapper does not send them).
    pub fn without_available_actions(mut self) -> Self {
        self.inner.available_actions.clear();
        self
    }

    /// Test-only: wraps a context without redaction.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(context: SessionContext) -> Self {
        Self {
            inner: context,
            meta: RequestMeta::other(),
        }
    }

    /// Test-only: the same request with other metadata.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_meta_for_tests(mut self, meta: RequestMeta) -> Self {
        self.meta = meta;
        self
    }

    /// Issue #1638: why this request is made and for which saved chat session.
    pub fn meta(&self) -> RequestMeta {
        self.meta
    }

    pub fn purpose(&self) -> AiRequestPurpose {
        self.meta.purpose
    }

    pub fn chat_session_id(&self) -> Option<uuid::Uuid> {
        self.meta.chat_session_id
    }

    pub fn system_context(&self) -> &str {
        &self.inner.system_context
    }

    pub fn history(&self) -> &[ChatMessage] {
        &self.inner.history
    }

    pub fn available_actions(&self) -> &[ActionSchema] {
        &self.inner.available_actions
    }

    pub fn max_tokens_hint(&self) -> Option<u32> {
        self.inner.max_tokens_hint
    }

    /// Read-only view as a [`SessionContext`] (for token estimates).
    pub fn as_session_context(&self) -> &SessionContext {
        &self.inner
    }

    /// Consumes the wrapper for the provider's request builder. One-way: there
    /// is no way back to a `RedactedContext`.
    pub fn into_parts(self) -> SessionContext {
        self.inner
    }
}

/// Issue #162: redacts every text field of a web research — the query and
/// URLs can carry secrets inserted by the AI, titles and page text come from
/// the open web. Runs before storing and again before every send.
pub fn redact_web_activity(activity: WebActivity, redactor: &dyn OutputRedactor) -> WebActivity {
    let redact_sources = |sources: Vec<WebSource>| {
        sources
            .into_iter()
            .map(|source| WebSource {
                title: redactor.redact_text(&source.title),
                url: redactor.redact_text(&source.url),
            })
            .collect()
    };
    WebActivity {
        kind: activity.kind,
        input: redactor.redact_text(&activity.input),
        results: redact_sources(activity.results),
        cited: redact_sources(activity.cited),
        content: activity.content.map(|c| redactor.redact_text(&c)),
        content_truncated: activity.content_truncated,
        error_code: activity.error_code,
    }
}

/// How many escaping levels [`redact_segment`] looks through: a summary the
/// model wrote from fenced text carries the escaped form of a secret and is
/// escaped once more when it is fenced again.
const FENCE_ESCAPE_DEPTH: usize = 3;

/// A rule may write a few characters of its own in front of a placeholder
/// (`key=` for `key: `). [`find_piece`] tries the `MAX_RULE_TEXT` longest
/// prefixes of a piece, so it skips up to `MAX_RULE_TEXT - 1` characters.
const MAX_RULE_TEXT: usize = 64;

/// The first place in `text` of the whole `piece`, however far off: a short
/// prefix such as a line break would otherwise match inside a long masked
/// block in front of it. Only if the whole piece occurs nowhere: the first
/// place of its longest shortened prefix (see [`MAX_RULE_TEXT`]) that occurs
/// close by, looked for in a growing window so that a prefix close by does not
/// cost a scan of the whole text for every length.
fn find_piece<'p>(text: &str, piece: &'p str) -> Option<(&'p str, usize)> {
    if let Some(at) = text.find(piece) {
        return Some((piece, at));
    }
    let mut window = piece.len() + 1024;
    loop {
        let mut end = window.min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        let found = piece
            .char_indices()
            .map(|(at, _)| &piece[..at])
            .rev()
            .take(MAX_RULE_TEXT - 1)
            .filter(|prefix| !prefix.is_empty())
            .find_map(|prefix| Some((prefix, text[..end].find(prefix)?)));
        if found.is_some() || end == text.len() {
            return found;
        }
        window *= 8;
    }
}

/// Redacts one segment of text. Content fenced at ingest (summary, remote
/// file, server text, OS banner) is stored with `&`, `<` and `>` escaped, so
/// a secret that contains one of them only matches in its decoded form
/// (Issue #2363). The segment is therefore redacted as it is (the plain pass)
/// and, separately, as its entity-decoded view. Both read the unredacted text,
/// so neither can cut a match of the other short.
///
/// The redactor removes terminal escape sequences (issue #1605), so the view
/// is decoded from, and the masks are located in, the segment without them.
/// It keeps its format characters, which a match may need as a boundary or
/// hold itself; a segment with some is also viewed without them (issue #1956),
/// which finds a secret that they cut apart. That view only adds masks.
///
/// The result is the plain pass's when neither view masks anything (or, with
/// only one level, gives the same text). Otherwise it is the segment, without
/// its escape sequences, with everything masked that the plain pass or one of
/// the views masks; the rest keeps its stored, escaped form.
fn redact_segment(segment: &str, redactor: &dyn OutputRedactor) -> String {
    let plain = redactor.redact_text(segment);
    let text = terminal_escapes::strip(segment.as_bytes(), true, false);
    let mut in_views = vec![false; text.len()];
    if let Some((view, sources)) = decoded_mask(&text, &plain, redactor) {
        project_mask(&view, &sources, &mut in_views);
    }
    let (visible, at) = terminal_escapes::format_free(&text);
    if visible != text {
        if let Some((view, sources)) = decoded_mask(&visible, &plain, redactor) {
            let mut in_visible = vec![false; visible.len()];
            project_mask(&view, &sources, &mut in_visible);
            project_mask_across_gaps(&in_visible, &at, &mut in_views);
        }
    }
    if !in_views.contains(&true) {
        return plain;
    }
    let mut masked = masked_bytes(&text, &plain);
    for (masked, in_view) in masked.iter_mut().zip(in_views) {
        *masked |= in_view;
    }

    let mut result = String::with_capacity(text.len());
    let mut in_run = false;
    for (at, c) in text.char_indices() {
        if !masked[at] {
            result.push(c);
        } else if !in_run {
            result.push_str(REDACTED_PLACEHOLDER);
        }
        in_run = masked[at];
    }
    result
}

/// What the entity-decoded view of `text` masks, per byte of the decoded text,
/// and the bytes of `text` each one stands for. `None` if the view adds
/// nothing to `plain`.
fn decoded_mask(
    text: &str,
    plain: &str,
    redactor: &dyn OutputRedactor,
) -> Option<(Vec<bool>, Vec<Range<usize>>)> {
    let (decoded, sources) = fencing::decode_prompt_fence(text);
    if decoded == text {
        return None;
    }
    // Same result on the only further level: keep the plain pass's text.
    if fencing::decode_prompt_fence(&decoded).0 == decoded
        && redactor.redact_text(&decoded) == fencing::decode_prompt_fence(plain).0
    {
        return None;
    }
    let view = masked_in_views(&decoded, redactor, FENCE_ESCAPE_DEPTH - 1);
    view.contains(&true).then_some((view, sources))
}

/// [`project_mask`], also marking what lies between two marked neighbours of
/// the view: the format characters inside a match.
fn project_mask_across_gaps(view: &[bool], sources: &[Range<usize>], masked: &mut [bool]) {
    project_mask(view, sources, masked);
    for (hit, pair) in view.windows(2).zip(sources.windows(2)) {
        if hit[0] && hit[1] && pair[0].end < pair[1].start {
            masked[pair[0].end..pair[1].start].fill(true);
        }
    }
}

/// Per byte of `text`: masked in `text` itself or in one of up to `depth`
/// further entity-decoded views of it.
fn masked_in_views(text: &str, redactor: &dyn OutputRedactor, depth: usize) -> Vec<bool> {
    let mut masked = masked_bytes(text, &redactor.redact_text(text));
    if depth > 0 {
        let (decoded, sources) = fencing::decode_prompt_fence(text);
        if decoded != text {
            let view = masked_in_views(&decoded, redactor, depth - 1);
            project_mask(&view, &sources, &mut masked);
        }
    }
    masked
}

/// Marks in `masked` every source byte of a byte marked in `view`; a decoded
/// character stands for its whole entity.
fn project_mask(view: &[bool], sources: &[Range<usize>], masked: &mut [bool]) {
    for (_, source) in view.iter().zip(sources).filter(|(hit, _)| **hit) {
        masked[source.clone()].fill(true);
    }
}

/// Per byte of `input`: not certainly left over in `redacted`. The redactor
/// only hands out text, so the text between the placeholders is located in
/// `input` again; a piece that fits in more than one place counts as masked.
/// Errs towards masking: what cannot be placed counts as masked, and a changed
/// result without a placeholder masks everything. `input` must be free of
/// terminal escape sequences, which the redactor removes from its result.
fn masked_bytes(input: &str, redacted: &str) -> Vec<bool> {
    if input == redacted {
        return vec![false; input.len()];
    }
    let mut masked = vec![true; input.len()];
    let mut pieces: Vec<&str> = redacted.split(REDACTED_PLACEHOLDER).collect();
    let (Some(last), false) = (pieces.pop(), pieces.is_empty()) else {
        return masked;
    };
    let first = pieces.remove(0);

    let head: usize = input
        .chars()
        .zip(first.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let tail: usize = input[head..]
        .chars()
        .rev()
        .zip(last.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let end = input.len() - tail;
    masked[..head].fill(false);
    masked[end..].fill(false);

    // Earliest place of every middle piece, front to back …
    let mut from = head;
    let mut earliest = Vec::with_capacity(pieces.len());
    for piece in pieces {
        if let Some((piece, at)) = find_piece(&input[from..end], piece) {
            earliest.push((piece, from + at));
            from += at + piece.len();
        }
    }
    // … and the latest, back to front: certain where both agree.
    let mut to = end;
    for (piece, at) in earliest.into_iter().rev() {
        let Some(latest) = input[..to].rfind(piece) else {
            break;
        };
        if latest == at {
            masked[at..at + piece.len()].fill(false);
        }
        to = latest;
    }
    masked
}

/// Redacts `text` in two parts around a `\n` at byte `boundary`, otherwise as
/// a whole; both go through [`redact_text_preserving_fence_markers`].
fn redact_text_at_boundary(
    text: &str,
    redactor: &dyn OutputRedactor,
    boundary: Option<usize>,
) -> String {
    match boundary {
        Some(at) if text.as_bytes().get(at) == Some(&b'\n') => {
            let (head, tail) = text.split_at(at);
            format!(
                "{}\n{}",
                redact_text_preserving_fence_markers(head, redactor),
                redact_text_preserving_fence_markers(&tail[1..], redactor),
            )
        }
        _ => redact_text_preserving_fence_markers(text, redactor),
    }
}

/// Splits `text` at every known fence marker, redacts only the segments in
/// between and re-inserts the markers unchanged, so a redaction pattern can
/// never match across a fence boundary. Without a marker this equals a single
/// [`redact_segment`] of `text`.
fn redact_text_preserving_fence_markers(text: &str, redactor: &dyn OutputRedactor) -> String {
    let markers = fence_markers();
    let mut result = String::new();
    let mut remaining = text;

    loop {
        let earliest = markers
            .iter()
            .filter_map(|marker| remaining.find(marker.as_str()).map(|idx| (idx, marker)))
            .min_by_key(|(idx, _)| *idx);

        match earliest {
            Some((idx, marker)) => {
                let (before, after) = remaining.split_at(idx);
                result.push_str(&redact_segment(before, redactor));
                result.push_str(marker);
                remaining = &after[marker.len()..];
            }
            None => {
                result.push_str(&redact_segment(remaining, redactor));
                break;
            }
        }
    }

    result
}

/// Nur-additive Re-Redaction der Historie unmittelbar vor dem Versand
/// (Spec 0040, Abschnitt 5; invariant 11). Exhaustive `match` over
/// `MessageContent`: a new variant forces a decision here.
///
/// Each segment is also redacted as its entity-decoded view, see
/// [`redact_segment`].
///
/// Fencing safety: segments are redacted between fence markers only (see
/// [`redact_text_preserving_fence_markers`]). Known, deliberately unclosed
/// residual gap: plain chat text that happens to contain a marker-like
/// substring in the middle of an unterminated fail-safe match (e.g. a
/// truncated private-key block without `END`) is split at that marker, so the
/// part behind it is no longer matched. Redaction never reveals anything that
/// was hidden before; only its reach is smaller in this edge case.
pub fn reapply_redaction_for_send(
    history: Vec<ChatMessage>,
    redactor: &dyn OutputRedactor,
) -> Vec<ChatMessage> {
    reapply_redaction(history, redactor, None)
}

/// [`reapply_redaction_for_send`], optionally redacting each `Text` in two
/// parts at byte `boundary` when a `\n` sits there (Issue #2341).
fn reapply_redaction(
    history: Vec<ChatMessage>,
    redactor: &dyn OutputRedactor,
    boundary: Option<usize>,
) -> Vec<ChatMessage> {
    history
        .into_iter()
        // Issue #1639: provider activity is display only, never model input.
        .filter(|message| !matches!(message.content, MessageContent::ProviderActivity(_)))
        .map(|message| ChatMessage {
            role: message.role,
            content: match message.content {
                // Unreachable after the filter above; kept as a pass-through so
                // a future change of the filter cannot panic here.
                other @ MessageContent::ProviderActivity(_) => other,
                MessageContent::Text(text) => {
                    MessageContent::Text(redact_text_at_boundary(&text, redactor, boundary))
                }
                // Issue #2247: like `Text`, redacted again on every send.
                MessageContent::ActionError(text) => MessageContent::ActionError(
                    redact_text_preserving_fence_markers(&text, redactor),
                ),
                MessageContent::CommandResult {
                    command,
                    output,
                    cancelled,
                    waiting_for_input,
                } => MessageContent::CommandResult {
                    command,
                    output: redactor.redact(&output),
                    cancelled,
                    waiting_for_input,
                },
                other @ MessageContent::ActionRejected { .. } => other,
                // Issue #162: additive only; the web content is fenced when
                // the request is built (`WebActivity::to_model_text`).
                MessageContent::WebActivity(activity) => {
                    MessageContent::WebActivity(redact_web_activity(activity, redactor))
                }
                // Issue #504: the label goes into the fence, so it is
                // redacted again on every send.
                MessageContent::Extension(mut part) => {
                    part.label = redactor.redact_text(&part.label);
                    MessageContent::Extension(part)
                }
                // Issue #505: already sealed by the core.
                sealed @ MessageContent::Sealed(_) => sealed,
                // Issue #545: redacted again on every send (invariant 11).
                MessageContent::Question {
                    question_id,
                    question,
                    options,
                    multi_select,
                } => MessageContent::Question {
                    question_id,
                    question: redact_text_preserving_fence_markers(&question, redactor),
                    options: options
                        .into_iter()
                        .map(|o| crate::profiles::AskUserOption {
                            label: redact_text_preserving_fence_markers(&o.label, redactor),
                            description: o
                                .description
                                .map(|d| redact_text_preserving_fence_markers(&d, redactor)),
                        })
                        .collect(),
                    multi_select,
                },
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{DefaultOutputRedactor, Role};

    fn context(history: Vec<ChatMessage>) -> SessionContext {
        SessionContext {
            system_context: "system password=hunter2geheim".to_string(),
            history,
            available_actions: Vec::new(),
            max_tokens_hint: Some(7),
        }
    }

    fn text(t: &str) -> ChatMessage {
        ChatMessage {
            role: Role::User,
            content: MessageContent::Text(t.to_string()),
        }
    }

    fn sealed_first_text(sealed: RedactedContext) -> String {
        let MessageContent::Text(t) = &sealed.history()[0].content else {
            panic!("expected text");
        };
        t.clone()
    }

    fn meta() -> RequestMeta {
        RequestMeta::new(AiRequestPurpose::InjectionCheck, None)
    }

    /// Issue #2341: `api-key:` + newline + value matches in one text, but not
    /// when the text is split at the boundary.
    #[tokio::test]
    async fn seal_text_with_boundary_does_not_match_across_the_boundary() {
        let joined = "log api-key:\nVISIBLE-VALUE";
        let at = joined.find('\n').unwrap();
        let split = RedactedContext::seal_with_text_boundary(
            context(vec![text(joined)]),
            meta(),
            &DefaultOutputRedactor::new(),
            &NoExtensionSealer,
            at,
        )
        .await
        .unwrap();
        assert_eq!(sealed_first_text(split), joined);
        let whole = reapply_redaction_for_send(vec![text(joined)], &DefaultOutputRedactor::new());
        let MessageContent::Text(whole) = &whole[0].content else {
            panic!("expected text");
        };
        assert!(
            !whole.contains("VISIBLE-VALUE"),
            "premise: whole text matches"
        );
    }

    /// A boundary that is not a `\n` (or out of range) redacts the whole text.
    #[tokio::test]
    async fn seal_text_with_boundary_falls_back_to_whole_text_redaction() {
        let joined = "log api-key:\nSECRET-VALUE";
        for at in [0, 3, 1000] {
            let sealed = RedactedContext::seal_with_text_boundary(
                context(vec![text(joined)]),
                meta(),
                &DefaultOutputRedactor::new(),
                &NoExtensionSealer,
                at,
            )
            .await
            .unwrap();
            assert!(
                !sealed_first_text(sealed).contains("SECRET-VALUE"),
                "at {at}"
            );
        }
    }

    /// A sealer that misbehaves and hands back raw text: whatever it returns
    /// is redacted afterwards (issue #833, order "seal, then re-redact").
    struct RawTextSealer;
    #[async_trait::async_trait]
    impl ExtensionSealer for RawTextSealer {
        type Error = ();
        async fn seal_extensions(
            &self,
            _history: Vec<ChatMessage>,
            _redactor: &dyn OutputRedactor,
        ) -> Result<Vec<ChatMessage>, ()> {
            Ok(vec![text("leak password=hunter2geheim")])
        }
    }

    struct FailingSealer;
    #[async_trait::async_trait]
    impl ExtensionSealer for FailingSealer {
        type Error = &'static str;
        async fn seal_extensions(
            &self,
            _history: Vec<ChatMessage>,
            _redactor: &dyn OutputRedactor,
        ) -> Result<Vec<ChatMessage>, &'static str> {
            Err("nope")
        }
    }

    #[test]
    fn test_escaped_secret_next_to_raw_markup_is_masked() {
        /// Masks one literal secret that contains `&`, `<` and `>`.
        struct LiteralRedactor;
        impl OutputRedactor for LiteralRedactor {
            fn redact(&self, output: &crate::ssh::CommandOutput) -> crate::ssh::CommandOutput {
                output.clone()
            }
            fn redact_text(&self, text: &str) -> String {
                text.replace("p&<s>ecret_x9", "[REDACTED]")
            }
        }
        let redactor = LiteralRedactor;
        for input in [
            "a < b & c: p&amp;&lt;s&gt;ecret_x9 <end>",
            "p&amp;&lt;s&gt;ecret_x9",
            "x & y p&amp;amp;&amp;lt;s&amp;gt;ecret_x9",
        ] {
            let out = redact_segment(input, &redactor);
            assert!(!out.contains("ecret_x9"), "{input} -> {out}");
        }
        assert_eq!(redact_segment("a < b & c", &redactor), "a < b & c");
    }

    /// A built-in rule masks only the start of the escaped form: the rest of
    /// the known secret is masked through the decoded view.
    #[test]
    fn test_plain_pass_cannot_cut_the_decoded_match_short() {
        let redactor = DefaultOutputRedactor::with_extra_patterns(vec![regex::Regex::new(
            &regex::escape("p&<s>ecret_x9"),
        )
        .unwrap()]);
        for input in [
            "sshpass -p p&amp;&lt;s&gt;ecret_x9 ssh host",
            "sshpass -p p&amp;amp;&amp;lt;s&amp;gt;ecret_x9 ssh host",
            "sshpass -p p&amp;amp;amp;&amp;amp;lt;s&amp;amp;gt;ecret_x9 ssh host",
        ] {
            assert!(
                redactor.redact_text(input).contains("ecret_x9"),
                "premise: the plain pass alone leaves a rest: {input}"
            );
            let out = redact_segment(input, &redactor);
            assert!(!out.contains("ecret_x9"), "{input} -> {out}");
            assert!(out.ends_with(" ssh host"), "{input} -> {out}");
        }
    }

    /// What only the plain pass masks stays masked when the view adds masks.
    #[test]
    fn test_view_masks_are_added_to_the_plain_masks() {
        /// `AAA` is only visible in the stored form, `<b>` only decoded.
        struct TwoForms;
        impl OutputRedactor for TwoForms {
            fn redact(&self, output: &crate::ssh::CommandOutput) -> crate::ssh::CommandOutput {
                output.clone()
            }
            fn redact_text(&self, text: &str) -> String {
                text.replace("AAA&amp;", "[REDACTED]")
                    .replace("<b>", "[REDACTED]")
            }
        }
        assert_eq!(
            redact_segment("x AAA&amp; y &lt;b&gt; z &amp; w", &TwoForms),
            "x [REDACTED] y [REDACTED] z &amp; w"
        );
    }

    #[test]
    fn test_masked_bytes_counts_what_it_cannot_place_as_masked() {
        let text = |input: &str, redacted: &str| -> String {
            input
                .char_indices()
                .zip(masked_bytes(input, redacted))
                .map(|((_, c), masked)| if masked { '#' } else { c })
                .collect()
        };
        assert_eq!(text("a SEC b", "a [REDACTED] b"), "a ### b");
        // A rule wrote `=` for `: `.
        assert_eq!(text("key: SEC.", "key=[REDACTED]."), "key#####.");
        // … also in a piece between two placeholders.
        assert_eq!(
            text("a: SEC, key: SEC.", "a=[REDACTED], key=[REDACTED]."),
            "a#####, key#####."
        );
        // The middle piece fits twice.
        assert_eq!(text("1 S-S- 2", "1 [REDACTED]-[REDACTED] 2"), "1 #### 2");
        assert_eq!(text("abc", "something else"), "###");
    }

    /// The harmless text behind a long masked block stays, although a short
    /// prefix of it (a line break) also occurs inside the block.
    #[test]
    fn test_long_masked_block_does_not_swallow_the_text_behind_it() {
        let redactor =
            DefaultOutputRedactor::with_extra_patterns(vec![regex::Regex::new("p&q_x9").unwrap()]);
        let key = format!(
            "-----BEGIN PRIVATE KEY-----\n{}-----END PRIVATE KEY-----",
            "QUJDREVGR0hJSktMTU5PUFFSU1RVVldY\n".repeat(60)
        );
        let input = format!(
            "A=1\n{key}\nHOST=example.org\npassword=hunter2geheim\nMODE=fast\n\
             NOTE=p&amp;q_x9\nEND=1"
        );
        assert_eq!(
            redact_segment(&input, &redactor),
            "A=1\n[REDACTED]\nHOST=example.org\n[REDACTED]\nMODE=fast\n\
             NOTE=[REDACTED]\nEND=1"
        );
    }

    /// Terminal escape sequences are removed by the redactor; that alone must
    /// not count as masked text.
    #[test]
    fn test_escape_sequences_do_not_mask_the_surrounding_text() {
        let redactor =
            DefaultOutputRedactor::with_extra_patterns(vec![regex::Regex::new("p&q_x9").unwrap()]);
        assert_eq!(
            redact_segment("\x1b[31mred\x1b[0m a &amp;amp; b", &redactor),
            "red a &amp;amp; b"
        );
        for secret in ["p&amp;q_x9", "p&am\x1b[0mp;q_x9", "p&amp;amp;q\x1b[1m_x9"] {
            let input = format!("\x1b[31mred\x1b[0m before {secret} after &lt;end&gt;");
            assert_eq!(
                redact_segment(&input, &redactor),
                "red before [REDACTED] after &lt;end&gt;",
                "{input:?}"
            );
        }
    }

    /// Issue #1956: the match needs the format character as a boundary, so
    /// only the decoded view that keeps it has one.
    #[test]
    fn test_decoded_view_keeps_the_boundary_a_format_character_makes() {
        let redactor =
            DefaultOutputRedactor::with_extra_patterns(vec![
                regex::Regex::new(r"\bp&q_x9").unwrap()
            ]);
        assert_eq!(
            redact_segment("abc\u{200B}p&amp;q_x9 end", &redactor),
            "[REDACTED] end"
        );
    }

    /// Issue #1956: a session secret that holds a format character and a
    /// character that fencing escapes, and one that a format character cuts
    /// apart, inside an entity too.
    #[test]
    fn test_escaped_secrets_with_format_characters_are_masked_on_send() {
        let redactor = DefaultOutputRedactor::with_extra_patterns(vec![
            regex::Regex::new(&regex::escape("zw\u{200B}p&q_x9")).unwrap(),
            regex::Regex::new(&regex::escape("p&<s>ecret_x9")).unwrap(),
        ]);
        for (input, expected) in [
            ("a zw\u{200B}p&amp;q_x9 b", "a [REDACTED] b"),
            ("a p&amp;&lt;s&gt;ec\u{200B}ret_x9 b", "a [REDACTED] b"),
            ("a p&am\u{200B}p;&lt;s&gt;ecret_x9 b", "a [REDACTED] b"),
        ] {
            assert_eq!(redact_segment(input, &redactor), expected, "{input:?}");
        }
    }

    /// Issue #1956: format characters outside a secret take nothing else
    /// with them on this path.
    #[test]
    fn test_ordinary_text_with_format_characters_stays_on_send() {
        let redactor =
            DefaultOutputRedactor::with_extra_patterns(vec![regex::Regex::new("p&q_x9").unwrap()]);
        let text = "a\u{200B}b &amp; c\u{200F} words";
        assert_eq!(redact_segment(text, &redactor), text);
        assert_eq!(
            redact_segment(&format!("{text} p&amp;q_x9 more\u{200B}words"), &redactor),
            format!("{text} [REDACTED] more\u{200B}words")
        );
    }

    #[test]
    fn test_question_and_options_are_redacted_in_their_decoded_view() {
        let redactor = DefaultOutputRedactor::with_extra_patterns(vec![regex::Regex::new(
            &regex::escape("p&<s>ecret_x9"),
        )
        .unwrap()]);
        let escaped = "p&amp;&lt;s&gt;ecret_x9";
        let history = vec![ChatMessage {
            role: Role::Assistant,
            content: MessageContent::Question {
                question_id: uuid::Uuid::nil(),
                question: format!("use {escaped}?"),
                options: vec![crate::profiles::AskUserOption {
                    label: format!("yes {escaped}"),
                    description: Some(format!("with {escaped}")),
                }],
                multi_select: false,
            },
        }];
        let out = reapply_redaction_for_send(history, &redactor);
        let MessageContent::Question {
            question, options, ..
        } = &out[0].content
        else {
            panic!("expected question");
        };
        assert_eq!(question, "use [REDACTED]?");
        assert_eq!(options[0].label, "yes [REDACTED]");
        assert_eq!(options[0].description.as_deref(), Some("with [REDACTED]"));
    }

    #[test]
    fn test_action_error_is_redacted_again_on_send() {
        let history = vec![ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::ActionError("failed password=hunter2geheim".to_string()),
        }];
        let out = reapply_redaction_for_send(history, &DefaultOutputRedactor::new());
        assert!(matches!(out[0].content, MessageContent::ActionError(_)));
        assert!(!format!("{:?}", out[0]).contains("hunter2geheim"));
    }

    #[tokio::test]
    async fn test_seal_redacts_the_result_of_the_sealer() {
        let sealed = RedactedContext::seal(
            context(vec![text("x")]),
            RequestMeta::other(),
            &DefaultOutputRedactor::new(),
            &RawTextSealer,
        )
        .await
        .unwrap();
        let dump = format!("{:?}", sealed.history());
        assert!(!dump.contains("hunter2geheim"), "{dump}");
        assert_eq!(sealed.max_tokens_hint(), Some(7));
    }

    #[tokio::test]
    async fn test_seal_keeps_system_context_unredacted_and_propagates_sealer_error() {
        let Ok(sealed) = RedactedContext::seal(
            context(Vec::new()),
            RequestMeta::other(),
            &DefaultOutputRedactor::new(),
            &NoExtensionSealer,
        )
        .await;
        assert!(sealed.system_context().contains("hunter2geheim"));
        let failed = RedactedContext::seal(
            context(Vec::new()),
            RequestMeta::other(),
            &DefaultOutputRedactor::new(),
            &FailingSealer,
        )
        .await;
        assert_eq!(failed.unwrap_err(), "nope");
    }

    #[test]
    fn test_second_opinion_constructor_sends_the_text_as_is() {
        let ctx = RedactedContext::unredacted_command_for_second_opinion(
            "prompt".to_string(),
            "curl -u a:password=hunter2geheim x".to_string(),
            Some(3),
        );
        assert_eq!(ctx.system_context(), "prompt");
        assert_eq!(ctx.history().len(), 1);
        assert!(format!("{:?}", ctx.history()).contains("hunter2geheim"));
        assert!(ctx.available_actions().is_empty());
    }
}
