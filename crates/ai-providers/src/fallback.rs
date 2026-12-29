//! Fallback-Modus für Provider/Modelle ohne natives Tool-Calling (Spec
//! 0006, Abschnitt 4, `supports_native_tool_calling: false`) — geteilt
//! zwischen `OpenAiCompatibleProvider` und `AnthropicProvider`, da das
//! Markerformat providerunabhängig ist.
//!
//! Aktionsvorschläge werden als JSON-Block zwischen `<!--ACTION-->` und
//! `<!--/ACTION-->` erwartet (Marker providerunabhängig). Der Block wird **erst nach
//! Abschluss des Streams** geparst (Spec 0006, Abschnitt 4) — deshalb werden Text-Deltas im Fallback-Modus
//! serverseitig gepuffert, statt roh weiterzustreamen: andernfalls würde
//! der Marker-Block selbst kurzzeitig als sichtbarer Chat-Text
//! durchrutschen, bevor er erkannt und herausgeschnitten werden kann. Das
//! kostet in diesem Modus die inkrementelle Streaming-UX, ist aber die
//! einzige Möglichkeit, den Marker-Block zuverlässig vor der Anzeige zu
//! entfernen.

use std::pin::Pin;

use futures::{Stream, StreamExt};
use serde_json::Value;
use ssh_manager_core::ai::{
    ActionSchema, AiEvent, AiProvider, ConfirmationOutcome, RedactedContext,
};
use ssh_manager_core::profiles::AiAction;

const ACTION_START: &str = "<!--ACTION-->";
const ACTION_END: &str = "<!--/ACTION-->";
/// Shortest trailing prefix of `ACTION_START` (`<!--A`) cut from an incomplete
/// answer; shorter ones (`<!--`, a plain HTML comment opener) stay text.
const MIN_CUT_MARKER_PREFIX: usize = "<!--A".len();

/// Ergänzung für den System-Prompt im Fallback-Modus: beschreibt das
/// erwartete Marker-/JSON-Format sowie die verfügbaren Aktionen.
pub(crate) fn fallback_system_prompt_addition(actions: &[ActionSchema]) -> String {
    let mut addition = String::from(
        "\n\nWenn du eine der folgenden Aktionen vorschlagen möchtest, gib \
         genau einen JSON-Block zwischen den Markern ",
    );
    addition.push_str(ACTION_START);
    addition.push_str(" und ");
    addition.push_str(ACTION_END);
    addition.push_str(
        " aus, im Format {\"action\": \"<name>\", \"parameters\": {...}}. \
         Der Block darf an beliebiger Stelle in deiner Antwort stehen. \
         Gib niemals mehr als einen solchen Block aus. Verfügbare Aktionen und deren Parameter:\n",
    );
    for action in actions {
        let params_summary = action
            .parameters
            .iter()
            .map(|p| format!("\"{}\": <{}>", p.name, p.description))
            .collect::<Vec<_>>()
            .join(", ");
        addition.push_str(&format!(
            "- {}: {}\n  Format: {{\"action\": \"{}\", \"parameters\": {{{}}}}}\n",
            action.name, action.description, action.name, params_summary
        ));
    }
    addition
}

/// Ergebnis des Parsens einer vollständigen Fallback-Antwort.
pub(crate) struct FallbackParseResult {
    /// Sichtbarer Text — bei erfolgreichem Parsen ohne den Marker-Block,
    /// sonst unverändert der komplette Originaltext.
    pub text: String,
    pub action: Option<AiAction>,
}

/// Sucht den `<!--ACTION-->...<!--/ACTION-->`-Block in `full_text` und
/// versucht ihn zu parsen. Bei jedem Fehler (kein Block gefunden,
/// ungültiges JSON, unbekannte Aktion, fehlende Felder) wird `full_text`
/// unverändert als reiner Text zurückgegeben — nie ein `AiError` (Spec
/// 0006, Abschnitt 4).
pub(crate) fn parse_fallback_response(full_text: &str) -> FallbackParseResult {
    try_parse_action_block(full_text).unwrap_or(FallbackParseResult {
        text: full_text.to_string(),
        action: None,
    })
}

