use super::*;
use crate::test_support::{
    clear_log_buffer, debug_log_lines, install_test_subscriber_once, log_buffer_text,
    log_lines_at_info_or_above,
};
use serde_json::Value;

/// Issue #504: an extension part shows up as a count only — never label,
/// opaque reference or extension name, at any level.
#[test]
fn test_extension_part_is_logged_as_count_only() {
    let ctx = crate::content::test_fixtures::context_with_extension_part("report.pdf");
    for line in history_shapes(&ctx)
        .into_iter()
        .chain(history_contents(&ctx))
    {
        for leaked in ["report.pdf", "OPAQUEID", "OPAQUEKIND", "extname"] {
            assert!(!line.contains(leaked), "{leaked} in {line}");
        }
    }
    assert!(history_shapes(&ctx)
        .iter()
        .any(|l| l == "[extension_part] count=1"));
}

#[test]
fn test_provider_error_response_logs_status_and_code_redacted() {
    install_test_subscriber_once();
    clear_log_buffer();

    let error = AiError::AuthenticationFailed;
    log_provider_error_response(
        Uuid::new_v4(),
        401,
        "invalid x-api-key",
        &error,
        &["sk-ant-real-secret-key"],
    );

    let log_text = log_buffer_text();
    assert!(log_text.contains("401"));
    assert!(log_text.contains("AI_AUTH_FAILED"));
    assert!(log_text.contains("invalid x-api-key"));
}

/// Der eigentliche Testfall aus der Spec: "ein simulierter Provider-401
/// landet redigiert im Log (Key nicht)" — konstruiert absichtlich einen
/// Body, der den API-Key wörtlich enthält (der worst case, den die
/// Redaction abfangen soll, auch wenn ein echter Provider das nicht
/// tut), und prüft, dass der Key selbst nirgends im Log-Output landet.
#[test]
fn test_provider_error_response_never_logs_the_api_key_verbatim() {
    install_test_subscriber_once();
    clear_log_buffer();

    let api_key = "sk-ant-real-secret-key";
    let error = AiError::AuthenticationFailed;
    log_provider_error_response(
        Uuid::new_v4(),
        401,
        &format!("invalid credentials for key {api_key}"),
        &error,
        &[api_key],
    );

    let log_text = log_buffer_text();
    assert!(
        !log_text.contains(api_key),
        "der API-Key darf unter keinen Umständen im Log-Output auftauchen: {log_text}"
    );
    assert!(
        log_text.contains("REDACTED"),
        "der Redaction-Platzhalter muss stattdessen im Log stehen: {log_text}"
    );
}

/// `extra_headers`
/// (Spec 0025, Abschnitt 3) können ein zweites Auth-Token tragen, nicht
/// nur den API-Key — muss ebenfalls redigiert werden, wenn es als
/// zusätzliches Secret übergeben wird.
#[test]
fn test_provider_error_response_redacts_every_given_secret_not_just_the_first() {
    install_test_subscriber_once();
    clear_log_buffer();

    let api_key = "sk-ant-real-secret-key";
    let extra_header_token = "gateway-token-xyz";
    let error = AiError::AuthenticationFailed;
    log_provider_error_response(
        Uuid::new_v4(),
        401,
        &format!("rejected: key={api_key} token={extra_header_token}"),
        &error,
        &[api_key, extra_header_token],
    );

    let log_text = log_buffer_text();
    assert!(
        !log_text.contains(api_key),
        "API-Key darf nicht im Log stehen: {log_text}"
    );
    assert!(
        !log_text.contains(extra_header_token),
        "extra_headers-Wert darf nicht im Log stehen: {log_text}"
    );
}

/// Spec 0094, A1.7: Der Code bleibt ab `warn`, die Fehlermeldung wandert
/// auf `debug`. Der Test prüft je Level getrennt, nicht nur dass beides
/// *irgendwo* im Mitschnitt vorkommt.
#[test]
fn test_provider_transport_error_logs_code_at_warn_and_the_message_only_at_debug() {
    install_test_subscriber_once();
    clear_log_buffer();

    let error = AiError::NetworkError("connection refused".to_string());
    log_provider_transport_error(Uuid::new_v4(), &error, &[]);

    let info_or_above = log_lines_at_info_or_above();
    assert!(
        info_or_above.iter().any(|l| l.contains("AI_NETWORK_ERROR")),
        "der Fehlercode muss ab warn sichtbar bleiben: {info_or_above:?}"
    );
    assert!(
        !info_or_above
            .iter()
            .any(|l| l.contains("connection refused")),
        "die Fehlermeldung darf ab warn nicht mehr stehen (A1.7): {info_or_above:?}"
    );
    let debug_lines = debug_log_lines();
    assert!(
        debug_lines.iter().any(|l| l.contains("connection refused")),
        "auf debug muss die Meldung erhalten bleiben (A2): {debug_lines:?}"
    );
}

