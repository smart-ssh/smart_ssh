use super::*;

/// Spec 0024, Abschnitt 5: Codes müssen stabil und eindeutig sein — kein
/// Code darf für zwei unterschiedliche Fehlerarten doppelt vergeben sein.
#[test]
fn test_ai_error_codes_are_unique() {
    let samples = [
        AiError::AuthenticationFailed,
        AiError::RateLimited,
        AiError::NetworkError("x".to_string()),
        AiError::InvalidResponse("x".to_string()),
        AiError::ContextTooLarge,
        AiError::ProviderUnavailable("x".to_string()),
        AiError::ResponseTruncated,
        AiError::ModelNotFound("x".to_string()),
        AiError::ModelNoToolSupport("x".to_string()),
        AiError::LocalProviderUnreachable("x".to_string()),
        AiError::Timeout { secs: 90 },
        AiError::TotalDeadline { secs: 600 },
        AiError::WebResearchRejected("x".to_string()),
        AiError::InputUnsupported(MediaClass::Image),
        AiError::Overloaded { retry_after: None },
        AiError::Billing("x".to_string()),
        AiError::UsageLimit {
            detail: "x".to_string(),
            regain_access: None,
        },
        AiError::RejectedRequest("x".to_string()),
    ];
    let codes: Vec<&'static str> = samples.iter().map(AiError::code).collect();
    let mut unique = codes.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(
        codes.len(),
        unique.len(),
        "doppelt vergebener AiError-Code: {codes:?}"
    );
}

#[test]
fn test_ai_error_code_stable_across_payload_variation() {
    assert_eq!(
        AiError::NetworkError("a".to_string()).code(),
        AiError::NetworkError("b".to_string()).code(),
    );
    assert_eq!(
        AiError::Timeout { secs: 30 }.code(),
        AiError::Timeout { secs: 90 }.code(),
    );
}

/// Spec 0069, Teil A2: der `Display`-Text von `AiError::Timeout` muss
/// wörtlich der bisherigen, an fünf Stellen wiederholten
/// String-Konstruktion entsprechen (Log-Kontinuität) — kein neuer Text.
#[test]
fn test_timeout_display_matches_the_historical_wording_verbatim() {
    assert_eq!(
        AiError::Timeout { secs: 90 }.to_string(),
        "Keine Antwort vom KI-Provider seit über 90 Sekunden"
    );
}

/// Spec 0087, T12b (A1.5): der `Display`-Text von `ContextTooLarge`
/// nennt die Abhilfe (die Einstellung „Max. Antwortlänge (Tokens)"
/// niedriger setzen) statt nur den Zustand zu beschreiben.
#[test]
fn test_context_too_large_display_names_the_max_tokens_override_setting() {
    assert!(AiError::ContextTooLarge
        .to_string()
        .contains("Max. Antwortlänge"));
}