/// Text of an incomplete answer (error, length limit, stream ended without a
/// terminal event): everything from the first `<!--ACTION-->` without a
/// matching `<!--/ACTION-->` to the end is cut, so a half-written block never
/// shows up as chat text. A start marker cut off at the very end (a prefix of
/// `<!--ACTION-->` of at least `<!--A`) is cut as well. A closed block that did
/// not parse stays text, as for a complete answer (Spec 0006, §4).
pub(crate) fn parse_incomplete_fallback_response(buffer: &str) -> String {
    let text = parse_fallback_response(buffer).text;
    let mut from = 0;
    while let Some(rel) = text[from..].find(ACTION_START) {
        let start = from + rel;
        let after = start + ACTION_START.len();
        match text[after..].find(ACTION_END) {
            Some(end_rel) => from = after + end_rel + ACTION_END.len(),
            None => return text[..start].to_string(),
        }
    }
    // A trailing, still unfinished start marker. Prefixes shorter than
    // `<!--A` could be ordinary prose and are kept. The start marker has no
    // prefix that is also its suffix, so at most one length matches; trying
    // the longest first only fixes the order, not the result.
    for len in (MIN_CUT_MARKER_PREFIX..ACTION_START.len()).rev() {
        if text.ends_with(&ACTION_START[..len]) {
            return text[..text.len() - len].to_string();
        }
    }
    text
}

fn try_parse_action_block(full_text: &str) -> Option<FallbackParseResult> {
    let start = full_text.find(ACTION_START)?;
    let search_from = start + ACTION_START.len();
    let end_rel = full_text[search_from..].find(ACTION_END)?;
    let json_part = &full_text[search_from..search_from + end_rel];
    let marker_end = search_from + end_rel + ACTION_END.len();

    let value: Value = serde_json::from_str(json_part.trim()).ok()?;
    let name = value.get("action")?.as_str()?;
    let parameters = value.get("parameters")?;
    let action = super::action::parse_tool_action(name, parameters).ok()?;

    let mut remaining = String::with_capacity(full_text.len());
    remaining.push_str(&full_text[..start]);
    remaining.push_str(&full_text[marker_end..]);

    Some(FallbackParseResult {
        text: remaining,
        action: Some(action),
    })
}

/// Issue #1637: wraps a provider that only streams text (a kind contributed
/// by the embedding application without native tool calling) and gives it the
/// same text-action fallback as the built-in providers: the marker format and
/// the available actions are appended to the system context, text deltas are
/// buffered, and after the stream ends the `<!--ACTION-->` block is parsed
/// into an `ActionProposed` event. The parsed action goes through the normal
/// confirmation path like any other; the wrapper only sees the
/// `RedactedContext` the provider would see anyway.
pub struct TextActionFallback<P> {
    inner: P,
}

impl<P: AiProvider> TextActionFallback<P> {
    pub fn new(inner: P) -> Self {
        Self { inner }
    }
}

