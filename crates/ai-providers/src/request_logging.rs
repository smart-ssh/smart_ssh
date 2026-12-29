//! Gemeinsame Logging-Helfer für Spec 0016 ("Strukturiertes Logging &
//! Diagnose"), Abschnitt 4, Punkte 1–3 — geteilt zwischen
//! `AnthropicProvider` und `OpenAiCompatibleProvider`, damit das Format
//! nicht zwischen beiden auseinanderläuft (analog zu `crate::error`).
//!
//! `request_id` korreliert alle Log-Zeilen *eines* `AiProvider::send()`-
//! Aufrufs (s. `crate::anthropic::AnthropicProvider::send`-Kommentar zur
//! Design-Entscheidung, warum diese ID lokal pro Aufruf erzeugt wird statt
//! ein `SessionContext`-Feld zu sein).

use ssh_manager_core::ai::{
    default_log_redactor, AiError, AiUsage, MessageContent, OutputRedactor, RejectionReason,
    SessionContext,
};
use ssh_manager_core::profiles::AiAction;
use uuid::Uuid;

/// Spec 0094, A1.5: Höchstlänge des Provider-`body`, der als **Ausnahme**
/// weiterhin auf `warn` stehen bleibt. Spiegelt ein Provider Teile der
/// Anfrage in seiner Fehlermeldung, bleibt der Schaden auf diese Länge
/// begrenzt (Restrisiko, in der Spec benannt).
const MAX_LOGGED_BODY_LEN: usize = 512;

/// Kürzt auf `MAX_LOGGED_BODY_LEN` Zeichen.
///
/// **Reihenfolge ist sicherheitsrelevant**: Diese Funktion wird
/// ausschließlich auf schon redigierten Text angewandt. Umgekehrt — erst
/// kürzen, dann redigieren — würde die Kürzung ein Secret-Muster mitten
/// entzweischneiden, sodass kein Muster mehr greift und der Anfang des
/// Geheimnisses im Klartext stehen bliebe.
fn truncate_logged_body(redacted: &str) -> String {
    if redacted.chars().count() <= MAX_LOGGED_BODY_LEN {
        return redacted.to_string();
    }
    // Der Hinweis zählt zu den 512 Zeichen, statt sie zu überschreiten:
    // A1.5 sagt „auf höchstens 512 Zeichen gekürzt" über das, was im Log
    // steht (nicht: 512 Zeichen des Körpers plus Hinweis). Lieber etwas weniger Körper als eine Grenze, die nicht die
    // ist, die in der Spec steht.
    let head: String = redacted
        .chars()
        .take(MAX_LOGGED_BODY_LEN - TRUNCATION_MARKER.chars().count())
        .collect();
    format!("{head}{TRUNCATION_MARKER}")
}

/// Ersetzt den abgeschnittenen Rest in [`truncate_logged_body`].
const TRUNCATION_MARKER: &str = "… (gekürzt, vollständig nur auf debug)";

/// Der Marker muss in die Grenze passen, sonst unterläuft die Subtraktion in
/// [`truncate_logged_body`] — im Release-Bau ein Wrap auf einen riesigen
/// Wert, und das auf einem Fehlerpfad. Zur **Übersetzungszeit** geprüft, nicht
/// per Test: so ist der Fall nicht bloß
/// entdeckbar, sondern nicht baubar. `len()` (Bytes) statt `chars().count()`
/// ist hier die strengere Schranke und in einem `const` auswertbar.
const _: () = assert!(TRUNCATION_MARKER.len() < MAX_LOGGED_BODY_LEN);

