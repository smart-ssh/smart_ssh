# Code map

Where things live in smart_ssh. Every file and symbol named here is checked by
`npm run check-codemap` (run by `npm run lint`), so the map cannot silently go
stale.

**Notation.** A backticked token containing a slash is a repo path and must exist.
Backticked identifiers (`name`, `Type::name`, `name()`) that follow a path in
the same table row or list item are symbols of that path; the file (for a
directory: any Rust/TS file below it) must contain a definition
(`fn|struct|enum|trait|type|const|static|mod|macro_rules!` in Rust,
`function|const|let|class|interface|type|enum` in TS/TSX). Paths and symbols in
fenced code blocks are not checked. When you rename or move something named
here, update this file in the same change.

## 1. Layers

| Crate | Responsibility | Most important items |
|---|---|---|
| `crates/core/` | Pure domain logic, no Tauri and no UI framework; all external boundaries are traits | `crates/core/src/ssh/transport.rs` — `SshTransport`, `SftpSession`, `InteractiveShell`; `crates/core/src/ai/provider.rs` — `AiProvider`; `crates/core/src/profiles/store.rs` — `ProfileStore`; `crates/core/src/profiles/credentials.rs` — `CredentialStore`; `crates/core/src/profiles/types.rs` — `Server`, `AiAction`; `crates/core/src/entitlements.rs` — `Feature` |
| `crates/core/src/filter/` | Policy engine (security-critical) | `crates/core/src/filter/engine.rs` — `FilterEngine`, `PolicySource`; `crates/core/src/filter/parser.rs` — `split_top_level_segments`; `crates/core/src/filter/types.rs` — `Rule`, `EvalContext` |
| `crates/core/src/risk/` | Rule-based risk classification (security-critical) | `crates/core/src/risk/classifier.rs` — `RuleBasedRiskClassifier`, `CommandCheckFinding`, `secret_path_read_reason` |
| `crates/core/src/ai/` | AI event types, output redaction, fencing of untrusted content | `crates/core/src/ai/types.rs` — `AiEvent`, `SessionContext`; `crates/core/src/ai/redactor.rs` — `OutputRedactor`, `DefaultOutputRedactor`; `crates/core/src/ai/fencing.rs` — `fence_untrusted`, `UntrustedKind`; `crates/core/src/ai/second_opinion.rs` |
| `crates/ai-providers/` | Concrete AI provider implementations | `crates/ai-providers/src/anthropic.rs` — `AnthropicProvider`; `crates/ai-providers/src/openai_compatible.rs` — `OpenAiCompatibleProvider`; `crates/ai-providers/src/openai_responses.rs` — `OpenAiResponsesProvider`; `crates/ai-providers/src/retry.rs` (429 retry); `crates/ai-providers/src/rate_limit_budget.rs` |
| `crates/ssh-transport/` | Concrete transports (russh and the local pseudo-server) | `crates/ssh-transport/src/transport.rs` — `RusshTransport`; `crates/ssh-transport/src/local.rs` — `LocalTransport`; `crates/ssh-transport/src/sftp.rs`; `crates/ssh-transport/src/host_key.rs` |
| `crates/shell-syntax/` | Shell tokenizer, parser and syntax tree with byte spans; no workspace dependency (security-critical) | `crates/shell-syntax/src/lib.rs` — module layout; `crates/shell-syntax/src/span.rs` — `Span`; `crates/shell-syntax/src/lexer.rs` — the tokenizer (`Lexer`, `Mode`), `crates/shell-syntax/src/parser.rs` — `parse`, `ParseOptions`, `crates/shell-syntax/src/ast.rs` — the syntax tree (`Program`, `Command`), `crates/shell-syntax/src/token.rs` — tokens and word parts |
| `crates/persistence-sqlite/` | SQLite profile and policy stores, migrations, encryption | `crates/persistence-sqlite/src/store.rs`; `crates/persistence-sqlite/src/policy_store.rs`; `crates/persistence-sqlite/src/extension_db.rs` — `ExtensionDb`; `crates/persistence-sqlite/src/extension_store.rs` — `ExtensionStore`; `crates/persistence-sqlite/src/encryption.rs` |
| `crates/credentials-keyring/` | OS keychain credential store | `crates/credentials-keyring/src/lib.rs` — `KeyringCredentialStore` |
| `crates/app-logic/` | Tauri-free application logic: chat-turn orchestration, confirmation, server/group management, DTOs | `crates/app-logic/src/state.rs` — `AppState`; `crates/app-logic/src/session/mod.rs` — `Session`, `ChatTurnState`; `crates/core/src/ipc_error.rs` — `CommandError`; `crates/app-logic/src/confirmation.rs` — `ConfirmationRegistry`; `crates/app-logic/src/servers.rs` — `create_server` |
| `crates/app-shell/` | Tauri layer: commands, events, wiring | `crates/app-shell/src/lib.rs` — `run`; `crates/app-shell/src/wiring.rs` — `Wiring`; `crates/app-shell/src/commands/` — all `#[tauri::command]`s |
| `crates/mcp-server/` | MCP server that exposes sessions to external clients | `crates/mcp-server/src/tool_server.rs` — `SmartSshMcpServer`, `ProposeCommandArgs`; `crates/mcp-server/src/auth.rs` — `require_bearer_token`, `SharedToken` |
| `crates/speech/` | Speech-to-text | `crates/speech/src/lib.rs` — `ModelManager`; `crates/speech/src/transcribe.rs` — `strip_non_speech`, and the ONNX Runtime helpers both engines share (`new_environment`, `load_session`); `crates/speech/src/parakeet.rs` — `ParakeetTranscriber`; `crates/speech/src/whisper.rs` — `WhisperTranscriber` (ONNX Runtime; mel front end in `crates/speech/src/whisper/mel.rs`) |
| `crates/tls-config/` | Shared TLS configuration | `crates/tls-config/src/lib.rs` |
| `crates/tauri-plugin-android-host/` | Android library module (session service, microphone permission, pending-request notifications) for apps embedding app-shell | `crates/tauri-plugin-android-host/src/lib.rs`, `crates/tauri-plugin-android-host/android/` |
| `crates/real-app-tests/` | Starts the real app in CI | `crates/real-app-tests/tests/` |
| `apps/smart-ssh-community/` | Thin binary, `app_shell::run(Wiring::community())` | `apps/smart-ssh-community/src/lib.rs`; `apps/smart-ssh-community/tauri.conf.json` |

