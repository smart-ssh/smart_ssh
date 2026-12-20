//! Token estimation and model context windows (Spec 0057, §3.1).

use ssh_manager_core::ai::{
    fence_untrusted, ActionSchema, ChatMessage, MessageContent, ProviderType, RejectionReason,
    SessionContext, UntrustedKind,
};

/* --------------------- Token-Schätzung (Spec 0057, §3.1) ------------------- */

/// Grobe, providerunabhängige Heuristik: ~4 Byte pro Token — die
/// Standard-Faustregel für überwiegend ASCII-/lateinisch-lastigen Text
/// (Shell-Output, Notizen, Chat-Text), wie er hier weit überwiegt. Bewusst
/// KEIN echter Tokenizer pro Modell: unterschiedliche Provider/Modelle
/// verwenden unterschiedliche Tokenizer, ein exakter Nachbau für jeden
/// wäre unverhältnismäßiger Aufwand für eine Größe, die ohnehin nur einen
/// PROAKTIVEN Sicherheitsabstand vor dem harten Limit braucht (s.
/// [`super::COMPACTION_TRIGGER_RATIO`]) — dieselbe Heuristik-statt-Tokenizer-
/// Abwägung wie beim (hiermit abgelösten) `chat_context_truncation::
/// DEFAULT_CHAR_BUDGET` (ADR 0029), nur nicht mehr als fixe Zeichenzahl,
/// sondern als Prozentsatz des tatsächlichen, modellabhängigen
/// Kontextfensters ausgedrückt (s. [`model_context_window_tokens`]) — das
/// behebt den in Spec 0057 §3.1 genannten Diagnose-Fund (rohe Zeichen
/// unterschätzen systematisch), ohne die grundsätzliche Entscheidung aus
/// ADR 0029 zu verwerfen.
pub(super) const BYTES_PER_TOKEN_ESTIMATE: usize = 4;

/// Spec 0061, Abschnitt 3: `pub(crate)` (statt privat), damit
/// `crate::orchestration`s Rate-Limit-Gate für die schlanken Zweitmeinungs-/
/// Einschleusungs-Check-Aufrufe (die keinen vollen `SessionContext` wie
/// [`estimate_request_tokens`] bauen, sondern nur einen einzelnen
/// Text-String an den Provider schicken) denselben Schätzer direkt auf
/// diesem String aufrufen kann, statt ihn dafür extra in einen
/// `SessionContext` zu verpacken.
pub(crate) fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(BYTES_PER_TOKEN_ESTIMATE)
}

/// Grobe Schätzung des Text-Overheads der festen Wrapper-Tags, die
/// `ai_providers::{anthropic,openai_compatible}::format_command_result`
/// um `stdout`/`stderr` legt (`<command_execution_result>`, `<exit_code>`,
/// `<security_notice>`, ggf. `<cancelled_by_user>`/`<output_truncated>`) —
/// jene Funktion ist providerintern und wird nicht exportiert (s. ADR
/// 0048); eine Konstante statt exakter Nachbildung reicht für eine
/// KONSERVATIVE (eher zu hohe als zu niedrige) Schätzung.
const COMMAND_RESULT_WRAPPER_TOKEN_OVERHEAD: usize = 100;

/// Wie [`COMMAND_RESULT_WRAPPER_TOKEN_OVERHEAD`], für
/// `format_action_rejected` (deutlich kleinerer, fester Tag-Rahmen).
const ACTION_REJECTED_WRAPPER_TOKEN_OVERHEAD: usize = 20;

/// Schätzt die Post-Fencing-Größe einer einzelnen Nachricht (Spec 0057,
/// §3.1: "muss das Post-Fencing-Volumen bewerten"). `MessageContent::Text`
/// trägt in dieser Codebasis entweder gewöhnlichen KI-/Nutzer-Text (nie
/// gefenct) oder bereits VOR dem Ablegen in der Historie fertig gefencten
/// Inhalt (z. B. `execute_read_remote_file`s `<remote_file>`-Block, Spec
/// 0039) — in beiden Fällen ist der gespeicherte String bereits die
/// tatsächlich zu sendende Form, ein einfaches `estimate_tokens` genügt.
/// `MessageContent::CommandResult` dagegen wird ERST beim eigentlichen
/// Request-Aufbau in `ai-providers` gefenced (`fence_untrusted` läuft dort
/// über `stdout`/`stderr`) — hier wird dieselbe Funktion mit denselben
/// Parametern aufgerufen, um das tatsächliche Post-Fencing-Volumen zu
/// messen statt es nachzubilden/zu schätzen.
pub(super) fn estimate_message_tokens(message: &ChatMessage) -> usize {
    match &message.content {
        // Issue #2247: a failed action's text is the form that is sent.
        MessageContent::Text(text) | MessageContent::ActionError(text) => estimate_tokens(text),
        MessageContent::CommandResult {
            command, output, ..
        } => {
            let stdout_fenced = fence_untrusted(
                UntrustedKind::CommandStdout,
                command,
                &String::from_utf8_lossy(&output.stdout),
            );
            let stderr_fenced = fence_untrusted(
                UntrustedKind::CommandStderr,
                command,
                &String::from_utf8_lossy(&output.stderr),
            );
            estimate_tokens(command)
                + estimate_tokens(&stdout_fenced)
                + estimate_tokens(&stderr_fenced)
                + COMMAND_RESULT_WRAPPER_TOKEN_OVERHEAD
        }
        // Issue #162: gesendet wird die gefencte Form, s.
        // `WebActivity::to_model_text`.
        MessageContent::WebActivity(activity) => estimate_tokens(&activity.to_model_text()),
        MessageContent::ProviderActivity(_) => 0, // Issue #1639: display only
        // Issue #504: the core's own estimate stored with the reference.
        MessageContent::Extension(part) => part.estimated_tokens,
        // Issue #505: the sealed (fenced) form is what is sent.
        MessageContent::Sealed(sealed) => {
            estimate_tokens(&sealed.text_for_model())
                + if sealed.binary_bytes() > 0 {
                    ssh_manager_core::ai::BINARY_BLOCK_TOKEN_ESTIMATE
                } else {
                    0
                }
        }
        // Issue #545: the question and numbered labels are what is sent.
        MessageContent::Question {
            question, options, ..
        } => estimate_tokens(&ssh_manager_core::profiles::ask_user_model_text(
            question, options,
        )),
        MessageContent::ActionRejected { command, reason } => {
            let reason_text = match reason {
                RejectionReason::User | RejectionReason::Timeout | RejectionReason::Reconnect => "",
                RejectionReason::Blocked(reason) => reason.as_str(),
            };
            estimate_tokens(command)
                + estimate_tokens(reason_text)
                + ACTION_REJECTED_WRAPPER_TOKEN_OVERHEAD
        }
    }
}