/// Spec 0094, A2: Muster-basierte Redaction für die `debug`-Zeilen, die den
/// Inhalt tragen, den A1 aus den Zeilen ab `info` entfernt. In dieser Crate
/// gibt es keinen Session-Redactor, deshalb der prozessweite
/// [`default_log_redactor`] (eine Instanz, nicht je Aufruf neu gebaut).
///
/// Zusätzlich zu, nicht anstelle von [`redact_secrets`]: Letzteres ersetzt
/// die wörtlich bekannten eigenen Geheimnisse (API-Key,
/// `extra_headers`-Werte), der Redactor die allgemeinen Muster. Beide
/// Richtungen bleiben nötig — der Redactor kennt den konkreten Key nicht,
/// und `redact_secrets` kennt kein Muster.
fn redact_for_debug(text: &str, secrets: &[&str]) -> String {
    default_log_redactor().redact_text(&redact_secrets(text, secrets))
}

/// Spec 0094, A1.2: Was von der Historie ab `info` stehen bleibt, ist
/// ausschließlich Art und Länge je Eintrag — der Text selbst
/// (Chat-Nachrichten, Notizen, Kommandotexte) steht nur noch auf `debug`,
/// s. [`history_contents`].
///
/// Issue #143: `command_len` zählt Bytes wie `stdout_len`/`stderr_len` und
/// das gleichnamige Feld der Filter-Entscheidungszeile. `[text] len=` und
/// die Längen von `[web_activity]` zählen weiterhin Zeichen (ADR 0086,
/// Konsequenz 3).
pub(crate) fn history_shapes(context: &SessionContext) -> Vec<String> {
    context
        .history
        .iter()
        .map(|m| match &m.content {
            MessageContent::Text(t) => {
                format!("[text] len={}", t.chars().count())
            }
            MessageContent::ActionError(t) => {
                format!("[action_error] len={}", t.chars().count())
            }
            MessageContent::CommandResult {
                command,
                output,
                cancelled,
                ..
            } => format!(
                "[command_result] command_len={} exit={:?} stdout_len={} stderr_len={} \
                 cancelled={cancelled}",
                command.len(),
                output.exit_code,
                output.stdout.len(),
                output.stderr.len()
            ),
            // Nur die Art der Ablehnung, nicht der Text von
            // `RejectionReason::Blocked` — A1.2 lässt „Art und Länge" zu.
            // Der Text stammt heute aus der Filter-Entscheidung (Regel-ID
            // bzw. fester Grund) und trüge damit kein Kommando; ihn hier
            // trotzdem weglassen kostet nichts und hält die Zeile
            // unabhängig davon, woraus dieser Grund künftig gebaut wird.
            MessageContent::ActionRejected { command, reason } => format!(
                "[action_rejected] command_len={} reason={}",
                command.len(),
                reason.kind()
            ),
            // Issue #162: nur Art und Längen, keine Anfrage/URL/Seitentext.
            MessageContent::WebActivity(activity) => format!(
                "[web_activity] kind={:?} input_len={} results={} content_len={}",
                activity.kind,
                activity.input.chars().count(),
                activity.results.len(),
                activity.content.as_ref().map_or(0, |c| c.chars().count())
            ),
            // Issue #1639: never part of a request (removed before sending).
            MessageContent::ProviderActivity(_) => "[provider_activity] count=1".to_string(),
            // Issue #504: counts only, never label, id or content.
            MessageContent::Extension(_) => "[extension_part] count=1".to_string(),
            // Issue #505: count and binary bytes only, never label or content.
            MessageContent::Sealed(sealed) => format!(
                "[sealed_extension_part] count=1 binary_bytes={}",
                sealed.binary_bytes()
            ),
            // Issue #545: lengths only.
            MessageContent::Question {
                question, options, ..
            } => format!(
                "[question] len={} options={}",
                question.chars().count(),
                options.len()
            ),
        })
        .collect()
}

