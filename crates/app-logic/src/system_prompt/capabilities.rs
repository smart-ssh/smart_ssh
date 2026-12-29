//! Issue #1667: what the server of a session allows the AI to do — the tool
//! list, the prompt section and the refusal of an action it cannot carry out.

use super::{session_action_schemas, PromptLanguage};
use crate::session::SessionCapabilities;

/// Issue #1667: what an AI tool needs from the server of the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequiredCapability {
    /// Command execution (`suggest_command`).
    Exec,
    /// The SFTP subsystem (`read_remote_file`, `write_remote_file`).
    Sftp,
}

impl RequiredCapability {
    /// The one place that says which tool needs which capability; `tool` is
    /// the tool name, which is also [`AiAction::kind`].
    ///
    /// [`AiAction::kind`]: ssh_manager_core::profiles::AiAction::kind
    pub fn of_tool(tool: &str) -> Option<Self> {
        match tool {
            "suggest_command" => Some(Self::Exec),
            "read_remote_file" | "write_remote_file" => Some(Self::Sftp),
            _ => None,
        }
    }

    /// Whether the server of the session offers it.
    pub fn is_offered(self, capabilities: SessionCapabilities) -> bool {
        match self {
            Self::Exec => capabilities.exec,
            Self::Sftp => capabilities.sftp,
        }
    }

    /// The error code and the message when the action was refused for lack of
    /// it. The message says nothing was run.
    pub fn refusal(self) -> (&'static str, &'static str) {
        match self {
            Self::Exec => (
                crate::error::ACTION_EXEC_MISSING,
                "This server does not allow running commands; the command was not run.",
            ),
            Self::Sftp => (
                crate::error::ACTION_SFTP_MISSING,
                "This server offers no file access (SFTP); the file action was not run.",
            ),
        }
    }
}

/// Issue #1667: the tool list of a session limited to what its server
/// offers. Without command execution `suggest_command` is dropped, without
/// SFTP the two file tools. With both, the list equals
/// [`session_action_schemas`].
pub fn available_action_schemas(
    language: PromptLanguage,
    capabilities: SessionCapabilities,
) -> Vec<ssh_manager_core::ai::ActionSchema> {
    let mut schemas = session_action_schemas(language);
    schemas.retain(|schema| {
        RequiredCapability::of_tool(&schema.name)
            .is_none_or(|needed| needed.is_offered(capabilities))
    });
    schemas
}

/// Issue #1667: the section that tells the AI what its server does not
/// allow, appended after the allow-rules section. Empty when the server
/// offers both command execution and SFTP, so such a prompt stays
/// byte-identical.
pub fn capabilities_section(language: PromptLanguage, capabilities: SessionCapabilities) -> String {
    let no_exec = match language {
        PromptLanguage::De => {
            "Dieser Server erlaubt keine Befehlsausführung. Du kannst nur Dateien lesen und schreiben, mit read_remote_file und write_remote_file."
        }
        PromptLanguage::En | PromptLanguage::Other(_) => {
            "This server does not allow running commands. You can only read and write files with read_remote_file and write_remote_file."
        }
    };
    let no_sftp = match language {
        PromptLanguage::De => {
            "Dieser Server bietet keinen Dateizugriff (SFTP). Du kannst nur Befehle vorschlagen."
        }
        PromptLanguage::En | PromptLanguage::Other(_) => {
            "This server offers no file access (SFTP). You can only propose commands."
        }
    };
    let no_both = match language {
        PromptLanguage::De => {
            "Dieser Server erlaubt weder Befehlsausführung noch Dateizugriff (SFTP). Du kannst keine Befehle vorschlagen und keine Dateien lesen oder schreiben."
        }
        PromptLanguage::En | PromptLanguage::Other(_) => {
            "This server allows neither running commands nor file access (SFTP). You cannot propose commands or read or write files."
        }
    };
    let text = match (capabilities.exec, capabilities.sftp) {
        (true, true) => return String::new(),
        (false, true) => no_exec,
        (true, false) => no_sftp,
        (false, false) => no_both,
    };
    format!("\n\n{text}")
}

