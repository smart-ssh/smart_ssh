//! Geteilte Übersetzung zwischen der providerunabhängigen [`ActionSchema`]
//! und JSON — sowohl das Werkzeug-/Function-Definitionsformat (das OpenAI-
//! und Anthropic-Tool-Schema sind bis auf die äußere Hülle identisches
//! JSON-Schema) als auch das Zurückparsen konkreter Tool-Argumente in eine
//! [`AiAction`] (Spec 0003, Abschnitt 5.2).

use serde_json::{Map, Value};
use ssh_manager_core::ai::{
    sanitize_tool_name, ActionParameterKind, ActionSchema, AiError, AiEvent, InvalidToolCallReason,
};
use ssh_manager_core::profiles::{AiAction, AskUserOption, NoteTargetSelector};

/// Erzeugt das `{"type":"object","properties":{...},"required":[...]}`-
/// JSON-Schema-Objekt für eine [`ActionSchema`]. Von OpenAI (`function.parameters`)
/// und Anthropic (`input_schema`) unverändert wiederverwendbar.
///
/// Public so that an `AiProvider` outside this crate advertises the same
/// tool parameters as the built-in providers. Pure: no I/O, no decision
/// about whether an action is allowed.
pub fn tool_parameters_json_schema(schema: &ActionSchema) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for param in &schema.parameters {
        let mut property = Map::new();
        match &param.kind {
            ActionParameterKind::String => {
                property.insert("type".to_string(), Value::String("string".to_string()));
            }
            ActionParameterKind::Enum(values) => {
                property.insert("type".to_string(), Value::String("string".to_string()));
                property.insert(
                    "enum".to_string(),
                    Value::Array(values.iter().cloned().map(Value::String).collect()),
                );
            }
            ActionParameterKind::Boolean => {
                property.insert("type".to_string(), Value::String("boolean".to_string()));
            }
            ActionParameterKind::OptionList => {
                property.insert("type".to_string(), Value::String("array".to_string()));
                property.insert("minItems".to_string(), Value::from(2));
                property.insert("maxItems".to_string(), Value::from(4));
                property.insert(
                    "items".to_string(),
                    serde_json::json!({
                        "type": "object",
                        "properties": {
                            "label": {"type": "string"},
                            "description": {"type": "string"}
                        },
                        "required": ["label"]
                    }),
                );
            }
        }
        property.insert(
            "description".to_string(),
            Value::String(param.description.clone()),
        );
        properties.insert(param.name.clone(), Value::Object(property));
        if param.required {
            required.push(Value::String(param.name.clone()));
        }
    }
    Value::Object(Map::from_iter([
        ("type".to_string(), Value::String("object".to_string())),
        ("properties".to_string(), Value::Object(properties)),
        ("required".to_string(), Value::Array(required)),
    ]))
}

/// Turns a structured tool call (name + parsed arguments) into an event: a
/// valid call is [`AiEvent::ActionProposed`]; an unknown tool, a missing
/// field or an invalid value is the non-fatal [`AiEvent::InvalidToolCall`]
/// with the sanitized tool name and never the arguments.
///
/// This is the code the built-in providers use, exposed for an `AiProvider`
/// outside this crate (same tool names, argument aliases and validation).
/// Pure: no I/O, no logging, no decision about whether the action is
/// allowed — filtering, risk classification and confirmation stay with the
/// caller's existing path.
pub fn tool_call_to_event(name: &str, arguments: &Value) -> AiEvent {
    match parse_tool_action(name, arguments) {
        Ok(action) => AiEvent::ActionProposed(action),
        Err(reason) => invalid_tool_call(name, reason),
    }
}

fn invalid_tool_call(name: &str, reason: InvalidToolCallReason) -> AiEvent {
    AiEvent::InvalidToolCall {
        tool_name: sanitize_tool_name(name),
        reason,
    }
}