/// Der volle Inhalt je History-Eintrag — nur für die `debug`-Zeile (A2),
/// dort durch den Redactor gelaufen. Entspricht dem, was bis Spec 0094 auf
/// `info` stand.
pub(crate) fn history_contents(context: &SessionContext) -> Vec<String> {
    let redactor = default_log_redactor();
    context
        .history
        .iter()
        .map(|m| match &m.content {
            MessageContent::Text(t) => redactor.redact_text(t),
            MessageContent::ActionError(t) => {
                format!("[action_error] {}", redactor.redact_text(t))
            }
            MessageContent::CommandResult { command, output, cancelled, .. } => format!(
                "[command_result] {} (exit={:?}, stdout_len={}, stderr_len={}, cancelled={cancelled})",
                redactor.redact_text(command),
                output.exit_code,
                output.stdout.len(),
                output.stderr.len()
            ),
            MessageContent::ActionRejected { command, reason } => format!(
                "[action_rejected] {} ({})",
                redactor.redact_text(command),
                match reason {
                    RejectionReason::User => "user".to_string(),
                    RejectionReason::Blocked(reason) => {
                        format!("blocked: {}", redactor.redact_text(reason))
                    }
                    RejectionReason::Timeout => "timeout".to_string(),
                    RejectionReason::Reconnect => "reconnect".to_string(),
                }
            ),
            MessageContent::WebActivity(activity) => format!(
                "[web_activity] {:?} {} (results={}, content_len={})",
                activity.kind,
                redactor.redact_text(&activity.input),
                activity.results.len(),
                activity.content.as_ref().map_or(0, |c| c.chars().count())
            ),
            MessageContent::ProviderActivity(_) => "[provider_activity]".to_string(),
            // Issue #504: counts only, never label, id or content.
            MessageContent::Extension(_) => "[extension_part] count=1".to_string(),
            // Issue #505: count and binary bytes only, never label or content.
            MessageContent::Sealed(sealed) => format!(
                "[sealed_extension_part] count=1 binary_bytes={}",
                sealed.binary_bytes()
            ),
            // Issue #545: redacted text (debug line only).
            MessageContent::Question {
                question, options, ..
            } => format!(
                "[question] {} (options={})",
                redactor.redact_text(question),
                options.len()
            ),
        })
        .collect()
}

/// Spec 0016, Abschnitt 4, Punkt 1: der tatsächlich an den Provider
/// gesendete `SessionContext` — **nach** Redaction. Der hier ankommende
/// `context` wurde bereits in `app_logic::orchestration` redigiert, bevor
/// ein Kommando-Ergebnis überhaupt in `context.history` landete (s.
/// `OutputRedactor`, Spec 0006 Abschnitt 5) — diese Funktion loggt also nie
/// rohen, unredigierten Kommando-Output.
///
/// Spec 0094, A1.2/A2: `system_context` und die volle `history` stehen nicht
/// auf `info`. Ab `info` steht nur noch die Form
/// (s. [`history_shapes`]), der Inhalt auf einer eigenen `debug`-Zeile
/// (s. [`history_contents`]). Die Begründung von Spec 0016, warum
/// `CommandResult` hier nur als Kommando + Längen erscheint und nicht als
/// voller Output (der steht pro Ausführung in
/// `app_logic::orchestration::action_exec`), gilt auf der `debug`-Zeile
/// unverändert weiter.
pub(crate) fn log_outgoing_context(request_id: Uuid, context: &SessionContext) {
    let action_names: Vec<&str> = context
        .available_actions
        .iter()
        .map(|a| a.name.as_str())
        .collect();

    // Spec 0094, A1.2: `system_context` (Systemprompt samt Servernotizen)
    // und `history` (der volle Chatverlauf, Notiztexte, Kommandotexte)
    // standen hier roh auf `info` — die umfangreichste Inhaltsquelle im
    // ganzen Log. Ab `info` bleiben `request_id`, die Anzahl der Einträge,
    // die Namen der Aktionen und je Eintrag nur Art und Länge.
    tracing::info!(
        request_id = %request_id,
        history_len = context.history.len(),
        history_shapes = ?history_shapes(context),
        available_actions = ?action_names,
        "outgoing session context to AI provider",
    );
    // Spec 0094, A2: der Inhalt steht auf `debug` und redigiert.
    // `history_contents`/`redact_text` laufen nur, wenn diese Zeile
    // tatsächlich aufgezeichnet wird — `tracing`s Ereignis-Makros werten
    // ihre Feldausdrücke erst innerhalb des `if enabled`-Zweigs aus, den sie
    // selbst erzeugen.
    tracing::debug!(
        request_id = %request_id,
        system_context = %default_log_redactor().redact_text(&context.system_context),
        history = ?history_contents(context),
        "outgoing session context to AI provider (content)",
    );
}