// --- Spec 0094: T4, T5, T8 ---------------------------------------------

/// s. `ssh_manager_core::filter::tests::SECRET_0094` — bewusst eine Form,
/// die der Redactor **nicht** erkennt, damit die Tests A1 prüfen und
/// nicht die Redaction.
const SECRET_0094: &str = "geheim-0094";

/// Spec 0095 §5: `-p'…'` (angehängter Wert) erkennt der Redactor seit
/// Spec 0095. Stattdessen die Form mit Leerzeichen, die Spec 0095 §5 als
/// Grenze führt — dort ist im Text kein Passwort erkennbar, der Wert
/// hinter `-p ` ist für den MySQL-Client der Datenbankname.
fn secret_command() -> String {
    format!("mysql -u root -p {SECRET_0094} -e 'select 1'")
}

/// Issue #143: `command_len` in `history_shapes` zählt Bytes, wie das
/// gleichnamige Feld der Filter-Entscheidungszeile. `€` ist in UTF-8
/// drei Bytes lang — `echo €€€` hat 8 Zeichen, aber 14 Bytes.
/// Gegenprobe: mit `command.chars().count()` stünde hier 8.
#[test]
fn test_143_history_shapes_report_command_len_in_bytes() {
    use ssh_manager_core::ai::{ChatMessage, Role};
    use ssh_manager_core::ssh::CommandOutput;

    let command = "echo €€€";
    assert_eq!(command.len(), 14);
    assert_eq!(command.chars().count(), 8);

    let context = SessionContext {
        system_context: String::new(),
        history: vec![
            ChatMessage {
                role: Role::ActionResult,
                content: MessageContent::CommandResult {
                    command: command.to_string(),
                    output: CommandOutput {
                        stdout: "€\n".as_bytes().to_vec(),
                        stderr: Vec::new(),
                        exit_code: Some(0),
                        truncated: false,
                    },
                    cancelled: false,
                    waiting_for_input: false,
                },
            },
            ChatMessage {
                role: Role::ActionResult,
                content: MessageContent::ActionRejected {
                    command: command.to_string(),
                    reason: RejectionReason::User,
                },
            },
        ],
        available_actions: Vec::new(),
        max_tokens_hint: None,
    };

    let shapes = history_shapes(&context);

    assert_eq!(shapes.len(), 2, "{shapes:?}");
    assert!(
        shapes[0].starts_with("[command_result] command_len=14 "),
        "command_len muss Bytes zählen: {shapes:?}"
    );
    assert_eq!(
        shapes[1], "[action_rejected] command_len=14 reason=user",
        "command_len muss Bytes zählen: {shapes:?}"
    );
    assert!(
        !shapes.iter().any(|s| s.contains('€') || s.contains("echo")),
        "kein Kommandotext in den Formen (Spec 0094, A1.2): {shapes:?}"
    );
}