pub(super) fn estimate_action_schemas_tokens(actions: &[ActionSchema]) -> usize {
    actions
        .iter()
        .map(|action| {
            let mut tokens = estimate_tokens(&action.name) + estimate_tokens(&action.description);
            for param in &action.parameters {
                tokens += estimate_tokens(&param.name) + estimate_tokens(&param.description);
            }
            tokens
        })
        .sum()
}

/// Schätzt die Gesamtgröße (in Token) dessen, was `context` tatsächlich an
/// den Provider senden würde — `system_context` (bereits fertig gefenct,
/// s. [`super::SystemContextParts::assemble`]) + Historie (Post-Fencing je
/// Nachricht, s. [`estimate_message_tokens`]) + die angebotenen
/// Werkzeug-Schemas (ändern sich nicht durch Kompaktierung, zählen aber
/// zur tatsächlichen Anfragegröße dazu — sonst würde die Schätzung
/// systematisch unterschätzen).
pub(crate) fn estimate_request_tokens(context: &SessionContext) -> usize {
    estimate_tokens(&context.system_context)
        + context
            .history
            .iter()
            .map(estimate_message_tokens)
            .sum::<usize>()
        + estimate_action_schemas_tokens(&context.available_actions)
}

/* -------------- Modell-Kontextfenster (Spec 0057, §3.1) -------------- */

/// Konservativer Default für unbekannte/generische Modelle
/// (`GenericOpenAiCompatible`/`Ollama`, oder ein unbekannter Modellname
/// bei einem bekannten Provider) — bewusst klein gewählt: lieber etwas zu
/// früh kompaktieren als bei einem tatsächlich kleinen Kontextfenster
/// (typische lokale/Ollama-Standardeinstellungen liegen oft nur bei
/// 2k-8k Token) zu spät. Die "sichere" Fehlrichtung ist immer "zu klein
/// annehmen", nie "zu groß" — ein zu großzügig angenommenes Fenster ist
/// genau der Fall, der den in Spec 0057 diagnostizierten Hänger
/// verursacht hat.
pub(super) const DEFAULT_CONTEXT_WINDOW_TOKENS: usize = 32_000;

/// Bestimmt das geschätzte Kontextfenster (in Token) des konfigurierten
/// Modells (Spec 0057, §3.1). Keine echte Modell-Registry (es gibt aktuell
/// keine Persistenz/Pflege für so etwas — `AiProviderConfig` trägt nur
/// einen freien `model: String`, s. ADR 0048) — eine kleine, bewusst NICHT
/// erschöpfende Namens-Heuristik für die aktuell gängigsten Modelle, mit
/// konservativem Fallback (s. [`DEFAULT_CONTEXT_WINDOW_TOKENS`]) für alles
/// Unbekannte/für selbstgehostete Modelle (`GenericOpenAiCompatible`/
/// `Ollama`), deren tatsächliches Kontextfenster von der lokalen
/// Konfiguration abhängt und von hier aus prinzipiell nicht bekannt sein
/// kann.
pub fn model_context_window_tokens(provider_type: ProviderType, model: &str) -> usize {
    let model = model.to_lowercase();
    match provider_type {
        // Alle aktuellen Claude-Modelle (Stand dieser Implementierung)
        // teilen sich ein 200k-Token-Kontextfenster — kein Bedarf für eine
        // Namens-Fallunterscheidung innerhalb von Anthropic.
        ProviderType::Anthropic => 200_000,
        ProviderType::OpenAi => {
            if model.contains("gpt-3.5") {
                16_000
            } else {
                // gpt-4o/gpt-4-turbo/gpt-4.1/o1/o3 u. a. — aktuell
                // durchweg mindestens 128k.
                128_000
            }
        }
        ProviderType::GenericOpenAiCompatible | ProviderType::Ollama | ProviderType::Extension => {
            DEFAULT_CONTEXT_WINDOW_TOKENS
        }
    }
}