/// Spec 0016, Abschnitt 4, Punkt 2: Text-Deltas zusammengefasst geloggt
/// (Gesamtlänge des Streams), nicht zeichenweise — die Spec erlaubt das
/// explizit ("reine Text-Deltas ggf. zusammengefasst statt Zeichen für
/// Zeichen").
pub(crate) fn log_text_delta_summary(request_id: Uuid, total_len: usize) {
    if total_len == 0 {
        return;
    }
    tracing::debug!(
        request_id = %request_id,
        text_len = total_len,
        "received text delta stream (summarized)",
    );
}

/// Spec 0080, A4: Am Ende jeder Runde des OpenAI-kompatiblen Providers
/// werden `text_len` (**auch bei 0**, anders als [`log_text_delta_summary`]
/// oben, das bei 0 ganz ausbleibt) und `reasoning_len` (Länge der
/// akkumulierten Denk-Deltas, `delta.reasoning_content`/`delta.reasoning`)
/// geloggt. Bewusst eine eigene Funktion statt [`log_text_delta_summary`]
/// zu erweitern: Spec 0080 §2 schließt Änderungen am Anthropic-Provider
/// aus, der Weiterhin `log_text_delta_summary` mit seinem bestehenden
/// "Skip bei 0"-Verhalten nutzt — genau der `text_len == 0`-Fall ist aber
/// der, den Spec 0080 sichtbar machen will (die leere, abgeschnittene
/// Runde aus §1, oft bei einem Reasoning-Modell, dessen Denk-Tokens das
/// Budget vor jedem Text aufbrauchen). Kein sensibler Inhalt: reine
/// Längenwerte, kein Text.
pub(crate) fn log_openai_round_summary(request_id: Uuid, text_len: usize, reasoning_len: usize) {
    tracing::info!(
        request_id = %request_id,
        text_len,
        reasoning_len,
        "AI response round ended (text/reasoning length)",
    );
}

/// warum ein Turn endete — Anthropics `stop_reason`
/// (`message_delta`) bzw. eines OpenAI-kompatiblen Providers `finish_reason`
/// (`choices[].finish_reason`) stehen in diesem Feld. Ohne es lässt sich ein beobachtetes "KI bricht mitten in der
/// Antwort ab, ohne das angekündigte Tool aufzurufen" nicht einordnen: `
/// end_turn`/`stop` (das Modell hat bewusst aufgehört) und `max_tokens`/
/// `length` (die Antwort wurde technisch abgeschnitten — ein Hinweis auf ein
/// zu niedriges Token-Limit, also ein echter Bug) sehen für den Nutzer
/// identisch aus ("die KI hört auf"), erfordern aber unterschiedliche
/// Reaktionen. Kein sensibler Inhalt: nur `request_id` + der rohe
/// Enum-/String-Wert des Providers.
///
/// `provider`: fester String je Aufrufer (`"anthropic"`/
/// `"openai_compatible"`): beide
/// Provider melden unter demselben Feldnamen `stop_reason`, ohne diese
/// Markierung ließe sich beim Log-Triagieren nicht erkennen, welches
/// Vokabular gilt (`end_turn` vs. `stop`).
pub(crate) fn log_stop_reason(request_id: Uuid, provider: &str, stop_reason: &str) {
    tracing::info!(
        request_id = %request_id,
        provider,
        stop_reason,
        "AI response turn ended",
    );
}