## 2. From chat message to command on the server

1. Frontend: `apps/smart-ssh-community/frontend/src/api/api.ts` — `sendChatMessage` (called from `apps/smart-ssh-community/frontend/src/components/ChatPanel.tsx` — `ChatPanel`).
2. Tauri command: `crates/app-shell/src/commands/chat.rs` — `send_chat_message`, `send_chat_message_impl`.
3. Chat turn: `crates/app-logic/src/orchestration/chat_turn.rs` — `run_chat_turn`, `run_one_round`; the AI answer arrives as AiEvent values (`crates/core/src/ai/types.rs` — `AiEvent`).
4. Action proposed: `crates/app-logic/src/orchestration/action_exec/propose.rs` — `handle_action_proposed`; `crates/app-logic/src/orchestration/action_exec/risk.rs` — `evaluate_action`.
5. Filter engine: `crates/core/src/filter/engine.rs` — `FilterEngine::evaluate` (a rule-based deny ends the path).
6. Risk classifier: `crates/core/src/risk/classifier.rs` — `RuleBasedRiskClassifier`; the AI second opinion (escalation only) is `crates/app-logic/src/second_opinion.rs` — `fetch_second_opinion_with_usage`.
7. Confirmation: `crates/app-logic/src/orchestration/action_exec/decision.rs` — `handle_user_decision`, waiting on `crates/app-logic/src/confirmation.rs` — `ConfirmationRegistry`; the user answer enters through `crates/app-shell/src/commands/chat.rs`.
8. Execution: `crates/app-logic/src/orchestration/action_exec/execute.rs` — `execute_action`, `run_suggested_command`, which call `crates/core/src/ssh/transport.rs` — `SshTransport`; the output is redacted (`crates/core/src/ai/redactor.rs` — `OutputRedactor`) before it is stored or sent to the AI.
9. Transport: `crates/ssh-transport/src/transport.rs` — `RusshTransport` (or `crates/ssh-transport/src/local.rs` — `LocalTransport`).

External MCP clients enter at step 4 through `crates/app-logic/src/orchestration/action_exec/propose.rs` — `handle_mcp_action_proposed`.