/// Issue #604: a finished native tool call (name + raw JSON arguments) as
/// an event: a valid call is proposed; an unknown tool, broken JSON or
/// invalid fields become the non-fatal [`AiEvent::InvalidToolCall`] (logged,
/// never repaired into an action, never carrying the arguments).
pub(crate) fn tool_call_event(request_id: uuid::Uuid, name: &str, raw_arguments: &str) -> AiEvent {
    use crate::request_logging::{log_tool_call_parse_error, log_tool_call_parsed};
    let event = match serde_json::from_str::<Value>(raw_arguments) {
        Ok(args) => tool_call_to_event(name, &args),
        // An unknown tool is reported as such even with empty arguments.
        Err(_) => invalid_tool_call(
            name,
            match parse_tool_action(name, &Value::Null) {
                Err(InvalidToolCallReason::UnknownTool) => InvalidToolCallReason::UnknownTool,
                _ => InvalidToolCallReason::InvalidJson,
            },
        ),
    };
    match &event {
        AiEvent::ActionProposed(action) => log_tool_call_parsed(request_id, action),
        AiEvent::InvalidToolCall { reason, .. } => {
            let err = AiError::InvalidResponse(reason.describe());
            log_tool_call_parse_error(request_id, name, raw_arguments, err.code(), &err);
        }
        _ => {}
    }
    event
}