/// Spec 0064, Teil 5 / Issue #2048: the one usage line per completed
/// request, written where the provider emits [`AiEvent::RequestUsage`], so
/// it covers every request whether or not observers are registered. It
/// carries the final numbers (Anthropic's `output_tokens` only arrive with
/// `message_delta`), which makes the prompt-cache hit rate and the cost of a
/// session readable from the log. A field the provider did not send is
/// omitted from the line (an `Option` that is `None` records nothing), never
/// 0. Refused turns report too; errors and cut-off streams emit no
/// `RequestUsage` and so no line. Numbers and ids only: no prompt, response,
/// command or note content.
pub(crate) fn log_request_usage(request_id: Uuid, provider: &str, usage: &AiUsage) {
    tracing::info!(
        request_id = %request_id,
        provider,
        input_tokens = usage.input_tokens,
        output_tokens = usage.output_tokens,
        cache_read_tokens = usage.cache_read_tokens,
        cache_write_tokens = usage.cache_write_tokens,
        reasoning_tokens = usage.reasoning_tokens,
        web_search_requests = usage.web_search_requests,
        response_model = usage.response_model.as_deref(),
        service_tier = usage.service_tier.as_deref(),
        provider_reported_cost_usd = usage.provider_reported_cost_usd,
        "AI request token usage",
    );
}

/// Spec 0016, Abschnitt 4, Punkt 2: ein vollständig akkumuliertes
/// Tool-Call-JSON-Fragment, sobald ein Block abgeschlossen ist — "vollständig"
/// bezieht sich auf den fertigen Block, nicht auf jedes einzelne
/// Zwischen-Chunk (die läppern sich oft zu keinem gültigen JSON für sich
/// genommen).
/// Spec 0094, A1.3: `raw_arguments` sind die Argumente des Werkzeugaufrufs
/// — in der Praxis der vorgeschlagene Kommandotext bzw. ein Notiz- oder
/// Dateiinhalt. Ab `info` bleibt davon nur die Länge.
pub(crate) fn log_tool_call_fragment(request_id: Uuid, tool_name: &str, raw_arguments: &str) {
    tracing::info!(
        request_id = %request_id,
        tool_name,
        raw_arguments_len = raw_arguments.chars().count(),
        "received tool call fragment",
    );
    tracing::debug!(
        request_id = %request_id,
        tool_name,
        raw_arguments = %default_log_redactor().redact_text(raw_arguments),
        "received tool call fragment (arguments)",
    );
}

/// Spec 0016, Abschnitt 4, Punkt 3, Erfolgsfall.
///
/// Spec 0094, A1.3: `action = ?action` trug hier das volle `AiAction` — bei
/// `SuggestCommand` das Kommando, bei `ProposeNoteUpdate`/`WriteRemoteFile`
/// den kompletten neuen Inhalt. Ab `info` bleibt nur
/// [`AiAction::kind`] („Art der Aktion").
pub(crate) fn log_tool_call_parsed(request_id: Uuid, action: &AiAction) {
    tracing::info!(
        request_id = %request_id,
        action_kind = action.kind(),
        "tool call parsed successfully",
    );
    tracing::debug!(
        request_id = %request_id,
        action_kind = action.kind(),
        action = %default_log_redactor().redact_text(&format!("{action:?}")),
        "tool call parsed successfully (action)",
    );
}