/// Spec 0094, T4: Der ausgehende Kontext ist die umfangreichste
/// Inhaltsquelle im Log — Systemprompt, Chatverlauf, Kommandotexte,
/// Kommandoausgaben. Alle vier Sorten in einem Kontext, jede mit dem
/// Geheimnis.
#[test]
fn test_t4_0094_outgoing_context_logs_no_content_at_info() {
    use ssh_manager_core::ai::{ActionSchema, ChatMessage, Role};
    use ssh_manager_core::ssh::CommandOutput;

    install_test_subscriber_once();
    clear_log_buffer();

    let context = SessionContext {
        system_context: format!("Serverhinweis: das Passwort ist {SECRET_0094}"),
        history: vec![
            ChatMessage {
                role: Role::User,
                content: MessageContent::Text(format!("bitte {} ausführen", secret_command())),
            },
            ChatMessage {
                role: Role::ActionResult,
                content: MessageContent::CommandResult {
                    command: secret_command(),
                    output: CommandOutput {
                        stdout: format!("ok, {SECRET_0094}\n").into_bytes(),
                        stderr: Vec::new(),
                        exit_code: Some(0),
                        truncated: false,
                    },
                    cancelled: false,
                    waiting_for_input: false,
                },
            },
            ChatMessage {
                role: Role::ActionResult,
                content: MessageContent::ActionRejected {
                    command: secret_command(),
                    reason: RejectionReason::Blocked(format!("Regel greift auf {SECRET_0094}")),
                },
            },
        ],
        available_actions: vec![ActionSchema {
            name: "execute_command".to_string(),
            description: "führt ein Kommando aus".to_string(),
            parameters: Vec::new(),
        }],
        max_tokens_hint: None,
    };

    log_outgoing_context(Uuid::new_v4(), &context);

    let info_or_above = log_lines_at_info_or_above();
    assert!(
        !info_or_above.iter().any(|l| l.contains(SECRET_0094)),
        "weder system_context noch ein History-Eintrag darf ab info Inhalt tragen: \
         {info_or_above:?}"
    );
    assert!(
        !info_or_above.iter().any(|l| l.contains("mysql")),
        "auch der Kommandotext selbst darf ab info nicht stehen: {info_or_above:?}"
    );
    let line = info_or_above
        .iter()
        .find(|l| l.contains("outgoing session context to AI provider"))
        .expect("die Kontext-Zeile muss weiterhin ab info entstehen");
    assert!(
        line.contains("\"history_len\":3"),
        "die Anzahl der History-Einträge muss erhalten bleiben (A1.2): {line}"
    );
    assert!(
        line.contains("execute_command"),
        "die Namen der Aktionen müssen erhalten bleiben (A1.2): {line}"
    );
    for shape in [
        "[text] len=",
        "[command_result] command_len=",
        "exit=Some(0)",
    ] {
        assert!(
            line.contains(shape),
            "Art und Länge je Eintrag müssen erhalten bleiben (A1.2), fehlt {shape:?}: {line}"
        );
    }
    assert!(
        line.contains("[action_rejected] command_len=") && line.contains("reason=blocked"),
        "auch die abgelehnte Aktion braucht Art und Länge (A1.2): {line}"
    );

    // A2: auf debug steht der Inhalt weiterhin.
    let debug_lines = debug_log_lines();
    assert!(
        debug_lines.iter().any(
            |l| l.contains("outgoing session context to AI provider (content)")
                && l.contains("mysql")
        ),
        "A2 verlangt eine debug-Zeile mit dem bisherigen Inhalt: {debug_lines:?}"
    );
}