/// Issue #1667: the capability `action` needs and the server of the session
/// lacks, or `None` if it can run.
pub fn missing_capability(
    action: &ssh_manager_core::profiles::AiAction,
    capabilities: SessionCapabilities,
) -> Option<RequiredCapability> {
    RequiredCapability::of_tool(action.kind()).filter(|needed| !needed.is_offered(capabilities))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_prompt::{base_prompt, ResponseLanguage};

    fn caps(exec: bool, sftp: bool) -> SessionCapabilities {
        SessionCapabilities {
            exec,
            sftp,
            ..SessionCapabilities::ASSUMED
        }
    }

    fn tool_names(language: PromptLanguage, caps: SessionCapabilities) -> Vec<String> {
        available_action_schemas(language, caps)
            .into_iter()
            .map(|s| s.name)
            .collect()
    }

    /// Issue #1848: the tool-name mapping agrees with what each action needs.
    /// The exhaustive `match` fails to compile for a new `AiAction` variant
    /// without an arm, and the sample list is checked against the tool names
    /// the model is offered, so a variant offered as a chat tool without a
    /// sample fails too (a variant that is not offered as a chat tool is only
    /// covered by the exhaustive `match`).
    #[test]
    fn test_every_action_kind_maps_to_the_capability_it_needs() {
        use ssh_manager_core::profiles::AiAction;
        let actions = [
            AiAction::SuggestCommand {
                command: String::new(),
            },
            AiAction::ProposeNoteUpdate {
                target: ssh_manager_core::profiles::NoteTargetSelector::CurrentServer,
                new_content: String::new(),
            },
            AiAction::GenerateDocument {
                title: String::new(),
                content_markdown: String::new(),
            },
            AiAction::ReadRemoteFile {
                path: String::new(),
            },
            AiAction::WriteRemoteFile {
                path: String::new(),
                content: String::new(),
            },
            AiAction::AskUser {
                question: String::new(),
                options: Vec::new(),
                multi_select: false,
            },
        ];
        for language in [PromptLanguage::De, PromptLanguage::En] {
            let mut offered: Vec<String> = session_action_schemas(language)
                .into_iter()
                .map(|s| s.name)
                .collect();
            let mut sampled: Vec<String> = actions.iter().map(|a| a.kind().to_string()).collect();
            offered.sort();
            sampled.sort();
            assert_eq!(sampled, offered, "samples must cover every offered tool");
        }
        for action in &actions {
            let needed = match action {
                AiAction::SuggestCommand { .. } => Some(RequiredCapability::Exec),
                AiAction::ReadRemoteFile { .. } | AiAction::WriteRemoteFile { .. } => {
                    Some(RequiredCapability::Sftp)
                }
                AiAction::ProposeNoteUpdate { .. }
                | AiAction::GenerateDocument { .. }
                | AiAction::AskUser { .. } => None,
            };
            assert_eq!(RequiredCapability::of_tool(action.kind()), needed);
            // And the refusal follows the same mapping.
            let nothing = caps(false, false);
            assert_eq!(missing_capability(action, nothing), needed);
        }
    }

    /// Issue #1667: with both capabilities the tool list and the prompt are
    /// exactly what they were before.
    #[test]
    fn test_full_capabilities_change_neither_tools_nor_prompt() {
        for language in [PromptLanguage::De, PromptLanguage::En] {
            assert_eq!(
                available_action_schemas(language, caps(true, true)),
                session_action_schemas(language)
            );
            assert_eq!(capabilities_section(language, caps(true, true)), "");
        }
    }

    #[test]
    fn test_without_exec_the_command_tool_is_gone_and_the_prompt_says_so() {
        for (language, text) in [
            (
                PromptLanguage::En,
                "This server does not allow running commands. You can only read and write files with read_remote_file and write_remote_file.",
            ),
            (
                PromptLanguage::Other(ResponseLanguage {
                    code: "fr",
                    name: "French",
                }),
                "This server does not allow running commands. You can only read and write files with read_remote_file and write_remote_file.",
            ),
            (
                PromptLanguage::De,
                "Dieser Server erlaubt keine Befehlsausführung. Du kannst nur Dateien lesen und schreiben, mit read_remote_file und write_remote_file.",
            ),
        ] {
            let names = tool_names(language, caps(false, true));
            assert!(!names.contains(&"suggest_command".to_string()), "{names:?}");
            assert!(names.contains(&"read_remote_file".to_string()));
            assert!(names.contains(&"write_remote_file".to_string()));
            assert_eq!(
                capabilities_section(language, caps(false, true)),
                format!("\n\n{text}")
            );
        }
    }

    #[test]
    fn test_without_sftp_the_file_tools_are_gone_and_the_prompt_says_so() {
        for (language, text) in [
            (
                PromptLanguage::En,
                "This server offers no file access (SFTP). You can only propose commands.",
            ),
            (
                PromptLanguage::De,
                "Dieser Server bietet keinen Dateizugriff (SFTP). Du kannst nur Befehle vorschlagen.",
            ),
        ] {
            let names = tool_names(language, caps(true, false));
            assert!(names.contains(&"suggest_command".to_string()));
            assert!(!names.contains(&"read_remote_file".to_string()), "{names:?}");
            assert!(!names.contains(&"write_remote_file".to_string()), "{names:?}");
            assert_eq!(
                capabilities_section(language, caps(true, false)),
                format!("\n\n{text}")
            );
        }
    }

    /// The static base prompt (prompt cache) never mentions capabilities.
    #[test]
    fn test_base_prompt_is_independent_of_capabilities() {
        let base = base_prompt(PromptLanguage::En, "web-01");
        assert!(!base.contains("does not allow running commands"));
        assert!(!base.contains("offers no file access"));
    }
}