/// Spec 0016, Abschnitt 4, Punkt 3, Fehlerfall: die **vollständige
/// Rohantwort** plus die genaue Fehlermeldung — genau das, was im
/// beobachteten `target_id ist keine gültige UUID`-Bugfall (Spec 0016,
/// Abschnitt 1/6) gefehlt hätte, um sofort zu sehen, was die KI tatsächlich
/// geschickt hat.
///
/// Spec 0094, A1.3: Genau diese „vollständige Rohantwort" ist der Inhalt,
/// den A1 ab `error` verbietet — und der Fehlertext daneben ist es
/// ebenfalls. Er gibt bei einem `serde_json::Error` einen Ausschnitt der
/// Eingabe wieder und bei `AiError::InvalidResponse` den Argumentwert, der
/// die Validierung nicht bestand (z. B. „`target_id` ist keine gültige
/// UUID: <wert>"). Ab `error` bleiben deshalb nur Werkzeugname,
/// Argumentlänge und `error_code`; beides Rohe steht auf `debug`.
///
/// `error_code` kommt von der Aufrufstelle, weil sie den `AiError` kennt,
/// der aus diesem Fehlschlag tatsächlich entsteht — `error` selbst ist hier
/// nur `dyn Display` (bei kaputtem JSON ein `serde_json::Error`, das keinen
/// Code hat).
pub(crate) fn log_tool_call_parse_error(
    request_id: Uuid,
    tool_name: &str,
    raw_arguments: &str,
    error_code: &str,
    error: &dyn std::fmt::Display,
) {
    tracing::error!(
        request_id = %request_id,
        tool_name,
        raw_arguments_len = raw_arguments.chars().count(),
        code = error_code,
        "tool call parsing/validation failed",
    );
    tracing::debug!(
        request_id = %request_id,
        tool_name,
        code = error_code,
        raw_arguments = %default_log_redactor().redact_text(raw_arguments),
        error = %default_log_redactor().redact_text(&error.to_string()),
        "tool call parsing/validation failed (arguments and error text)",
    );
}

/// Spec 0049, Fund 2: loggt die **Fehlerantwort** des Providers (die
/// ausgehende Anfrage loggt `log_outgoing_context` oben), damit die
/// Diagnose eines Tester-Problems nicht raten muss. Ergänzt
/// die verständliche UI-Meldung (Spec 0047, Fund D2), ersetzt sie nicht.
///
/// Für einen nicht-erfolgreichen HTTP-Status, **bevor** `body` von
/// `crate::error::map_http_status` auf eine der u. U. detailärmeren
/// `AiError`-Varianten (`AuthenticationFailed`/`RateLimited` sind Unit-
/// Varianten ohne Status/Body) reduziert wird — deshalb wird hier an den
/// eigentlichen Aufrufstellen geloggt (mit dem noch vollständigen
/// `status`/`body`), nicht erst am gemeinsamen App-Shell-Chokepoint, wo
/// diese Information für 401/429 bereits verloren wäre.
///
/// Redaction-Invariante (Spec 0016/gilt auch hier laut Spec 0049): `body`
/// ist strikt der Response-Body des Providers, nie die ausgehenden
/// Request-Header — der eigene API-Key kann dort unter normalen Umständen
/// gar nicht auftauchen. Trotzdem wird defensiv geprüft, ob einer der
/// `secrets` (API-Key, s. Aufrufstellen — bei `OpenAiCompatibleProvider`
/// zusätzlich jeder `extra_headers`-Wert, s. Spec 0025 Abschnitt 3: dort
/// landen in der Praxis zusätzliche Auth-Token, die ein Gateway/Proxy in
/// einer Fehlermeldung spiegeln könnte) wörtlich in `body` vorkommt und in
/// diesem Fall ersetzt — dieselbe "Logs sind kein Schlupfloch für
/// Secrets"-Regel wie bei
/// `app_logic::orchestration::action_exec::log_command_execution`.
pub(crate) fn log_provider_error_response(
    request_id: Uuid,
    status: u16,
    body: &str,
    error: &AiError,
    secrets: &[&str],
) {
    log_provider_error_response_with_id(request_id, None, status, body, error, secrets);
}