/// Spec 0094, T5: Werkzeugaufruf in allen drei Formen — rohes Fragment,
/// geparste Aktion, Parse-Fehler. Beim Parse-Fehler trägt der
/// **Fehlertext** das Geheimnis (so wie `AiError::InvalidResponse` einen
/// beanstandeten Argumentwert wiedergibt); ab `error` darf nur der Code
/// bleiben.
#[test]
fn test_t5_0094_tool_call_logs_no_arguments_or_error_text_at_info() {
    install_test_subscriber_once();
    clear_log_buffer();

    let raw = format!(r#"{{"command":"{}"}}"#, secret_command());
    let request_id = Uuid::new_v4();
    log_tool_call_fragment(request_id, "execute_command", &raw);
    log_tool_call_parsed(
        request_id,
        &AiAction::SuggestCommand {
            command: secret_command(),
        },
    );
    let parse_error =
        AiError::InvalidResponse(format!("target ist kein bekannter Wert: {SECRET_0094}"));
    log_tool_call_parse_error(
        request_id,
        "execute_command",
        &raw,
        parse_error.code(),
        &parse_error,
    );

    let info_or_above = log_lines_at_info_or_above();
    assert!(
        !info_or_above.iter().any(|l| l.contains(SECRET_0094)),
        "weder Argumente noch Aktion noch Fehlertext dürfen ab info Inhalt tragen: \
         {info_or_above:?}"
    );
    assert!(
        !info_or_above.iter().any(|l| l.contains("mysql")),
        "der Kommandotext darf ab info nicht stehen: {info_or_above:?}"
    );
    assert!(
        info_or_above
            .iter()
            .any(|l| l.contains("\"code\":\"AI_INVALID_RESPONSE\"")),
        "beim Parse-Fehler muss der Fehlercode ab error stehen (A1.3): {info_or_above:?}"
    );
    assert!(
        info_or_above
            .iter()
            .any(|l| l.contains("\"action_kind\":\"suggest_command\"")),
        "die Art der Aktion muss erhalten bleiben (A1.3): {info_or_above:?}"
    );
    assert!(
        info_or_above
            .iter()
            .any(|l| l.contains("\"raw_arguments_len\":")),
        "die Länge der Argumente muss erhalten bleiben (A1.3): {info_or_above:?}"
    );

    let debug_lines = debug_log_lines();
    assert!(
        debug_lines.iter().any(|l| l.contains(SECRET_0094)),
        "A2 verlangt den bisherigen Inhalt auf debug: {debug_lines:?}"
    );
}

/// Spec 0094, T8a: A1.5 lässt den `body` auf `warn` stehen — dann muss
/// aber der Redactor greifen. Das Geheimnis steht hier in einer Form, die
/// er **kennt** (`--password=`), und bewusst in den ersten 100 Zeichen,
/// also weit vor der Kürzungsgrenze: geprüft wird die Redaction, nicht
/// dass die Kürzung das Geheimnis zufällig abschneidet.
#[test]
fn test_t8a_0094_provider_error_body_is_redacted_before_it_reaches_warn() {
    install_test_subscriber_once();
    clear_log_buffer();

    let body = format!(r#"{{"error":{{"message":"rejected --password={SECRET_0094}"}}}}"#);
    assert!(
        body.chars().count() < 100,
        "der Treffer muss vor der Kürzungsgrenze liegen"
    );
    let error = AiError::AuthenticationFailed;

    log_provider_error_response(Uuid::new_v4(), 401, &body, &error, &[]);

    let info_or_above = log_lines_at_info_or_above();
    assert!(
        !info_or_above.iter().any(|l| l.contains(SECRET_0094)),
        "der Redactor muss den body vor der warn-Zeile säubern: {info_or_above:?}"
    );
    assert!(
        info_or_above.iter().any(|l| l.contains("REDACTED")),
        "der Platzhalter muss stattdessen dort stehen: {info_or_above:?}"
    );
}

/// Spec 0094, T8b: Kürzung auf 512 Zeichen. Geprüft wird das `body`-Feld
/// selbst, nicht die Zeilenlänge — die trägt noch Zeitstempel, Level und
/// die übrigen Felder.
#[test]
fn test_t8b_0094_provider_error_body_is_truncated_to_512_characters_at_warn() {
    install_test_subscriber_once();
    clear_log_buffer();

    let body = "A".repeat(2000);
    let error = AiError::RateLimited;

    log_provider_error_response(Uuid::new_v4(), 429, &body, &error, &[]);

    let info_or_above = log_lines_at_info_or_above();
    let line = info_or_above
        .iter()
        .find(|l| l.contains("AI provider returned an error response"))
        .expect("die warn-Zeile muss entstehen");
    let parsed: Value = serde_json::from_str(line).expect("Log-Zeile ist JSON");
    let logged_body = parsed["fields"]["body"]
        .as_str()
        .expect("body-Feld muss ein String sein");
    // Exakt, nicht `<=`: bei 2000 Zeichen Eingabe greift die Kürzung
    // sicher, und dann steht die Grenze auf dem Zeichen. `<=` allein
    // bliebe auch grün, wenn die Kürzung viel zu früh zuschlüge — und
    // Übertruncation nimmt genau die Diagnoseinformation weg, für die
    // A1.5 die Ausnahme überhaupt macht.
    assert_eq!(
        logged_body.chars().count(),
        MAX_LOGGED_BODY_LEN,
        "A1.5: genau {MAX_LOGGED_BODY_LEN} Zeichen im gekürzten Fall: {logged_body}"
    );
    assert!(
        logged_body.ends_with(TRUNCATION_MARKER),
        "der Hinweis auf die Kürzung muss am Ende stehen: {logged_body}"
    );
    assert!(
        logged_body.starts_with("AAAA"),
        "der Anfang des body muss erhalten bleiben, sonst ist die Zeile wertlos: \
         {logged_body}"
    );
    assert!(
        debug_log_lines().iter().any(|l| l.contains("(full body)")),
        "A2: was die Kürzung wegnimmt, muss auf debug stehen"
    );
}

/// Spec 0094, T8c: `AiError::ModelNotFound` trägt den vollen Antworttext
/// des Providers in seinem `Display` — geloggt über
/// `log_provider_transport_error`, die A1.7-Stelle dieser Crate. Das
/// Geheimnis steht hier in einer Form, die der Redactor **nicht** kennt,
/// und es ist kein bekanntes `secrets`-Element: Nur weil A1.7 das Feld
/// ganz entfernt, taucht es ab `warn` nicht auf.
#[test]
fn test_t8c_0094_model_not_found_display_never_reaches_warn() {
    install_test_subscriber_once();
    clear_log_buffer();

    let error = AiError::ModelNotFound(format!(
        r#"{{"error":{{"message":"unknown model, try mysql -u root -p {SECRET_0094}"}}}}"#
    ));

    log_provider_transport_error(Uuid::new_v4(), &error, &[]);

    let info_or_above = log_lines_at_info_or_above();
    assert!(
        !info_or_above.iter().any(|l| l.contains(SECRET_0094)),
        "das Display eines AiError darf ab warn nicht mehr geloggt werden (A1.7): \
         {info_or_above:?}"
    );
    assert!(
        info_or_above
            .iter()
            .any(|l| l.contains("AI_MODEL_NOT_FOUND")),
        "der Fehlercode muss ab warn bleiben (A1.7): {info_or_above:?}"
    );
}

/// `reqwest`s `Display` für einen Transport-Fehler hängt die Ziel-URL an — steht
/// dort (weil der Nutzer sie z. B. mit eingebetteter Proxy-Auth als
/// `base_url` eingetragen hat) ein Secret drin, muss auch das hier
/// redigiert werden, nicht nur beim HTTP-Fehler-Body.
#[test]
fn test_provider_transport_error_redacts_secret_embedded_in_the_message() {
    install_test_subscriber_once();
    clear_log_buffer();

    let embedded_secret = "user:proxy-token-123";
    let error = AiError::NetworkError(format!(
        "error sending request for url (https://{embedded_secret}@proxy.intern/v1)"
    ));
    log_provider_transport_error(Uuid::new_v4(), &error, &[embedded_secret]);

    let log_text = log_buffer_text();
    assert!(
        !log_text.contains(embedded_secret),
        "in der URL eingebettetes Secret darf nicht im Log stehen: {log_text}"
    );
}

/// Spec 0072, X1: ein Anbieter-Fehlertext ist nicht vertrauenswürdig —
/// selbst wenn `map_http_status` daraus (strukturell, über
/// `error.type == "not_found_error"`) ein `ModelNotFound` macht, dessen
/// Wert den vollen Body wörtlich enthält (s. `crate::error`-Test
/// `test_model_not_found_value_carries_the_full_body_for_downstream_
/// redaction`), muss ein darin eingebettetes, als `secrets` bekanntes
/// Secret weiterhin redigiert werden. Nutzt denselben Redaction-Pfad wie
/// jeder andere `AiError` (`redact_secrets`, oben bereits durch
/// `test_provider_error_response_never_logs_the_api_key_verbatim` u. a.
/// belegt) — dieser Test bestätigt nur, dass der neue, strukturierte
/// `ModelNotFound`-Fall über denselben Pfad läuft und keine Ausnahme
/// davon ist, prüft **nicht** einen neuen Redaction-Mechanismus. Deckt
/// bewusst nicht den Fall ab, dass der Provider-Text ein Secret enthält,
/// das nicht in `secrets` steht — dafür gibt es auf diesem Pfad (Spec
/// 0072 §5) keinen Muster-basierten Redactor.
/// Issue #599: one WARN line per failed request with request id, the
/// provider's request id, status or "stream", error type, code and the
/// redacted message — a secret in the provider message never appears.
#[test]
fn test_issue_599_stream_error_line_has_all_fields_and_redacts_message() {
    install_test_subscriber_once();
    clear_log_buffer();
    let request_id = Uuid::new_v4();
    let error = AiError::Overloaded { retry_after: None };

    log_provider_error(
        request_id,
        Some("req_provider_123"),
        None,
        Some("overloaded_error"),
        &error,
        "Overloaded, key sk-live-hunter2 echoed",
        &["sk-live-hunter2"],
    );

    let lines = log_lines_at_info_or_above();
    let line = lines
        .iter()
        .find(|l| l.contains("AI provider error ended the request"))
        .unwrap_or_else(|| panic!("WARN line missing: {lines:?}"));
    assert!(line.contains("WARN"), "{line}");
    for needle in [
        request_id.to_string().as_str(),
        "req_provider_123",
        "stream",
        "overloaded_error",
        "AI_PROVIDER_OVERLOADED",
        "Overloaded",
    ] {
        assert!(line.contains(needle), "{needle} missing in {line}");
    }
    assert!(!line.contains("sk-live-hunter2"), "{line}");
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.contains("AI provider error ended the request"))
            .count(),
        1
    );
}

