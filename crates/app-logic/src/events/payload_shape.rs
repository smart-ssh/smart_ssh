//! Issue #1010: JSON shape of the chat events that share payload structs.

use super::*;
use ssh_manager_core::sync::lock_tolerating_poison;

/// Issue #1010: `chat-error` JSON — `code` stays present as `null`,
/// absent provider details are omitted, present ones are camelCase.
#[test]
fn test_chat_error_payload_shape_with_and_without_details() {
    let emitter = TestEmitter::default();
    let sid = Uuid::new_v4();
    emit_chat_error(&emitter, sid, "boom".into(), None);
    emit_chat_error_with_details(
        &emitter,
        sid,
        "limit".into(),
        Some("ai_rate_limited"),
        ChatErrorDetails {
            provider_error_type: Some("t".into()),
            http_status: Some(429),
            provider_message: Some("m".into()),
            provider_name: Some("p".into()),
            timeout_secs: Some(30),
            access_returns: Some("later".into()),
            leftover_paths: Some(vec!["/etc/x".into()]),
            path: Some("/etc/y".into()),
            ai_text: None,
        },
    );
    let events = lock_tolerating_poison(&emitter.events);
    assert_eq!(events[0].0, "chat-error");
    assert_eq!(
        events[0].1,
        serde_json::json!({"sessionId": sid.to_string(), "message": "boom", "code": null})
    );
    assert_eq!(
        events[1].1,
        serde_json::json!({
            "sessionId": sid.to_string(), "message": "limit", "code": "ai_rate_limited",
            "providerErrorType": "t", "httpStatus": 429, "providerMessage": "m",
            "providerName": "p", "timeoutSecs": 30, "accessReturns": "later",
            "leftoverPaths": ["/etc/x"], "path": "/etc/y"
        })
    );
}

/// Issue #1010: all session-only events serialise to `{"sessionId": …}`.
#[test]
fn test_session_only_events_payload_shape() {
    let emitter = TestEmitter::default();
    let sid = Uuid::new_v4();
    emit_chat_response_truncated(&emitter, sid);
    emit_chat_web_research_unavailable(&emitter, sid);
    emit_chat_response_empty(&emitter, sid);
    emit_chat_response_refused(&emitter, sid);
    emit_chat_response_cancelled(&emitter, sid);
    emit_chat_queued_messages_sent(&emitter, sid);
    emit_chat_context_compacted(&emitter, sid);
    let events = lock_tolerating_poison(&emitter.events);
    let names: Vec<&str> = events.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(
        names,
        [
            "chat-response-truncated",
            "chat-web-research-unavailable",
            "chat-response-empty",
            "chat-response-refused",
            "chat-response-cancelled",
            "chat-queued-messages-sent",
            "chat-context-compacted"
        ]
    );
    for e in events.iter() {
        assert_eq!(e.1, serde_json::json!({"sessionId": sid.to_string()}));
    }
}

/// Issue #1816: wire format of `PreviousFile` — one tagged object per state,
/// `null` for a new file or an action without a target file.
#[test]
fn test_previous_file_wire_format_per_variant() {
    let text = PreviousFile::Text {
        content: "alt".into(),
    };
    let binary = PreviousFile::Binary { size: 42 };
    assert_eq!(
        serde_json::to_value(&text).unwrap(),
        serde_json::json!({"kind": "text", "content": "alt"})
    );
    assert_eq!(
        serde_json::to_value(&binary).unwrap(),
        serde_json::json!({"kind": "binary", "size": 42})
    );
    assert_eq!(
        serde_json::to_value(PreviousFile::TooLarge).unwrap(),
        serde_json::json!({"kind": "tooLarge"})
    );
    assert_eq!(
        serde_json::to_value(None::<PreviousFile>).unwrap(),
        serde_json::json!(null)
    );
}

/// Issue #1816: wire format of the transfer end states and progress kinds.
#[test]
fn test_sftp_transfer_end_and_progress_wire_format() {
    let emitter = TestEmitter::default();
    let (sid, tid) = (Uuid::new_v4(), Uuid::new_v4());
    emit_sftp_transfer_finished(&emitter, sid, tid, SftpTransferEnd::Finished);
    emit_sftp_transfer_finished(
        &emitter,
        sid,
        tid,
        SftpTransferEnd::Cancelled {
            incomplete_remote_path: Some("/t/up.bin".into()),
        },
    );
    emit_sftp_transfer_finished(
        &emitter,
        sid,
        tid,
        SftpTransferEnd::Stopped {
            incomplete_remote_path: None,
        },
    );
    emit_sftp_entries_finished(
        &emitter,
        sid,
        tid,
        SftpTransferEnd::Failed {
            error: "boom".into(),
            error_code: Some("SSH_SFTP_TREE_CHANGED"),
            incomplete_remote_path: None,
        },
        7,
    );
    emit_sftp_transfer_progress(&emitter, sid, tid, 10, Some(20), None);
    emit_sftp_entries_progress(&emitter, sid, tid, 3, None, false);
    let events = lock_tolerating_poison(&emitter.events);
    let ids = serde_json::json!({"sessionId": sid.to_string(), "transferId": tid.to_string()});
    let with = |extra: serde_json::Value| {
        let mut v = ids.clone();
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        v
    };
    assert_eq!(
        events[0].1,
        with(serde_json::json!({"end": {"state": "finished"}}))
    );
    assert_eq!(
        events[1].1,
        with(
            serde_json::json!({"end": {"state": "cancelled", "incompleteRemotePath": "/t/up.bin"}})
        )
    );
    assert_eq!(
        events[2].1,
        with(serde_json::json!({"end": {"state": "stopped"}}))
    );
    assert_eq!(
        events[3].1,
        with(serde_json::json!({
            "end": {"state": "failed", "error": "boom", "errorCode": "SSH_SFTP_TREE_CHANGED"},
            "entriesDone": 7
        }))
    );
    assert_eq!(
        events[4].1,
        with(serde_json::json!({"progress": {"kind": "bytes", "bytesDone": 10, "totalBytes": 20}}))
    );
    assert_eq!(
        events[5].1,
        with(
            serde_json::json!({"progress": {"kind": "entries", "done": 3, "total": null, "onServer": false}})
        )
    );
}