/// Issue #599: as [`log_provider_error_response`], plus the provider's own
/// request id (response header, when present) and the provider's error type
/// (parsed from the body) on the same WARN line.
pub(crate) fn log_provider_error_response_with_id(
    request_id: Uuid,
    provider_request_id: Option<&str>,
    status: u16,
    body: &str,
    error: &AiError,
    secrets: &[&str],
) {
    let info = crate::error::ProviderErrorInfo::from_body(body);
    // Spec 0094, A1.5 — die **einzige** Ausnahme von A1: `body` bleibt auf
    // `warn`, weil eine Fehlkonfiguration (falsches Modell, falscher
    // Gateway-Pfad, abgelehnter Key) sich ohne die Antwort des Providers
    // nicht diagnostizieren lässt. Neu ist die Reihenfolge: **erst**
    // redigieren (wörtliche Secrets **und** Muster), **dann** kürzen — nie
    // umgekehrt, sonst schneidet die Kürzung ein Muster an und der Anfang
    // eines Geheimnisses bleibt stehen.
    let redacted = redact_for_debug(body, secrets);
    tracing::warn!(
        request_id = %request_id,
        provider_request_id = provider_request_id.unwrap_or("-"),
        status,
        error_type = info.error_type.as_deref().or(info.code.as_deref()).unwrap_or("-"),
        code = error.code(),
        body = %truncate_logged_body(&redacted),
        "AI provider returned an error response",
    );
    // Spec 0094, A2: Was die Kürzung wegnimmt, steht auf `debug` — sonst
    // wäre bei einer langen Provider-Antwort genau die Information verloren,
    // für die diese Zeile existiert (Spec 0049, Fund 2).
    if redacted.chars().count() > MAX_LOGGED_BODY_LEN {
        tracing::debug!(
            request_id = %request_id,
            status,
            code = error.code(),
            body = %redacted,
            "AI provider returned an error response (full body)",
        );
    }
}

/// Issue #599: one WARN line for every AI error that ends a request, with
/// the local `request_id`, the provider's own request id (when it sent one),
/// the HTTP status or `"stream"`, the provider's error type, the error code
/// and the provider message. Provider and model come from the request span
/// (see `crate::overload::with_overload_retry`).
///
/// The message is the ADR 0086 exception: redacted first (literal secrets and
/// patterns), cut to 512 bytes afterwards, never the other way round. No
/// prompt or command content is logged here.
pub(crate) fn log_provider_error(
    request_id: Uuid,
    provider_request_id: Option<&str>,
    status: Option<u16>,
    error_type: Option<&str>,
    error: &AiError,
    message: &str,
    secrets: &[&str],
) {
    let redacted = redact_for_debug(message, secrets);
    let status_text = status.map_or_else(|| "stream".to_string(), |s| s.to_string());
    tracing::warn!(
        request_id = %request_id,
        provider_request_id = provider_request_id.unwrap_or("-"),
        status = %status_text,
        error_type = error_type.unwrap_or("-"),
        code = error.code(),
        message = %truncate_logged_body(&redacted),
        "AI provider error ended the request",
    );
    if redacted.chars().count() > MAX_LOGGED_BODY_LEN {
        tracing::debug!(
            request_id = %request_id,
            code = error.code(),
            message = %redacted,
            "AI provider error ended the request (full message)",
        );
    }
}