/// Issue #599: the message is cut to 512 characters after redaction.
#[test]
fn test_issue_599_error_line_message_is_truncated() {
    install_test_subscriber_once();
    clear_log_buffer();
    log_provider_error(
        Uuid::new_v4(),
        None,
        Some(529),
        None,
        &AiError::Overloaded { retry_after: None },
        &"B".repeat(2000),
        &[],
    );
    let lines = log_lines_at_info_or_above();
    let line = lines
        .iter()
        .find(|l| l.contains("AI provider error ended the request"))
        .unwrap();
    assert!(line.matches('B').count() <= MAX_LOGGED_BODY_LEN, "{line}");
}

/// Issue #599: HTTP error line carries the provider request id and error
/// type from the body; no prompt text appears (the log function never
/// sees the request).
#[test]
fn test_issue_599_http_error_line_has_provider_request_id_and_type_but_no_prompt() {
    install_test_subscriber_once();
    clear_log_buffer();
    let body = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low"}}"#;
    let error = AiError::Billing("invalid_request_error: credit".to_string());

    log_provider_error_response_with_id(Uuid::new_v4(), Some("req_http_9"), 400, body, &error, &[]);

    let text = log_buffer_text();
    assert!(text.contains("req_http_9"), "{text}");
    assert!(text.contains("invalid_request_error"), "{text}");
    assert!(text.contains("AI_PROVIDER_BILLING"), "{text}");
    assert!(!text.contains("PROMPT-TEXT-599"), "{text}");
}