## 3. Frontend map

Root: `apps/smart-ssh-community/frontend/src/`.

| Area | Main modules |
|---|---|
| Bridge to the backend | `apps/smart-ssh-community/frontend/src/api/api.ts` (one `invoke` wrapper per command), `apps/smart-ssh-community/frontend/src/api/events.ts` — `onConnectionStatusChanged`, `apps/smart-ssh-community/frontend/src/api/types.ts` (DTO types), `apps/smart-ssh-community/frontend/src/api/errorCodes.ts` |
| App shell and navigation | `apps/smart-ssh-community/frontend/src/App.tsx`, `apps/smart-ssh-community/frontend/src/components/AppHeader.tsx`, `apps/smart-ssh-community/frontend/src/components/Sidebar.tsx`, `apps/smart-ssh-community/frontend/src/lib/navEntries.ts` |
| Startup | `apps/smart-ssh-community/frontend/src/components/StartupGate.tsx`, `apps/smart-ssh-community/frontend/src/components/FirstRunNoticeScreen.tsx` |
| Sessions and tabs | `apps/smart-ssh-community/frontend/src/hooks/useSessionTabs.ts`, `apps/smart-ssh-community/frontend/src/components/SessionView.tsx`, `apps/smart-ssh-community/frontend/src/components/SessionTabBar.tsx`, `apps/smart-ssh-community/frontend/src/components/TerminalView.tsx` |
| Chat | `apps/smart-ssh-community/frontend/src/components/ChatPanel.tsx` — `ChatPanel`; `apps/smart-ssh-community/frontend/src/components/chat/ChatItemView.tsx` — `ChatItemView`; `apps/smart-ssh-community/frontend/src/components/QuestionCard.tsx`; `apps/smart-ssh-community/frontend/src/components/LiveCommandOutput.tsx` |
| Files | `apps/smart-ssh-community/frontend/src/components/FileBrowserPanel.tsx` — `FileBrowserPanel`; `apps/smart-ssh-community/frontend/src/hooks/useLocalEditSession.ts`; `apps/smart-ssh-community/frontend/src/lib/remotePath.ts` |
| Notes | `apps/smart-ssh-community/frontend/src/components/NotesPanel.tsx`, `apps/smart-ssh-community/frontend/src/components/NoteDiffPreview.tsx`, `apps/smart-ssh-community/frontend/src/hooks/useLargeNote.ts` |
| Server and group management | `apps/smart-ssh-community/frontend/src/components/ManagementView.tsx`, `apps/smart-ssh-community/frontend/src/components/ServerForm.tsx` — `ServerForm`; `apps/smart-ssh-community/frontend/src/components/GroupForm.tsx`; `apps/smart-ssh-community/frontend/src/components/ServerList.tsx`; `apps/smart-ssh-community/frontend/src/lib/groupTree.ts` |
| Filter rules | `apps/smart-ssh-community/frontend/src/components/FilterRulesView.tsx` |
| Settings | `apps/smart-ssh-community/frontend/src/components/SettingsScreen.tsx`, `apps/smart-ssh-community/frontend/src/components/AiProviderSettings.tsx`, `apps/smart-ssh-community/frontend/src/components/McpServerSettings.tsx`, `apps/smart-ssh-community/frontend/src/components/BackupSettings.tsx` |
| Messages and dialogs | `apps/smart-ssh-community/frontend/src/buses/toastBus.ts`, `apps/smart-ssh-community/frontend/src/api/confirmDialog.ts` — `confirmAction`; `crates/app-shell/src/native_dialog.rs` — every native message dialog of the running app; `apps/smart-ssh-community/frontend/src/components/HostKeyDialog.tsx`, `apps/smart-ssh-community/frontend/src/components/ModalBackdrop.tsx`, `apps/smart-ssh-community/frontend/src/hooks/useDialogFocusTrap.ts` |
| Voice input | `apps/smart-ssh-community/frontend/src/hooks/useVoiceInput.ts`, `apps/smart-ssh-community/frontend/src/api/voiceApi.ts` |
| i18n and theme | `apps/smart-ssh-community/frontend/src/i18n.ts`, `apps/smart-ssh-community/frontend/src/locales/`, `apps/smart-ssh-community/frontend/src/theme/dark.css` |
| Extensions | `apps/smart-ssh-community/frontend/src/extensions/registry.ts`, `apps/smart-ssh-community/frontend/src/extensions/registerBuiltinExtensions.ts`, `apps/smart-ssh-community/frontend/src/extensions/entitlements.ts` |
| Browser tests | `apps/smart-ssh-community/frontend/e2e/harness/` (fake backend), `apps/smart-ssh-community/frontend/e2e/support/`, `apps/smart-ssh-community/frontend/e2e/tests/` |