/// Spec 0051, Teil 1: ein HTTP 429, das automatisch mit Backoff
/// wiederholt wird — bewusst eine eigene Log-Zeile statt
/// [`log_provider_error_response`] wiederzuverwenden: Letztere markiert
/// einen *terminalen* Fehler (der Aufrufer bricht danach ab), während ein
/// 429 hier gerade *nicht* terminal ist. Dieselbe Redaction-Regel gilt
/// trotzdem (`body` könnte im Prinzip Header-Werte eines Proxys spiegeln,
/// s. [`log_provider_error_response`]-Doc-Kommentar).
pub(crate) fn log_provider_rate_limited_retry(
    request_id: Uuid,
    attempt: u32,
    body: &str,
    delay: std::time::Duration,
    secrets: &[&str],
) {
    // Spec 0094, A1.5: dieselbe Behandlung wie bei
    // [`log_provider_error_response`] — dieselbe Art Inhalt (Antwortkörper
    // des Providers), dieselbe Reihenfolge (redigieren, dann kürzen).
    let redacted = redact_for_debug(body, secrets);
    tracing::warn!(
        request_id = %request_id,
        attempt,
        delay_ms = delay.as_millis() as u64,
        body = %truncate_logged_body(&redacted),
        "AI provider rate-limited the request (429) — retrying with backoff",
    );
    if redacted.chars().count() > MAX_LOGGED_BODY_LEN {
        tracing::debug!(
            request_id = %request_id,
            attempt,
            body = %redacted,
            "AI provider rate-limited the request (429) — retrying with backoff (full body)",
        );
    }
}

/// Gegenstück zu [`log_provider_error_response`] für einen Transport-
/// Fehler (Verbindungsaufbau, Timeout, TLS, ...) — hier existiert kein
/// HTTP-Status/Response-Body, nur die über `Display` lesbare Fehlermeldung.
///
/// Die Meldung kann Secrets enthalten: `reqwest::Error`s `Display` hängt bei einem
/// Verbindungsfehler die Ziel-URL an, und `base_url` ist ein vom Nutzer
/// editierbares Feld (Spec 0049, Fund 1 trimmt es explizit) — ein Nutzer
/// könnte dort z. B. `https://user:token@proxy.intern/v1` eintragen. Das
/// URL-Muster des Log-Redactors in [`redact_for_debug`] maskiert das Passwort
/// einer `user:pass@`-Userinfo (die Userinfo selbst bleibt stehen);
/// die übergebenen `secrets` (wörtliche eigene Geheimnisse wie der API-Key)
/// werden wie bei [`log_provider_error_response`] zusätzlich ersetzt.
///
/// Spec 0094, A1.7: Das `Display` eines `AiError` kann Inhalt tragen
/// (`ModelNotFound` den vollen Antworttext des Providers, `InvalidResponse`
/// Argumentwerte). Deshalb steht ab `warn` nur `code()`; der Text steht auf
/// `debug`.
pub(crate) fn log_provider_transport_error(request_id: Uuid, error: &AiError, secrets: &[&str]) {
    tracing::warn!(
        request_id = %request_id,
        code = error.code(),
        "AI provider transport/connection error",
    );
    tracing::debug!(
        request_id = %request_id,
        code = error.code(),
        error = %redact_for_debug(&error.to_string(), secrets),
        "AI provider transport/connection error (message)",
    );
}

/// Spec 0087, A1.6: eine erkannte Kontextgrenzen-400-Antwort wurde bereits
/// über [`log_provider_error_response`] mit Status + redigiertem Körper
/// geloggt (Spec 0049, Fund 2 — derselbe Pfad wie jeder andere
/// Providerfehler) — diese Funktion ergänzt nur die Debug-Zeile für den
/// tatsächlichen Retry-Schritt: altes und neues Budget, kein Körper (nichts
/// zu redigieren, reine Zahlen).
pub(crate) fn log_context_limit_retry(request_id: Uuid, old_max_tokens: u32, new_max_tokens: u32) {
    tracing::debug!(
        request_id = %request_id,
        old_max_tokens,
        new_max_tokens,
        "retrying with a smaller budget after a context-length error",
    );
}

/// Ersetzt jedes wörtliche Vorkommen jedes nicht-leeren Eintrags aus
/// `secrets` in `text` durch `[REDACTED]` (ein leerer Eintrag würde sonst
/// via `str::replace` jedes Zeichen "ersetzen").
fn redact_secrets(text: &str, secrets: &[&str]) -> String {
    let mut redacted = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            redacted = redacted.replace(secret, "[REDACTED]");
        }
    }
    redacted
}

#[cfg(test)]
mod tests;