#[test]
fn test_model_not_found_error_response_redacts_a_placeholder_secret_in_the_body() {
    install_test_subscriber_once();
    clear_log_buffer();

    let placeholder_secret = "sk-live-hunter2";
    let body = format!(
        r#"{{"error":{{"type":"not_found_error","message":"model: x (key {placeholder_secret})"}}}}"#
    );
    let error = crate::error::map_http_status(reqwest::StatusCode::NOT_FOUND, &body);
    assert!(matches!(error, AiError::ModelNotFound(_)));

    log_provider_error_response(Uuid::new_v4(), 404, &body, &error, &[placeholder_secret]);

    let log_text = log_buffer_text();
    assert!(
        !log_text.contains(placeholder_secret),
        "der Platzhalter darf in keiner geloggten Zeile auftauchen: {log_text}"
    );
    assert!(log_text.contains("AI_MODEL_NOT_FOUND"));
}

/// `end_turn` (Modell hat bewusst aufgehört) und
/// `max_tokens` (Antwort technisch abgeschnitten) müssen im Log klar
/// unterscheidbar sein — sonst lässt sich ein "KI bricht mitten in der
/// Antwort ab" nicht einordnen.
#[test]
fn test_log_stop_reason_distinguishes_end_turn_from_max_tokens() {
    install_test_subscriber_once();

    clear_log_buffer();
    log_stop_reason(Uuid::new_v4(), "anthropic", "end_turn");
    let log_text = log_buffer_text();
    assert!(log_text.contains("end_turn"));
    assert!(!log_text.contains("max_tokens"));

    clear_log_buffer();
    log_stop_reason(Uuid::new_v4(), "anthropic", "max_tokens");
    let log_text = log_buffer_text();
    assert!(log_text.contains("max_tokens"));
}

/// Spec 0080, A4: anders als [`log_text_delta_summary`] muss diese
/// Funktion `text_len` AUCH BEI 0 loggen — genau der Fall, den Spec
/// 0080 sichtbar machen will.
#[test]
fn test_log_openai_round_summary_logs_zero_text_len_and_reasoning_len() {
    install_test_subscriber_once();
    clear_log_buffer();

    log_openai_round_summary(Uuid::new_v4(), 0, 42);

    let log_text = log_buffer_text();
    assert!(
        log_text.contains("\"text_len\":0"),
        "text_len muss auch bei 0 geloggt werden: {log_text}"
    );
    assert!(
        log_text.contains("\"reasoning_len\":42"),
        "reasoning_len muss die Länge der Denk-Deltas tragen: {log_text}"
    );
}