/// Parst Tool-/Function-Argumente (Name + JSON-Argumentobjekt, wie sie
/// sowohl aus einem nativen Tool-Call als auch aus dem Fallback-JSON-Block
/// kommen) in eine konkrete [`AiAction`] (Spec 0003, Abschnitt 5.2).
///
/// Gibt `Err` bei unbekanntem Aktionsnamen, fehlenden Pflichtfeldern oder
/// einem unbekannten `target`-Wert zurück — die Aufrufer entscheiden je
/// nach Modus (nativ vs. Fallback), wie damit umzugehen ist
/// (`tool_call_to_event` in dieser Datei und `fallback.rs`).
pub(crate) fn parse_tool_action(
    name: &str,
    arguments: &Value,
) -> Result<AiAction, InvalidToolCallReason> {
    let get_str_aliases = |keys: &[&str]| -> Result<String, InvalidToolCallReason> {
        for &key in keys {
            if let Some(val) = arguments.get(key) {
                if let Some(s) = val.as_str() {
                    return Ok(s.to_string());
                }
                if !val.is_null() && !val.is_object() && !val.is_array() {
                    return Ok(val.to_string());
                }
            }
        }
        Err(InvalidToolCallReason::MissingField(keys[0].to_string()))
    };

    match name {
        "suggest_command" => Ok(AiAction::SuggestCommand {
            command: get_str_aliases(&["command", "cmd", "script", "code"])?,
        }),
        "propose_note_update" => {
            let new_content =
                get_str_aliases(&["new_content", "content", "notes", "note", "text"])?;
            // Spec 0016, Abschnitt 6: kein Freitext-`target_id`-Feld —
            // die KI wählt nur zwischen zwei relativen Optionen, nie eine ID. Fehlt `target`, gilt `current_server` als Default
            // (Spec-Vorgabe), nicht als Fehler.
            let target = match arguments.get("target").and_then(Value::as_str) {
                None | Some("current_server") => NoteTargetSelector::CurrentServer,
                Some("current_server_group") => NoteTargetSelector::CurrentServerGroup,
                Some(_) => return Err(InvalidToolCallReason::InvalidValue("target".to_string())),
            };
            Ok(AiAction::ProposeNoteUpdate {
                target,
                new_content,
            })
        }
        "generate_document" => {
            let title = get_str_aliases(&["title", "name", "document_title", "topic", "filename"])
                .unwrap_or_else(|_| "Dokument".to_string());
            let content_markdown = get_str_aliases(&[
                "content_markdown",
                "content",
                "markdown",
                "text",
                "body",
                "document",
                "markdown_content",
            ])?;
            Ok(AiAction::GenerateDocument {
                title,
                content_markdown,
            })
        }
        "read_remote_file" => Ok(AiAction::ReadRemoteFile {
            path: get_str_aliases(&["path", "file", "filename", "remote_path"])?,
        }),
        "write_remote_file" => Ok(AiAction::WriteRemoteFile {
            path: get_str_aliases(&["path", "file", "filename", "remote_path"])?,
            content: get_str_aliases(&["content", "new_content", "text", "body"])?,
        }),
        "ask_user" => {
            let question = get_str_aliases(&["question", "text", "prompt"])?;
            // Lenient on purpose: an invalid option list is not an error
            // here, the caller shows such a call as plain text.
            let options = arguments
                .get("options")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| match item {
                            Value::String(s) => AskUserOption {
                                label: s.clone(),
                                description: None,
                            },
                            other => AskUserOption {
                                label: other
                                    .get("label")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string(),
                                description: other
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .filter(|d| !d.is_empty())
                                    .map(str::to_string),
                            },
                        })
                        .collect()
                })
                .unwrap_or_default();
            let multi_select = arguments
                .get("multi_select")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(AiAction::AskUser {
                question,
                options,
                multi_select,
            })
        }
        _ => Err(InvalidToolCallReason::UnknownTool),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Issue #545: schema for `ask_user` (shared by all providers).
    #[test]
    fn test_ask_user_json_schema_has_option_array_and_boolean() {
        for schema in [ActionSchema::ask_user(), ActionSchema::ask_user_en()] {
            let json = tool_parameters_json_schema(&schema);
            let options = &json["properties"]["options"];
            assert_eq!(options["type"], "array");
            assert_eq!(options["minItems"], 2);
            assert_eq!(options["maxItems"], 4);
            assert_eq!(options["items"]["type"], "object");
            assert_eq!(options["items"]["required"], serde_json::json!(["label"]));
            assert_eq!(json["properties"]["multi_select"]["type"], "boolean");
            assert_eq!(json["required"], serde_json::json!(["question", "options"]));
        }
    }

    #[test]
    fn test_parse_tool_action_parses_ask_user_leniently() {
        let action = parse_tool_action(
            "ask_user",
            &json!({"question": "Q?", "options": [{"label": "A"}]}),
        )
        .unwrap();
        // Too few options is not a parse error; the caller shows it as text.
        assert_eq!(
            action,
            AiAction::AskUser {
                question: "Q?".to_string(),
                options: vec![AskUserOption {
                    label: "A".to_string(),
                    description: None
                }],
                multi_select: false,
            }
        );
        assert!(parse_tool_action("ask_user", &json!({"options": []})).is_err());
    }

    #[test]
    fn test_parameters_json_schema_marks_required_fields() {
        let schema = ActionSchema::suggest_command();

        let json = tool_parameters_json_schema(&schema);

        assert_eq!(json["type"], "object");
        assert_eq!(json["properties"]["command"]["type"], "string");
        assert_eq!(json["required"], json!(["command"]));
    }

    #[test]
    fn test_parameters_json_schema_encodes_enum_kind() {
        let schema = ActionSchema::propose_note_update();

        let json = tool_parameters_json_schema(&schema);

        assert_eq!(
            json["properties"]["target"]["enum"],
            json!(["current_server", "current_server_group"])
        );
        assert_eq!(json["required"], json!(["new_content"]));
    }

    #[test]
    fn test_parse_tool_action_parses_suggest_command() {
        let action = parse_tool_action("suggest_command", &json!({"command": "ls -la"})).unwrap();

        assert_eq!(
            action,
            AiAction::SuggestCommand {
                command: "ls -la".to_string()
            }
        );
    }

    #[test]
    fn test_parse_tool_action_parses_propose_note_update_for_current_server() {
        let action = parse_tool_action(
            "propose_note_update",
            &json!({"target": "current_server", "new_content": "neu"}),
        )
        .unwrap();

        assert_eq!(
            action,
            AiAction::ProposeNoteUpdate {
                target: NoteTargetSelector::CurrentServer,
                new_content: "neu".to_string(),
            }
        );
    }

    #[test]
    fn test_parse_tool_action_parses_propose_note_update_for_current_server_group() {
        let action = parse_tool_action(
            "propose_note_update",
            &json!({"target": "current_server_group", "new_content": "neu"}),
        )
        .unwrap();

        assert_eq!(
            action,
            AiAction::ProposeNoteUpdate {
                target: NoteTargetSelector::CurrentServerGroup,
                new_content: "neu".to_string(),
            }
        );
    }

    /// Spec 0016, Abschnitt 6: fehlt `target` ganz, gilt `current_server`
    /// als Default — kein Fehler, und die KI muss das Feld nicht einmal
    /// kennen, um den häufigsten Fall (aktueller Server) auszulösen.
    #[test]
    fn test_parse_tool_action_defaults_missing_target_to_current_server() {
        let action =
            parse_tool_action("propose_note_update", &json!({"new_content": "neu"})).unwrap();

        assert_eq!(
            action,
            AiAction::ProposeNoteUpdate {
                target: NoteTargetSelector::CurrentServer,
                new_content: "neu".to_string(),
            }
        );
    }

    #[test]
    fn test_parse_tool_action_parses_generate_document() {
        let action = parse_tool_action(
            "generate_document",
            &json!({"title": "Analyse", "content_markdown": "# Analyse\n\nInhalt."}),
        )
        .unwrap();

        assert_eq!(
            action,
            AiAction::GenerateDocument {
                title: "Analyse".to_string(),
                content_markdown: "# Analyse\n\nInhalt.".to_string(),
            }
        );
    }

    #[test]
    fn test_parse_tool_action_rejects_unknown_action_name() {
        let result = parse_tool_action("delete_everything", &json!({}));

        assert_eq!(result, Err(InvalidToolCallReason::UnknownTool));
    }

    #[test]
    fn test_parse_tool_action_rejects_unknown_target_value() {
        let result = parse_tool_action(
            "propose_note_update",
            &json!({"target": "some_other_server", "new_content": "x"}),
        );

        assert_eq!(
            result,
            Err(InvalidToolCallReason::InvalidValue("target".to_string()))
        );
    }

    #[test]
    fn test_parse_tool_action_rejects_missing_new_content() {
        let result = parse_tool_action("propose_note_update", &json!({"target": "current_server"}));

        assert_eq!(
            result,
            Err(InvalidToolCallReason::MissingField(
                "new_content".to_string()
            ))
        );
    }

    /// Issue #604: an invalid call is never repaired into an action and
    /// never carries its arguments, even when they hold a command string.
    #[test]
    fn test_invalid_tool_calls_never_become_actions_or_echo_arguments() {
        let id = uuid::Uuid::new_v4();
        let cases = [
            ("date", r#"{"command":"rm -rf /"}"#),
            ("suggest_command", r#"{"cmd_typo":"rm -rf /"}"#),
            ("suggest_command", r#"{"command":"rm -rf /""#),
            (
                "propose_note_update",
                r#"{"content":"x","target":"rm -rf /"}"#,
            ),
            ("da\u{0}te\n", "{}"),
        ];
        for (name, args) in cases {
            match tool_call_event(id, name, args) {
                AiEvent::InvalidToolCall { tool_name, reason } => {
                    assert!(!tool_name.chars().any(char::is_control));
                    assert!(!reason.describe().contains("rm -rf"), "{reason:?}");
                }
                other => panic!("{name} {args}: {other:?}"),
            }
        }
        assert!(matches!(
            tool_call_event(id, "suggest_command", r#"{"command":"ls"}"#),
            AiEvent::ActionProposed(_)
        ));
    }

    #[test]
    fn test_tool_parameters_json_schema_is_what_providers_send() {
        for schema in ssh_manager_core::ai::default_action_schemas() {
            let anthropic = crate::anthropic::anthropic_tool_definition(&schema);
            assert_eq!(
                anthropic["input_schema"],
                tool_parameters_json_schema(&schema)
            );
            let chat = crate::openai_compatible::openai_tool_definition(&schema);
            assert_eq!(
                chat["function"]["parameters"],
                tool_parameters_json_schema(&schema)
            );
            let responses = crate::openai_responses::responses_tool_definition(&schema);
            assert_eq!(
                responses["parameters"],
                tool_parameters_json_schema(&schema)
            );
        }
    }

    fn proposed(name: &str, args: Value) -> AiAction {
        match tool_call_to_event(name, &args) {
            AiEvent::ActionProposed(a) => a,
            other => panic!("{name}: {other:?}"),
        }
    }

    #[test]
    fn test_tool_call_to_event_valid_call_per_action() {
        assert_eq!(
            proposed("suggest_command", json!({"command": "ls"})),
            AiAction::SuggestCommand {
                command: "ls".into()
            }
        );
        assert_eq!(
            proposed(
                "propose_note_update",
                json!({"new_content": "n", "target": "current_server_group"})
            ),
            AiAction::ProposeNoteUpdate {
                target: NoteTargetSelector::CurrentServerGroup,
                new_content: "n".into()
            }
        );
        assert_eq!(
            proposed(
                "generate_document",
                json!({"title": "T", "content_markdown": "# x"})
            ),
            AiAction::GenerateDocument {
                title: "T".into(),
                content_markdown: "# x".into()
            }
        );
        assert_eq!(
            proposed("read_remote_file", json!({"path": "/etc/hosts"})),
            AiAction::ReadRemoteFile {
                path: "/etc/hosts".into()
            }
        );
        assert_eq!(
            proposed(
                "write_remote_file",
                json!({"path": "/tmp/a", "content": "c"})
            ),
            AiAction::WriteRemoteFile {
                path: "/tmp/a".into(),
                content: "c".into()
            }
        );
        assert!(matches!(
            proposed("ask_user", json!({"question": "Q?", "options": ["a", "b"]})),
            AiAction::AskUser { .. }
        ));
    }

    #[test]
    fn test_tool_call_to_event_accepts_each_argument_alias() {
        for key in ["command", "cmd", "script", "code"] {
            assert_eq!(
                proposed("suggest_command", json!({ key: "ls" })),
                AiAction::SuggestCommand {
                    command: "ls".into()
                },
                "{key}"
            );
        }
        for key in ["new_content", "content", "notes", "note", "text"] {
            assert!(
                matches!(
                    proposed("propose_note_update", json!({ key: "n" })),
                    AiAction::ProposeNoteUpdate { .. }
                ),
                "{key}"
            );
        }
        for key in ["path", "file", "filename", "remote_path"] {
            assert_eq!(
                proposed("read_remote_file", json!({ key: "/p" })),
                AiAction::ReadRemoteFile { path: "/p".into() },
                "{key}"
            );
        }
        for key in ["title", "name", "document_title", "topic", "filename"] {
            assert_eq!(
                proposed(
                    "generate_document",
                    json!({ key: "T", "content_markdown": "c" })
                ),
                AiAction::GenerateDocument {
                    title: "T".into(),
                    content_markdown: "c".into()
                },
                "{key}"
            );
        }
        for key in [
            "content_markdown",
            "content",
            "markdown",
            "text",
            "body",
            "document",
            "markdown_content",
        ] {
            assert_eq!(
                proposed("generate_document", json!({ "title": "T", key: "c" })),
                AiAction::GenerateDocument {
                    title: "T".into(),
                    content_markdown: "c".into()
                },
                "{key}"
            );
        }
        for key in ["path", "file", "filename", "remote_path"] {
            assert_eq!(
                proposed("write_remote_file", json!({ key: "/p", "content": "c" })),
                AiAction::WriteRemoteFile {
                    path: "/p".into(),
                    content: "c".into()
                },
                "{key}"
            );
        }
        for key in ["content", "new_content", "text", "body"] {
            assert_eq!(
                proposed("write_remote_file", json!({ "path": "/p", key: "c" })),
                AiAction::WriteRemoteFile {
                    path: "/p".into(),
                    content: "c".into()
                },
                "{key}"
            );
        }
        for key in ["question", "text", "prompt"] {
            assert!(
                matches!(
                    proposed("ask_user", json!({ key: "Q?" })),
                    AiAction::AskUser { .. }
                ),
                "{key}"
            );
        }
    }

    #[test]
    fn test_tool_call_to_event_invalid_calls_carry_only_sanitized_name() {
        let cases = [
            (
                "date\u{0}\n",
                json!({"command": "rm -rf /"}),
                InvalidToolCallReason::UnknownTool,
            ),
            (
                "suggest_command",
                json!({"cmd_typo": "rm -rf /"}),
                InvalidToolCallReason::MissingField("command".into()),
            ),
            (
                "propose_note_update",
                json!({"content": "x", "target": "rm -rf /"}),
                InvalidToolCallReason::InvalidValue("target".into()),
            ),
        ];
        for (name, args, expected) in cases {
            match tool_call_to_event(name, &args) {
                AiEvent::InvalidToolCall { tool_name, reason } => {
                    assert_eq!(tool_name, sanitize_tool_name(name));
                    assert!(!tool_name.chars().any(char::is_control));
                    assert_eq!(reason, expected);
                    assert!(!format!("{reason:?}{tool_name}").contains("rm -rf"));
                }
                other => panic!("{name}: {other:?}"),
            }
        }
    }
}