impl<P: AiProvider + 'static> AiProvider for TextActionFallback<P> {
    fn send(&self, context: RedactedContext) -> Pin<Box<dyn Stream<Item = AiEvent> + Send>> {
        let addition = fallback_system_prompt_addition(context.available_actions());
        let context = context
            .with_system_text_appended(&addition)
            .without_available_actions();
        let inner = self.inner.send(context);
        struct State {
            inner: Pin<Box<dyn Stream<Item = AiEvent> + Send>>,
            buffer: String,
            pending: std::collections::VecDeque<AiEvent>,
            finished: bool,
        }
        impl State {
            /// Queues the buffered text of an incomplete answer: an unclosed
            /// action block is cut, a closed block that parses is removed
            /// without an action, one that does not parse stays text.
            fn flush_incomplete(&mut self) {
                let text = parse_incomplete_fallback_response(&std::mem::take(&mut self.buffer));
                if !text.is_empty() {
                    self.pending.push_back(AiEvent::TextDelta(text));
                }
            }
        }
        let state = State {
            inner,
            buffer: String::new(),
            pending: Default::default(),
            finished: false,
        };
        Box::pin(futures::stream::unfold(state, |mut st| async move {
            loop {
                if let Some(ev) = st.pending.pop_front() {
                    return Some((ev, st));
                }
                if st.finished {
                    return None;
                }
                match st.inner.next().await {
                    Some(AiEvent::TextDelta(t)) => st.buffer.push_str(&t),
                    // Complete answer: flush the buffered text (and a parsed
                    // action) first, then the terminal event itself. A refusal
                    // never releases an action (issue #647).
                    Some(end @ (AiEvent::Done | AiEvent::Refused)) => {
                        let result = parse_fallback_response(&std::mem::take(&mut st.buffer));
                        if !result.text.is_empty() {
                            st.pending.push_back(AiEvent::TextDelta(result.text));
                        }
                        if end == AiEvent::Done {
                            if let Some(action) = result.action {
                                st.pending.push_back(AiEvent::ActionProposed(action));
                            }
                        }
                        st.pending.push_back(end);
                        st.finished = true;
                    }
                    // Incomplete answer (length limit or error): flush the text
                    // received so far without a half-written block, never an
                    // action (Spec 0065 §3), then the terminal event.
                    Some(end @ (AiEvent::TextTruncated | AiEvent::Error(_))) => {
                        st.flush_incomplete();
                        st.pending.push_back(end);
                        st.finished = true;
                    }
                    Some(other) => st.pending.push_back(other),
                    None => {
                        // Stream ended without a terminal event.
                        st.flush_incomplete();
                        st.finished = true;
                    }
                }
            }
        }))
    }

    fn disable_web_research(&self) {
        self.inner.disable_web_research();
    }

    fn last_request_id(&self) -> Option<uuid::Uuid> {
        self.inner.last_request_id()
    }

    fn resolve_confirmation(&self, request_id: &str, outcome: ConfirmationOutcome) {
        self.inner.resolve_confirmation(request_id, outcome);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_manager_core::profiles::AiAction;

    #[test]
    fn test_parse_fallback_response_extracts_action_and_strips_marker() {
        let full_text =
            "Klar, das mache ich.\n<!--ACTION-->{\"action\": \"suggest_command\", \"parameters\": {\"command\": \"ls -la\"}}<!--/ACTION-->\nFertig.";

        let result = parse_fallback_response(full_text);

        assert_eq!(
            result.action,
            Some(AiAction::SuggestCommand {
                command: "ls -la".to_string()
            })
        );
        assert!(!result.text.contains(ACTION_START));
        assert!(result.text.contains("Klar, das mache ich."));
        assert!(result.text.contains("Fertig."));
    }

    /// `generate_document` läuft im Fallback-Modus über denselben
    /// `action::parse_tool_action`-Pfad wie jede andere Aktion
    /// (`fallback_system_prompt_addition` iteriert bereits generisch über
    /// alle übergebenen `ActionSchema`s) — dieser Test deckt konkret ab,
    /// dass mehrzeiliger Markdown-Inhalt im `content_markdown`-Feld den
    /// Marker-Block selbst nicht durcheinanderbringt.
    #[test]
    fn test_parse_fallback_response_extracts_generate_document_action() {
        let full_text = "Hier ist die Analyse:\n<!--ACTION-->{\"action\": \"generate_document\", \
             \"parameters\": {\"title\": \"Analyse\", \"content_markdown\": \"# Analyse\\n\\nText.\"}}<!--/ACTION-->";

        let result = parse_fallback_response(full_text);

        assert_eq!(
            result.action,
            Some(AiAction::GenerateDocument {
                title: "Analyse".to_string(),
                content_markdown: "# Analyse\n\nText.".to_string(),
            })
        );
        assert!(!result.text.contains(ACTION_START));
    }

    /// Issue #545: `ask_user` with its array argument parses in marker mode.
    #[test]
    fn test_parse_fallback_response_extracts_ask_user_action() {
        use ssh_manager_core::profiles::AskUserOption;
        let full_text = "<!--ACTION-->{\"action\": \"ask_user\", \"parameters\": \
             {\"question\": \"Which?\", \"options\": [{\"label\": \"A\", \"description\": \"first\"}, \
             {\"label\": \"B\"}], \"multi_select\": true}}<!--/ACTION-->";

        let result = parse_fallback_response(full_text);

        assert_eq!(
            result.action,
            Some(AiAction::AskUser {
                question: "Which?".to_string(),
                options: vec![
                    AskUserOption {
                        label: "A".to_string(),
                        description: Some("first".to_string()),
                    },
                    AskUserOption {
                        label: "B".to_string(),
                        description: None,
                    },
                ],
                multi_select: true,
            })
        );
    }

    #[test]
    fn test_parse_fallback_response_returns_full_text_on_malformed_json() {
        let full_text = "Text davor <!--ACTION-->{invalid json<!--/ACTION--> Text danach";

        let result = parse_fallback_response(full_text);

        assert_eq!(result.text, full_text);
        assert_eq!(result.action, None);
    }

    #[test]
    fn test_parse_fallback_response_returns_full_text_when_no_marker_present() {
        let full_text = "Ganz normale Antwort ohne Aktion.";

        let result = parse_fallback_response(full_text);

        assert_eq!(result.text, full_text);
        assert_eq!(result.action, None);
    }

    #[test]
    fn test_parse_fallback_response_returns_full_text_on_unknown_action_name() {
        let full_text = "<!--ACTION-->{\"action\": \"nuke\", \"parameters\": {}}<!--/ACTION-->";

        let result = parse_fallback_response(full_text);

        assert_eq!(result.text, full_text);
        assert_eq!(result.action, None);
    }

    // --- Issue #1637: TextActionFallback ------------------------------------

    struct Scripted(
        std::sync::Mutex<Option<Vec<AiEvent>>>,
        std::sync::Mutex<Option<String>>,
    );
    impl AiProvider for Scripted {
        fn send(&self, c: RedactedContext) -> Pin<Box<dyn Stream<Item = AiEvent> + Send>> {
            *self.1.lock().unwrap() = Some(c.system_context().to_string());
            let events = self.0.lock().unwrap().take().unwrap_or_default();
            Box::pin(futures::stream::iter(events))
        }
    }

    async fn run_fallback(events: Vec<AiEvent>) -> (Vec<AiEvent>, String) {
        let inner = Scripted(std::sync::Mutex::new(Some(events)), Default::default());
        let wrapper = TextActionFallback::new(inner);
        let ctx = RedactedContext::for_tests(ssh_manager_core::ai::SessionContext {
            system_context: "base".into(),
            history: Vec::new(),
            available_actions: Vec::new(),
            max_tokens_hint: None,
        });
        let out: Vec<AiEvent> = wrapper.send(ctx).collect().await;
        let seen = wrapper.inner.1.lock().unwrap().clone().unwrap();
        (out, seen)
    }

    const ACTION_TEXT: &str = "Sure.<!--ACTION-->{\"action\": \"suggest_command\", \"parameters\": {\"command\": \"ls\"}}<!--/ACTION-->";

    #[tokio::test]
    async fn test_text_action_fallback_proposes_action_from_text() {
        let (out, seen) = run_fallback(vec![
            AiEvent::TextDelta(ACTION_TEXT[..10].to_string()),
            AiEvent::TextDelta(ACTION_TEXT[10..].to_string()),
            AiEvent::Done,
        ])
        .await;
        assert!(seen.starts_with("base"), "marker format appended: {seen}");
        assert!(seen.contains("ACTION"));
        assert!(out.iter().any(|e| matches!(
            e,
            AiEvent::ActionProposed(AiAction::SuggestCommand { command }) if command == "ls"
        )));
        assert_eq!(out.last(), Some(&AiEvent::Done));
    }

    /// A refusal never releases an action (issue #647).
    #[tokio::test]
    async fn test_text_action_fallback_refused_never_proposes() {
        let (out, _) = run_fallback(vec![
            AiEvent::TextDelta(ACTION_TEXT.to_string()),
            AiEvent::Refused,
        ])
        .await;
        assert!(!out.iter().any(|e| matches!(e, AiEvent::ActionProposed(_))));
        assert_eq!(out.last(), Some(&AiEvent::Refused));
    }

    /// An answer cut off by the length limit never releases an action
    /// (Spec 0065 §3).
    #[tokio::test]
    async fn test_text_action_fallback_truncated_never_proposes() {
        let (out, _) = run_fallback(vec![
            AiEvent::TextDelta(ACTION_TEXT.to_string()),
            AiEvent::TextTruncated,
        ])
        .await;
        assert!(!out.iter().any(|e| matches!(e, AiEvent::ActionProposed(_))));
        assert_eq!(out.last(), Some(&AiEvent::TextTruncated));
    }

    #[tokio::test]
    async fn test_text_action_fallback_error_flushes_text_then_error() {
        let err = AiEvent::Error(ssh_manager_core::ai::AiError::RateLimited);
        let (out, _) = run_fallback(vec![
            AiEvent::TextDelta("Sure.".into()),
            err.clone(),
            AiEvent::TextDelta("after".into()),
        ])
        .await;
        assert_eq!(out, vec![AiEvent::TextDelta("Sure.".into()), err]);
    }

    #[tokio::test]
    async fn test_text_action_fallback_error_strips_markers_never_proposes() {
        let err = AiEvent::Error(ssh_manager_core::ai::AiError::RateLimited);
        let (out, _) = run_fallback(vec![
            AiEvent::TextDelta(ACTION_TEXT.to_string()),
            err.clone(),
        ])
        .await;
        assert_eq!(out, vec![AiEvent::TextDelta("Sure.".into()), err]);
    }

    #[tokio::test]
    async fn test_text_action_fallback_no_terminal_strips_markers_never_proposes() {
        let (out, _) = run_fallback(vec![AiEvent::TextDelta(ACTION_TEXT.to_string())]).await;
        assert_eq!(out, vec![AiEvent::TextDelta("Sure.".into())]);
    }

    const UNCLOSED: &str = "Sure.<!--ACTION-->{\"action\": \"sugg";

    fn rate_limited() -> AiEvent {
        AiEvent::Error(ssh_manager_core::ai::AiError::RateLimited)
    }

    /// Issue #1768: an unclosed block is cut in every incomplete arm.
    #[tokio::test]
    async fn test_text_action_fallback_unclosed_block_cut_before_error() {
        let (out, _) = run_fallback(vec![
            AiEvent::TextDelta(UNCLOSED[..12].to_string()),
            AiEvent::TextDelta(UNCLOSED[12..].to_string()),
            rate_limited(),
        ])
        .await;
        assert_eq!(
            out,
            vec![AiEvent::TextDelta("Sure.".into()), rate_limited()]
        );
    }

    #[tokio::test]
    async fn test_text_action_fallback_unclosed_block_cut_before_truncated() {
        let (out, _) = run_fallback(vec![
            AiEvent::TextDelta(UNCLOSED.to_string()),
            AiEvent::TextTruncated,
        ])
        .await;
        assert_eq!(
            out,
            vec![AiEvent::TextDelta("Sure.".into()), AiEvent::TextTruncated]
        );
    }

    #[tokio::test]
    async fn test_text_action_fallback_cut_off_start_marker_is_cut() {
        for (text, expected) in [
            ("Sure.<!--ACTI", "Sure."),
            ("Sure.<!--A", "Sure."),
            ("Sure.<!--", "Sure.<!--"),
            ("a <!-- note", "a <!-- note"),
        ] {
            let (out, _) = run_fallback(vec![
                AiEvent::TextDelta(text.to_string()),
                AiEvent::TextTruncated,
            ])
            .await;
            assert_eq!(
                out,
                vec![AiEvent::TextDelta(expected.into()), AiEvent::TextTruncated],
                "{text}"
            );
        }
    }

    #[tokio::test]
    async fn test_text_action_fallback_unclosed_block_cut_without_terminal() {
        let (out, _) = run_fallback(vec![AiEvent::TextDelta(UNCLOSED.to_string())]).await;
        assert_eq!(out, vec![AiEvent::TextDelta("Sure.".into())]);
    }

    #[tokio::test]
    async fn test_text_action_fallback_only_unclosed_block_emits_no_text() {
        let (out, _) = run_fallback(vec![
            AiEvent::TextDelta("<!--ACTION-->{\"act".to_string()),
            rate_limited(),
        ])
        .await;
        assert_eq!(out, vec![rate_limited()]);
    }

    #[tokio::test]
    async fn test_text_action_fallback_closed_invalid_block_stays_text_before_error() {
        let text = "<!--ACTION-->not json<!--/ACTION-->";
        let (out, _) =
            run_fallback(vec![AiEvent::TextDelta(text.to_string()), rate_limited()]).await;
        assert_eq!(out, vec![AiEvent::TextDelta(text.into()), rate_limited()]);
    }

    #[tokio::test]
    async fn test_text_action_fallback_closed_invalid_then_unclosed_block() {
        let text = "A<!--ACTION-->x<!--/ACTION-->B<!--ACTION-->{\"a";
        let (out, _) =
            run_fallback(vec![AiEvent::TextDelta(text.to_string()), rate_limited()]).await;
        assert_eq!(
            out,
            vec![
                AiEvent::TextDelta("A<!--ACTION-->x<!--/ACTION-->B".into()),
                rate_limited()
            ]
        );
    }

    /// Spec 0006 §4 stays for a complete answer: an unclosed block is text.
    #[tokio::test]
    async fn test_text_action_fallback_done_keeps_unclosed_block_as_text() {
        let (out, _) = run_fallback(vec![
            AiEvent::TextDelta(UNCLOSED.to_string()),
            AiEvent::Done,
        ])
        .await;
        assert_eq!(
            out,
            vec![AiEvent::TextDelta(UNCLOSED.into()), AiEvent::Done]
        );
    }

    /// Issue #1639: the answer to a provider question must reach the wrapped
    /// provider, or it would wait for it forever.
    #[test]
    fn test_resolve_confirmation_is_forwarded_to_the_wrapped_provider() {
        use std::sync::{Arc, Mutex};

        struct Recording(Arc<Mutex<Vec<(String, ConfirmationOutcome)>>>);
        impl AiProvider for Recording {
            fn send(&self, _c: RedactedContext) -> Pin<Box<dyn Stream<Item = AiEvent> + Send>> {
                Box::pin(futures::stream::empty())
            }
            fn resolve_confirmation(&self, request_id: &str, outcome: ConfirmationOutcome) {
                self.0
                    .lock()
                    .unwrap()
                    .push((request_id.to_string(), outcome));
            }
        }

        let log = Arc::new(Mutex::new(Vec::new()));
        let wrapped = TextActionFallback::new(Recording(log.clone()));
        wrapped.resolve_confirmation("r1", ConfirmationOutcome::Chosen("yes".into()));
        wrapped.resolve_confirmation("r2", ConfirmationOutcome::Cancelled);
        assert_eq!(
            *log.lock().unwrap(),
            vec![
                ("r1".to_string(), ConfirmationOutcome::Chosen("yes".into())),
                ("r2".to_string(), ConfirmationOutcome::Cancelled),
            ]
        );
    }
}