## 4. Extension points

- `crates/app-shell/src/wiring.rs` — `Wiring`, `Wiring::community`: an edition assembles its stores, providers and extra commands here.
- `crates/app-shell/src/extension_plugins.rs` — `UnlockedPluginFactory`, `into_name`: factories pushed into the after-unlock plugin list of the wiring; exported from the crate root.
- `crates/app-shell/src/background_tasks.rs` — `app_scope`: exported from the crate root; extensions spawn supervised tasks on it (task types are in the extension API of app-logic).
- `crates/app-logic/src/ai_provider_kind.rs` — `AiProviderKind`, `AiProviderKindRegistry`: AI provider kinds from the embedding app ; `crates/app-logic/src/ai_provider_management.rs` — validation of extension configs on create/update.
- `apps/smart-ssh-community/frontend/src/extensions/registry.ts` — `registerSettingsSection`, `registerDocumentAction`, `registerFirstRunNoticeExtension`, `registerAiProviderKind` (a kind's role notice is shown below the risk-classifier provider select): frontend contributions.
- `crates/persistence-sqlite/src/extension_db.rs` — `ExtensionDb`, `ExtensionMigration`, `validate_prefix`: namespaced tables with their own migrations.
- `crates/persistence-sqlite/src/extension_store.rs` — `ExtensionStore`, `NamespacedStore`: namespaced key-value store.
- `crates/app-logic/src/redact_for_server.rs` — `redact_for_server`: redaction of a text with a server's current redactor; extensions reach it through the facade module of this crate. The core keeps no activity record (issue #1506).
- `crates/app-logic/src/activity.rs` — `ActivityObserver`, `ActivityEvent`, `ActivityHub`: hook that delivers redacted session events to registered observers through a bounded queue; registered through the observer list in the shell wiring, emitted from `crates/app-logic/src/session/activity_events.rs`.
- `crates/core/src/entitlements.rs` — `Feature`, `EntitlementProvider`: which features an edition unlocks.
- `crates/ai-providers/src/common/prompt_format.rs` — `history_entry_text`, `role_label`: how a history entry and its role are rendered for a model, with remote command output fenced; exported from the crate root so a provider in another crate renders history exactly like the built-in ones.

## 5. Where do I find …

| What | Where |
|---|---|
| Requests that wait for the user (notification, attention; Spec 0119) | `crates/app-logic/src/pending_request_notifier.rs` — `PendingRequestNotifier`, `PendingRequestGuard`, `begin_request` (reported at every call site; `crates/app-logic/src/session/pending_requests.rs` for the session-side bookkeeping); desktop side `crates/app-shell/src/pending_request_notifications.rs` — `PendingRequestNotifications`, `crates/app-shell/src/pending_request_notifications/desktop.rs` with the native backends `crates/app-shell/src/pending_request_notifications/linux.rs`, `crates/app-shell/src/pending_request_notifications/windows.rs`, `crates/app-shell/src/pending_request_notifications/handles.rs` and `crates/app-shell/src/pending_request_notifications/toast_tag.rs`, Android side `crates/app-shell/src/pending_request_notifications/android.rs` and its Kotlin side in `crates/tauri-plugin-android-host/android/`; settings UI `apps/smart-ssh-community/frontend/src/components/PendingRequestSettings.tsx` |
| Event names (backend → frontend) | `crates/app-logic/src/event_names.rs` (Rust) and `apps/smart-ssh-community/frontend/src/api/eventNames.ts`; consistency check: `scripts/check-event-names.mjs` |
| Error codes (Rust → frontend `KNOWN_ERROR_CODES`) | `crates/core/src/ipc_error.rs` (`CommandError::with_code`; the `ErrorCode` types with their `CODES` lists live next to their domain code, e.g. `crates/app-logic/src/error.rs`) and `apps/smart-ssh-community/frontend/src/api/errorCodes.ts`; consistency check: `scripts/check-error-codes.mjs` |
| Tauri command registration | `crates/app-shell/src/lib.rs` — `run` (the generate_handler list); consistency check: `scripts/check-tauri-commands.mjs` |
| Tauri commands, one file per topic | `crates/app-shell/src/commands/` — e.g. `crates/app-shell/src/commands/chat.rs`, `crates/app-shell/src/commands/servers.rs`, `crates/app-shell/src/commands/rules.rs` |
| Database migrations | `crates/persistence-sqlite/migrations/` (`NNNN_name.sql`, consecutive); applied in `crates/persistence-sqlite/src/store.rs` |
| Locale files | `apps/smart-ssh-community/frontend/src/locales/` (one folder per language); parity test `apps/smart-ssh-community/frontend/src/locales/localeKeyParity.test.ts` |
| Backend → frontend events | `crates/app-logic/src/events.rs` — `emit_data_changed`, `emit_connection_status_changed`; listeners in `apps/smart-ssh-community/frontend/src/api/events.ts` |
| Session capabilities (shell / exec / SFTP) and the connect-time probes | `crates/app-logic/src/session/capabilities.rs` — `SessionCapabilities`; `crates/app-logic/src/capability_probes.rs` — probes; `crates/app-logic/src/sftp_open.rs` — `open_sftp` |
| Session assembly after connect (probes, sudo password, redactor, history) | `crates/app-logic/src/connect/session_builder.rs` — `build_session`; Tauri-bound inputs resolved in `crates/app-shell/src/commands/connect/mod.rs` — `connect_session_with_progress` |
| Host key decision during connect | `crates/app-logic/src/connect/host_key_flow.rs` — `resolve_pending_host_key`; Tauri side `crates/app-shell/src/commands/connect/transport.rs` — `establish_transport` |
| DTOs sent to the frontend | `crates/app-logic/src/dto/` (`ServerDto` in `crates/app-logic/src/dto/server.rs`); TS side `apps/smart-ssh-community/frontend/src/api/types.ts` |
| Error type shown to the user | `crates/core/src/ipc_error.rs` — `CommandError`; `apps/smart-ssh-community/frontend/src/api/errorCodes.ts` |
| Application state and sessions | `crates/app-logic/src/state.rs` — `AppState`; `crates/app-logic/src/session/mod.rs` — `Session` |
| In-memory stores and `ServerBuilder` for tests | `crates/core/src/testing.rs` (feature `test-support`) — `InMemoryProfileStore`, `InMemoryCredentialStore`, `ServerBuilder`; `crates/persistence-sqlite/src/test_support.rs` — `migrate_up_to` |
| Mock SSH transport and SFTP | `crates/core/src/ssh/mock.rs` (feature `test-support`) |
| Real SSH tests | `crates/ssh-transport/tests/integration.rs`, `crates/ssh-transport/tests/sshd/` (Docker, real sshd) |
| Elevated SFTP channel | `crates/app-shell/src/elevated_sftp.rs` — `ElevatedSftp`, `ElevatedSftpSlot`; sudo/sftp-server logic `crates/core/src/ssh/elevated.rs` — `is_safe_absolute_path`; commands `crates/app-shell/src/commands/elevation.rs` |
| SFTP commands | `crates/app-shell/src/commands/sftp/mod.rs` (shared imports, re-exports) with one file per group: `sftp/{list,download,upload_clipboard,delete,permissions,rename_mkdir,copy_content,edit_session}.rs`; transfers `crates/app-shell/src/commands/sftp/transfer.rs`; Tauri-free recursion/chmod/chown/rename logic `crates/app-logic/src/sftp_ops.rs`; link resolution of listings in `crates/app-logic/src/file_browser.rs` (`resolve_symlinks`, `LinkKind`) |
| Backups a chat remembers (record, prompt section, list, remove) | `crates/app-logic/src/chat_file_backups.rs` — `record_file_backup`; store `crates/persistence-sqlite/src/chat_session_store/file_backups.rs`; prompt section `crates/app-logic/src/system_prompt/file_backups.rs`; extension list `crates/app-logic/src/ext.rs` — `list_chat_file_backups`; extension remove `crates/app-shell/src/chat_backups.rs` — `remove_file_backup`, flow `crates/app-shell/src/commands/sftp/backup_remove.rs` |
| Browser access gate for file browsing | `crates/app-shell/src/commands/elevation.rs` — `BrowserAccess`, `BrowserChannel` |
| MCP server | `crates/mcp-server/src/tool_server.rs` — `SmartSshMcpServer`; extension point `crates/mcp-server/src/extension.rs` — `McpExtension`, `ApprovedCommand`; backend glue `crates/app-shell/src/mcp_backend.rs`; settings `crates/app-shell/src/mcp_settings.rs` |
| Activity center (long-running work with progress and cancel; Spec 0116) | `crates/app-logic/src/activities.rs` — `ActivityRegistry`, `ActivityHandle`; Tauri side `crates/app-shell/src/activities.rs` — `activities`, `activity_start`; frontend `apps/smart-ssh-community/frontend/src/hooks/useActivities.ts`, `apps/smart-ssh-community/frontend/src/components/activities/ActivityCenter.tsx`, `apps/smart-ssh-community/frontend/src/lib/startActivity.ts` — `startActivity` |
| Speech input | `crates/speech/src/lib.rs` — `ModelManager`; Tauri side `crates/app-shell/src/voice_input.rs` — `get_speech_language`; models `crates/app-shell/src/speech_models.rs` (start-up removal of old whisper.cpp files: `remove_legacy_files_at_start`) |
| Android background service | `crates/app-shell/src/android_service.rs` (Rust), `crates/tauri-plugin-android-host/android/` (Kotlin); build guide `docs/android-build.md` |
| Local pseudo-server | `crates/app-shell/src/local_server.rs` — `synthetic_server`; `crates/ssh-transport/src/local.rs` — `LocalTransport` |
| Filter rules storage and defaults | `crates/persistence-sqlite/src/policy_store.rs`; `crates/app-logic/src/policy.rs`; hard blacklist `crates/core/src/filter/blacklist.rs` |
| Output redaction | `crates/core/src/ai/redactor.rs` — `DefaultOutputRedactor`; `crates/core/src/ai/live_redaction.rs` |
| System prompt for the AI | `crates/app-logic/src/system_prompt.rs`; session context `crates/app-logic/src/connect/session_builder.rs` — `build_session_system_context` |
| Context compaction | `crates/app-logic/src/compaction.rs` |
| Server notes | `crates/app-logic/src/orchestration/notes.rs`; `crates/core/src/profiles/notes.rs` |
| Backup and restore | `crates/core/src/backup/format.rs`; `crates/persistence-sqlite/src/backup_store.rs`; `crates/app-shell/src/commands/backup.rs` |
| Master password and field encryption | `crates/app-logic/src/master_password.rs`; `crates/persistence-sqlite/src/encryption.rs`; `crates/core/src/crypto/key.rs` |
| Data paths on disk | `crates/app-logic/src/data_paths.rs`; `docs/datenpfade.md` |
| Data directory override (flag, env, pointer file) | `crates/persistence-sqlite/src/paths.rs`; `crates/app-shell/src/settings_store.rs`; Spec 0115 |
| Outgoing network connections | `crates/core/src/outgoing.rs`; `docs/netzwerkverbindungen.md` |
| Build hash and build type | `crates/app-logic/src/version.rs`; `crates/app-shell/src/commands/app_meta.rs` — `get_app_info` |
| Architecture decisions | `docs/adr/`; specs `docs/specs/` |
| Changelog fragments | `changelog.d/README.md` |
| CI workflow | `.github/workflows/community.yml` |

## 6. Large files (more than 2,000 lines)

Production code:

- `apps/smart-ssh-community/frontend/src/components/FileBrowserPanel.tsx` — `FileBrowserPanel` is one component: listing and navigation, selection, context menu, upload/download/transfers, rename/delete/create, preview and edit, elevated mode; its sub-components (menus, properties/chmod/chown dialogs, rename prompt, resize handle, elevation failure dialog) live in `apps/smart-ssh-community/frontend/src/components/fileBrowser/`.
- `apps/smart-ssh-community/frontend/src/components/fileBrowser/shared.ts` — small helpers `formatMb`, `findMenuTrigger` shared by them.
- `apps/smart-ssh-community/frontend/src/components/ChatPanel.tsx` — `ChatPanel` (message list, input, queue, stop); the item views live in `apps/smart-ssh-community/frontend/src/components/chat/`: `apps/smart-ssh-community/frontend/src/components/chat/ChatItemView.tsx` (`ChatItemView`, one chat item), `apps/smart-ssh-community/frontend/src/components/chat/ActionCard.tsx` (`ConfirmActionForm` (confirmation card), `ActionResultView`, `TakeIntoNoteButton`), `apps/smart-ssh-community/frontend/src/components/chat/RiskBadges.tsx` (`RiskBadges`).
- `apps/smart-ssh-community/frontend/src/components/ServerForm.tsx` — `ServerForm` with tabs general, connection, security, notes.
- `apps/smart-ssh-community/frontend/src/components/serverForm/serverFormModel.ts` — `serverFormReducer` (all field values, loaded snapshot, dirty flag), `authStateFromKind` and `toAuthMethodInput` map the auth form.
- `apps/smart-ssh-community/frontend/src/components/serverForm/useServerFormModel.ts` — `useServerFormModel`: loads the server, exposes the fields, setters and `buildInput`.
- `apps/smart-ssh-community/frontend/src/components/serverForm/useConnectionTest.ts` — `useConnectionTest`: connection test with host-key prompt.
- `apps/smart-ssh-community/frontend/src/components/serverForm/useServerDelete.ts` — `useServerDelete`: two-step delete.
- `apps/smart-ssh-community/frontend/src/components/serverForm/useIdentityFile.ts` — `useIdentityFile`: key-file facts, keychain conversion, key-import prompt.
- `apps/smart-ssh-community/frontend/src/components/serverForm/TestResultBadge.tsx` — `TestResultBadge`.
- `crates/ai-providers/src/anthropic.rs` — `AnthropicProvider`: request building (`anthropic_tool_definition`), stream parsing (`parse_sse_response`), web research citations.
- `crates/ai-providers/src/openai_compatible.rs` — `OpenAiCompatibleProvider`: Chat Completions request building.
- `crates/ai-providers/src/openai_common.rs` — shared by both OpenAI providers: `connect_and_stream`, tool-call buffering (`OpenAiStreamState`), max-token tables, `StreamOptionsRejections`.
- `crates/ai-providers/src/common/max_tokens_retry.rs` — `retry_stream_with_overload`: the one max-tokens / context-limit retry stream of all providers.
- `crates/ai-providers/src/common/frame_loop.rs` — the shared SSE frame loop (`process_frame_stream`, `FrameHandler`): content deadline, transport errors, abrupt end; providers implement `FrameHandler` on their stream state.
- `crates/app-shell/src/commands/sftp/` — SFTP commands (one file per group): listing (`sftp_list`), `sftp_download`, `sftp_upload`, mutations, edit sessions.
- `crates/app-logic/src/orchestration/action_exec.rs` (module root) with `crates/app-logic/src/orchestration/action_exec/propose.rs` — `handle_action_proposed` (entry); `crates/app-logic/src/orchestration/action_exec/risk.rs` — `evaluate_action` (filter plus risk) and escalation helpers; `crates/app-logic/src/orchestration/action_exec/outgoing_preview.rs` (filter preview of an outgoing transform, Spec 0002 §7); `crates/app-logic/src/orchestration/outgoing.rs` (`prepare_for_send`, `marks_text_or_preview`); `crates/app-logic/src/orchestration/action_exec/decision.rs` — `handle_user_decision` (confirmation); `crates/app-logic/src/orchestration/action_exec/execute.rs` — `execute_action`, `run_suggested_command` (run and redact); `crates/app-logic/src/orchestration/action_exec/injection.rs` — `check_for_injected_instructions`; `crates/app-logic/src/orchestration/action_exec/logging.rs` (command log lines).
- `crates/core/src/filter/parser.rs` — shell-command parsing for the filter: `split_top_level_segments`, here-string and shell-wrapper analysis; `crates/core/src/filter/parser/program_options.rs` — where a shell, interpreter or source call takes its program from: `program_source`, `analyse_options`; `crates/core/src/filter/parser/builtin_code.rs` — the code eval, trap and alias run: `eval_codes`, `deferred_code`.
- `crates/core/src/filter/naive_split.rs` — pieces of text the parser does not split or read, for Deny rules and the hard blacklist: `naive_text_fragments`, `quoted_split_segments`, `with_inner_pieces`, `overlong_parts`.
- `crates/core/src/filter/engine/fragments.rs` — ambiguous and over-long commands: `evaluate_ambiguous_explained`, `evaluate_overlong_explained` (Deny rules and hard blacklist on their pieces).
- `crates/core/src/filter/command_runners.rs` — the command lines programs such as watch, su -c, find -exec, ssh, tmux, screen, parallel, cmd and PowerShell run, evaluated like a command of their own: `runner_commands`, `COMMAND_RUNNERS`.
- `crates/core/src/filter/prefix_strip.rs` — strips sudo, wrapper and assignment prefixes off a command, in every reading of an option word with an expansion, also with the substitutions of a raw segment kept: `strip_prefixes`, `strip_prefix_readings`, `resolve_segment_command`.
- `crates/core/src/filter/prefix_words.rs` — the words of a sudo, wrapper or assignment prefix as the shell reads them: `prefix_words`.
- `crates/core/src/filter/rule_matcher.rs` — the compiled glob matcher of a user rule, byte-wise and, for Deny and Confirm, character-wise: `RuleMatcher`.
- `crates/core/src/filter/shell_lexer.rs` — shell lexing in front of the segment scanner (backslash escapes, comments, line continuations, nesting of quotes and substitutions with their bounds): `lex`, `lexed_segments`, `scan_top_level_segments`.
- `crates/app-logic/src/servers.rs` — server CRUD: `create_server`, `update_server`, `delete_server`, `move_server_to_group`.

Test files (the same areas): `crates/core/src/ai/tests.rs`, `crates/core/src/filter/tests.rs`, `crates/ssh-transport/tests/integration.rs`, `crates/app-logic/src/database_startup/tests.rs`, `crates/app-logic/src/orchestration/notes/tests.rs`, `crates/app-logic/src/orchestration/chat_turn/tests_continuation.rs`, `crates/app-logic/src/orchestration/chat_turn/tests_compaction.rs`, `crates/app-logic/src/orchestration/action_exec/tests_files_and_ledger.rs`, `crates/app-logic/src/orchestration/action_exec/tests_core.rs`, `crates/app-shell/src/commands/sftp/revocation_tests.rs`, `apps/smart-ssh-community/frontend/src/components/FileBrowserPanel.test.tsx`.

## 7. Pitfalls when extending

Recipes are grep commands in fenced blocks, so the checker leaves them alone.

- **New `Session` or `Server` profile field.** Many struct literals across several crates, plus store, backup, DTO and frontend sites. The full checklist with the grep commands is in [`docs/recipes/new-session-or-server-field.md`](recipes/new-session-or-server-field.md).
- **New AI provider type.** See [`docs/recipes/new-ai-provider.md`](recipes/new-ai-provider.md).
- **New parameter on a Tauri command.** If the `invoke` lacks it, every call fails: update the wrapper in `apps/smart-ssh-community/frontend/src/api/api.ts` at once (with a default) and adjust `toHaveBeenCalledWith(...)` expectations in tests.
- **New API or event function in the frontend.** Add it to every test that replaces the api or events module with `vi.mock`, otherwise you get `undefined is not a function`; mocks followed by `.catch` must return a promise.
- **New `AiEvent` variant.** Every `match event` gets an arm: the main round and the side calls in orchestration, compaction and the risk second opinion:

  ```bash
  grep -rn 'AiEvent::' --include='*.rs' crates | grep -v tests
  ```
- **Side calls to the AI** (title, note, summary, second opinion, injection check) set `max_tokens_hint = Some(SIDE_CALL_MAX_TOKENS)` — never inherit the large main-chat default.
- **New user-visible text.** Add the key to **every** locale folder in `apps/smart-ssh-community/frontend/src/locales/`; `apps/smart-ssh-community/frontend/src/locales/localeKeyParity.test.ts` fails when a locale lacks a key. See `docs/i18n-glossary.md`.
- **New Tauri command.** Register it in the generate_handler list in `crates/app-shell/src/lib.rs` and add a handler to `apps/smart-ssh-community/frontend/e2e/harness/fakeBackend.ts`; `npm run lint` checks the registration.
- **`cargo fmt` rewraps code.** Scripted text replacements on freshly formatted code may no longer match; read the current state first.
- **clippy `needless_borrow`** appears when a helper already has `&Session` and you pass `&session` again.
