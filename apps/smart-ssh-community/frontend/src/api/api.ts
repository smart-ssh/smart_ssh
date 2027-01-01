import type { ChatResyncDto } from "../lib/chatResync";
import { Channel, invoke as tauriInvoke } from "@tauri-apps/api/core";
import type { FeatureLockedPayload } from "../extensions/entitlements";
import { publishFeatureLocked } from "../extensions/featureLockedBus";
import type {
  ActionUserDecision,
  KeepGroupResult,
  AiProviderConfigDto,
  AiProviderConfigInput,
  AppInfoDto,
  ChatHistoryEntryDto,
  ChatSessionSummaryDto,
  DeleteGroupResult,
  DataPathEntryDto,
  DeletePreviewDto,
  DownloadResultDto,
  ElevationDisableDto,
  ElevationResultDto,
  UnsafeSftpServerConsentDto,
  DeleteServerResult,
  DeleteUnusableServerResult,
  DocumentFormat,
  EditSessionDto,
  EvalContextInput,
  EvaluationTraceDto,
  GroupDto,
  HostKeyUserDecision,
  KeychainStatusDto,
  KeyFileFactsDto,
  LocalFilePreviewDto,
  ConfirmedOverwriteDto,
  FolderUploadPreviewDto,
  OverwriteTargetDto,
  FolderUploadSummaryDto,
  McpServerSettingsDto,
  NoteRevisionDto,
  NoteTarget,
  PatternDto,
  ConfirmationExplanationDto,
  DisplayLineDto,
  SegmentRuleSuggestionsDto,
  StagedRuleDto,
  RemoteEntryDto,
  RuleDto,
  RuleInput,
  Scope,
  ServerDto,
  ServerInput,
  SessionCapabilitiesDto,
  SessionSummaryDto,
  SshConfigApplyOutcomeDto,
  SshConfigEntryChoice,
  SshConfigExportResultDto,
  SshConfigImportPreviewDto,
  StartupPromptAnswer,
  StartupStateDto,
  TestAiProviderCredentialsResult,
  TestConnectionReport,
  ConnectStepRecord,
  StartDirectoryDto,
  TerminalStartDto,
  UnusableServerDto,
  StoredHostKeyDto,
} from "./types";

/** From `ssh_manager_core::ipc_error::CommandError`. */
export interface CommandErrorPayload {
  message: string;
  /** Spec 0024, Abschnitt 5: stabiler Code fürs Frontend-Mapping (s.
   * `errorCodes.ts`) — `null`/fehlend bei den meisten Fehlern, gesetzt nur
   * für die Validierungsfehler aus den Server-/Gruppen-Formularen. */
  code?: string | null;
  /** Spec 0037/0038: gesetzt, wenn der Fehler aus `Entitlements::require`
   * stammt (kein `camelCase`-Rename auf `CommandError`, anders als bei den
   * meisten anderen DTOs — s. `extensions/entitlements.ts`-Kommentar). */
  feature_locked?: FeatureLockedPayload | null;
  /** Issue #51: Schritt-Protokoll eines gescheiterten `connect`. */
  connect_log?: ConnectStepRecord[] | null;
  /** Issue #2275: a file the failed operation may have left on the server. */
  leftover_path?: string | null;
}

/** Issue #51: das Schritt-Protokoll aus einem abgelehnten `connect()`,
 * falls vorhanden. */
export function commandErrorConnectLog(err: unknown): ConnectStepRecord[] | null {
  if (typeof err === "object" && err !== null && "connect_log" in err) {
    const log = (err as CommandErrorPayload).connect_log;
    if (Array.isArray(log) && log.length > 0) return log;
  }
  return null;
}

/** Extrahiert `feature_locked` aus einem abgelehnten `invoke()`, falls
 * vorhanden (s. `commandErrorMessage`/`commandErrorCode`-Pendants). */
export function commandErrorFeatureLocked(err: unknown): FeatureLockedPayload | null {
  if (typeof err === "object" && err !== null && "feature_locked" in err) {
    const featureLocked = (err as CommandErrorPayload).feature_locked;
    if (featureLocked) return featureLocked;
  }
  return null;
}

/** Spec 0038, Abschnitt 4: zentraler `invoke()`-Wrapper, den jede Funktion
 * unten statt des rohen `invoke` aus `@tauri-apps/api/core` nutzt — meldet
 * einen `feature_locked`-Fehler an `featureLockedBus`, bevor er (unverändert)
 * weitergereicht wird, damit einzelne Aufrufstellen `FeatureLocked` nicht
 * selbst behandeln müssen (s. `extensions/FeatureLockedDialog.tsx`). */
export function invokeCommand<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return tauriInvoke<T>(cmd, args).catch((err: unknown) => {
    const featureLocked = commandErrorFeatureLocked(err);
    if (featureLocked) publishFeatureLocked(featureLocked);
    throw err;
  });
}

/** Internal short name; the exported `invokeCommand` is the public one. */
const invoke = invokeCommand;

/** Extrahiert eine anzeigbare Meldung aus einem abgelehnten `invoke()`. */
export function commandErrorMessage(err: unknown): string {
  if (typeof err === "object" && err !== null && "message" in err) {
    const message = (err as CommandErrorPayload).message;
    if (typeof message === "string") return message;
  }
  return String(err);
}

/** Extrahiert den stabilen `code` aus einem abgelehnten `invoke()`, falls
 * vorhanden (s. `commandErrorMessage`-Gegenstück). */
export function commandErrorCode(err: unknown): string | null {
  if (typeof err === "object" && err !== null && "code" in err) {
    const code = (err as CommandErrorPayload).code;
    if (typeof code === "string") return code;
  }
  return null;
}

export const listServers = (groupId?: string) =>
  invoke<ServerDto[]>("list_servers", { groupId: groupId ?? null });

export const listAiProviders = () => invoke<AiProviderConfigDto[]>("list_ai_providers");

export const addAiProvider = (config: AiProviderConfigInput) =>
  invoke<string>("add_ai_provider", { config });

export const updateAiProvider = (id: string, config: AiProviderConfigInput) =>
  invoke<void>("update_ai_provider", { id, config });

export const deleteAiProvider = (id: string) => invoke<void>("delete_ai_provider", { id });

export const setActiveAiProvider = (id: string) =>
  invoke<void>("set_active_ai_provider", { id });

/** Spec 0025, Abschnitt 2: läuft mit den aktuellen (ggf. noch nicht
 * gespeicherten) Formulardaten — `existingProviderId` liefert bei leerem
 * `apiKey`-Feld (Bearbeiten, "leer = unverändert") das bereits hinterlegte
 * Credential. Wirft bei Fehlschlag (nicht jeder Anbieter unterstützt den
 * Endpunkt zuverlässig) — Aufrufer fällt dann auf ein Freitextfeld zurück,
 * statt den Fehler als blockierenden Zustand zu behandeln. */
export const discoverModels = (config: AiProviderConfigInput, existingProviderId?: string) =>
  invoke<string[]>("discover_models", {
    config,
    existingProviderId: existingProviderId ?? null,
  });

/** Spec 0050, Teil 3: analog zu `discoverModels` oben — läuft mit den
 * aktuellen, noch nicht gespeicherten Formulardaten, `existingProviderId`
 * für denselben "leer = unverändert"-Fall. Wirft **nicht** bei einem
 * fehlgeschlagenen Test (Auth-Fehler/nicht erreichbar sind reguläre,
 * unterscheidbare `TestAiProviderCredentialsResult`-Werte, kein
 * `CommandError`) — nur ein echter Bedienfehler (z. B. fehlender API-Key)
 * wirft. */
export const testAiProviderCredentials = (
  config: AiProviderConfigInput,
  existingProviderId?: string,
) =>
  invoke<TestAiProviderCredentialsResult>("test_ai_provider_credentials", {
    config,
    existingProviderId: existingProviderId ?? null,
  });

/** Spec 0025, Abschnitt 4: liefert die rohe Antwort des konfigurierten
 * Attestierungs-Endpunkts unverändert — nur für bereits gespeicherte
 * Provider aufrufbar (`providerId`). */
export const fetchAttestationInfo = (providerId: string) =>
  invoke<string>("fetch_attestation_info", { providerId });

// --- Teil 2: Session/Terminal/Chat --------------------------------------

/** Issue #546: `attemptId` (a UUID generated by the caller) ties the
 * `connect-progress` events and `cancelConnect` to this connect. */
export const connect = (serverId: string, attemptId: string) =>
  invoke<string>("connect", { serverId, attemptId });

/** Issue #546: aborts the running connect with this attempt id; unknown or
 * finished attempts are ignored. The connect then rejects with
 * `SSH_CONNECT_CANCELLED`. */
export const cancelConnect = (attemptId: string) =>
  invoke<void>("cancel_connect", { attemptId });

// --- Spec 0034: persistente Chat-Sitzungen ------------------------------

export const listChatSessions = (serverId: string) =>
  invoke<ChatSessionSummaryDto[]>("list_chat_sessions", { serverId });

/** Issue #568: `attemptId` as for `connect` (progress events, cancel). */
export const resumeChatSession = (serverId: string, sessionId: string, attemptId: string) =>
  invoke<string>("resume_chat_session", { serverId, sessionId, attemptId });

export const renameChatSession = (sessionId: string, newTitle: string) =>
  invoke<void>("rename_chat_session", { sessionId, newTitle });

export const deleteChatSession = (sessionId: string) =>
  invoke<void>("delete_chat_session", { sessionId });

/** Issue #1193: minutes of elevated inactivity before the backend switches the
 * file browser's elevated rights off (5, 15, 30, 60; 0 = never). Written by
 * its own backend command, never through `set_ui_preference`. */
export const getElevatedIdleTimeout = () => invoke<number>("get_elevated_idle_timeout");

export const setElevatedIdleTimeout = (minutes: number) =>
  invoke<void>("set_elevated_idle_timeout", { minutes });

export const getChatSessionRetentionDays = () =>
  invoke<number | null>("get_chat_session_retention_days");

export const setChatSessionRetentionDays = (days: number | null) =>
  invoke<void>("set_chat_session_retention_days", { days });

/** Issue #856: security switches are written by the backend only; it rejects
 * an unknown provider id (`RISK_SETTINGS_PROVIDER_UNKNOWN`) and enabling
 * without a provider (`RISK_SETTINGS_PROVIDER_REQUIRED`). */
export const setRiskSecondOpinionSettings = (enabled: boolean, providerId: string | null) =>
  invoke<void>("set_risk_second_opinion_settings", { enabled, providerId });

export const setRedRiskAlwaysConfirm = (value: boolean) =>
  invoke<void>("set_red_risk_always_confirm", { value });

/** Issue #1719: the security switches live in the encrypted database, so the
 * webview reads them through the backend (which also applies the fail-safe
 * for a missing or malformed value) instead of the settings file. */
export const getRedRiskAlwaysConfirm = () => invoke<boolean>("get_red_risk_always_confirm");

export interface RiskSecondOpinionSettingsDto {
  enabled: boolean;
  providerId: string | null;
}

export const getRiskSecondOpinionSettings = () =>
  invoke<RiskSecondOpinionSettingsDto>("get_risk_second_opinion_settings");

export const getChatResync = (sessionId: string) =>
  invoke<ChatResyncDto>("get_chat_resync", { sessionId });

export const getChatHistory = (sessionId: string) =>
  invoke<ChatHistoryEntryDto[]>("get_chat_history", { sessionId });

/** Issue #2364: `promptId` is the id of the answered dialog; the backend
 * refuses (`HOST_KEY_PROMPT_SUPERSEDED`) an answer to a replaced prompt. */
export const confirmHostKey = (sessionId: string, promptId: number, decision: HostKeyUserDecision) =>
  invoke<void>("confirm_host_key", { sessionId, promptId, decision });

/** Issue #1185: the answers to a login prompt. They are secrets and go
 * only through this call; the caller keeps no copy. */
export const answerAuthPrompt = (id: string, answers: string[]) =>
  invoke<void>("answer_auth_prompt", { id, answers });

export const cancelAuthPrompt = (id: string) =>
  invoke<void>("cancel_auth_prompt", { id });

/** Spec 0102: das Ergebnis trägt ggf. den einmaligen Hinweis auf ein
 * fehlendes Startverzeichnis. */
export const openTerminal = (sessionId: string) =>
  invoke<TerminalStartDto>("open_terminal", { sessionId });

export const terminalInput = (sessionId: string, data: Uint8Array) =>
  invoke<void>("terminal_input", { sessionId, data: Array.from(data) });

export const terminalResize = (sessionId: string, cols: number, rows: number) =>
  invoke<void>("terminal_resize", { sessionId, cols, rows });

export const sendChatMessage = (sessionId: string, text: string, attachmentIds?: string[]) =>
  invoke<void>("send_chat_message", {
    sessionId,
    text,
    ...(attachmentIds && attachmentIds.length > 0 ? { attachmentIds } : {}),
  });

/** Spec 0065, Teil 2 — „Weiter"-Aktion nach einem `chat-response-truncated`-
 * Event, läuft durch exakt denselben Pfad wie `sendChatMessage`. */
export const continueTruncatedResponse = (sessionId: string) =>
  invoke<void>("continue_truncated_response", { sessionId });

/** Issue #600: "Try again" on an AI error card — resends the last user turn
 * without adding the message again. */
export const retryChatTurn = (sessionId: string) =>
  invoke<void>("retry_chat_turn", { sessionId });

/** Spec 0040, Abschnitt 6: "In Notiz übernehmen" — startet denselben
 * `ProposeNoteUpdate`-Bestätigungsablauf wie ein KI-Vorschlag (inkl.
 * `chat-action-proposed`-Event und Diff-Vorschau), nur mit `content`
 * vorbefüllt. Löst erst auf, wenn der Nutzer die Aktion über
 * `respondToAction` bestätigt/ablehnt hat. */
export const takeChatContentIntoNote = (sessionId: string, content: string) =>
  invoke<void>("take_chat_content_into_note", { sessionId, content });

export const respondToAction = (
  sessionId: string,
  actionId: string,
  decision: ActionUserDecision,
) => invoke<void>("respond_to_action", { sessionId, actionId, decision });

export const disconnect = (sessionId: string) => invoke<void>("disconnect", { sessionId });

/** Issue #355, Spec 0107: verbindet eine verlorene Sitzung im selben Tab neu
 * (gleiche Session-ID, Chat-Verlauf und KI-Kontext bleiben). */
export const reconnectSession = (sessionId: string) =>
  invoke<void>("reconnect_session", { sessionId });

/** Issue #356, Spec 0107 §8: beendet die automatischen Neuverbindungsversuche
 * ("Stopp" im Kopf des Tabs). */
export const stopAutoReconnect = (sessionId: string) =>
  invoke<void>("stop_auto_reconnect", { sessionId });

/** Spec 0021, Abschnitt 5: bricht die automatische Fortsetzungskette für die
 * aktuelle Nutzer-Nachricht sofort ab — lässt einen bereits offenen
 * Bestätigungsdialog unangetastet (s. `crate::commands::
 * stop_auto_continuation`-Doc-Kommentar). */
export const stopAutoContinuation = (sessionId: string) =>
  invoke<void>("stop_auto_continuation", { sessionId });

/** Issue #1639: the answer to a question the AI provider asked
 * (`chat-provider-confirmation`), by the key of that event. Nothing is
 * executed by it; an unknown key or option is ignored. */
export const answerProviderConfirmation = (
  sessionId: string,
  key: string,
  optionId: string,
) => invoke<void>("answer_provider_confirmation", { sessionId, key, optionId });

/** Issue #1372: the provider name and model this session was pinned to at
 * connect time (shown in the chat header); `null` for a session without AI. */
export const getSessionAiProvider = (sessionId: string) =>
  invoke<{ displayName: string; model: string } | null>("get_session_ai_provider", { sessionId });

/** Issue #271, Spec 0034 §11: beginnt in der bestehenden Verbindung einen
 * neuen Chat (SSH, Terminal und Dateibrowser bleiben). Liefert die ID der
 * neuen Chat-Sitzung, `null` für einen lokalen Tab ohne gespeicherten Chat. */
export const startNewChat = (sessionId: string) =>
  invoke<string | null>("start_new_chat", { sessionId });

/** Spec 0027, Abschnitt 3: schließt nur den Exec-Kanal dieses einen
 * Kommandos (nicht die SSH-Verbindung/Session) und liefert die bis dahin
 * gesammelte Ausgabe als reguläres `chat-action-result` zurück. Kein
 * Fehler, falls `actionId` bereits fertig ist (Race zwischen Klick und
 * Fertigstellung). */
export const cancelRunningCommand = (actionId: string) =>
  invoke<void>("cancel_running_command", { actionId });

// --- Spec 0017: Multi-Tab-Sessions --------------------------------------

/** Maßgebliche Quelle dafür, welche Sessions tatsächlich offen sind — dient
 * dem Wiederherstellen der Tab-Leiste bei einem Frontend-Neuladen (s.
 * `crate::commands::list_sessions`). */
export const listSessions = () => invoke<SessionSummaryDto[]>("list_sessions");

/** Issue #1666: what a session offers (shell, exec, SFTP) plus the profile choice "File transfer only". */
export const sessionCapabilities = (sessionId: string) =>
  invoke<SessionCapabilitiesDto>("session_capabilities", { sessionId });

// --- Spec 0008: Server-/Gruppen-Verwaltung ------------------------------

export const listGroups = () => invoke<GroupDto[]>("list_groups");

export const createGroup = (name: string, parentId: string | null) =>
  invoke<string>("create_group", { name, parentId });

export const updateGroup = (id: string, name: string, parentId: string | null) =>
  invoke<void>("update_group", { id, name, parentId });

/** Issue #48 / Spec 0103: Drag-and-drop — ändert nur die übergeordnete
 * Gruppe (`null` = Wurzelebene). Zyklen lehnt das Backend mit
 * `GROUP_SELF_PARENT`/`GROUP_CYCLE_DETECTED` ab. */
export const moveGroup = (id: string, parentId: string | null) =>
  invoke<void>("move_group", { id, parentId });

/** Spec 0103: "Keep as regular entry" for a server. */
export const keepServerAsRegularEntry = (id: string) =>
  invoke<void>("keep_server_as_regular_entry", { id });

/** Spec 0103: without `confirm` only the counts; with it clears the group
 * and everything inside. */
export const keepGroupAsRegularEntry = (id: string, confirm: boolean) =>
  invoke<KeepGroupResult>("keep_group_as_regular_entry", { id, confirm });

export const deleteGroup = (id: string, confirmCascade: boolean) =>
  invoke<DeleteGroupResult>("delete_group", { id, confirmCascade });

export const getServer = (id: string) => invoke<ServerDto>("get_server", { id });

export const createServer = (input: ServerInput) =>
  invoke<string>("create_server", { input });

/** Issue #1618: copies a server with its stored secrets and server-scoped
 * filter rules; only the new `ServerDto` is returned. */
export const duplicateServer = (sourceId: string, name: string) =>
  invoke<ServerDto>("duplicate_server", { sourceId, name });

export const updateServer = (id: string, input: ServerInput) =>
  invoke<void>("update_server", { id, input });

/** Issue #48 / Spec 0103: Drag-and-drop — ändert nur die Gruppe des
 * Servers (`null` = ohne Gruppe), ohne vollständigen `ServerInput` und
 * ohne Schlüsselbund-Zugriff. */
export const moveServerToGroup = (id: string, groupId: string | null) =>
  invoke<void>("move_server_to_group", { id, groupId });

export const deleteServer = (id: string, confirm: boolean) =>
  invoke<DeleteServerResult>("delete_server", { id, confirm });

/** Issue #100: Server, deren Anmeldeart diese Version nicht lesen kann —
 * getrennt von `listServers`, das nur nutzbare Server liefert. */
export const listUnusableServers = () => invoke<UnusableServerDto[]>("list_unusable_servers");

/** Issue #100: Löschen eines nicht nutzbaren Servers, zweistufig wie
 * `deleteServer` (`confirm: false` liefert nur die Vorschau). */
export const deleteUnusableServer = (id: string, confirm: boolean) =>
  invoke<DeleteUnusableServerResult>("delete_unusable_server", { id, confirm });

/** Spec 0018, Abschnitt 4: expliziter Entfernen-Weg — ein leeres
 * `sudoPassword`-Feld in `updateServer` bedeutet bereits "unverändert". */
export const clearServerSudoPassword = (id: string) =>
  invoke<void>("clear_server_sudo_password", { id });

/** Issue #633: `attemptId` as for `connect` (progress events, cancel). A
 * cancelled test rejects with `SSH_CONNECT_CANCELLED`. */
export const testConnection = (input: ServerInput, attemptId: string, existingServerId?: string) =>
  invoke<TestConnectionReport>("test_connection", {
    input,
    attemptId,
    existingServerId: existingServerId ?? null,
  });

export const trustHostKey = (host: string, port: number, rawKey: number[]) =>
  invoke<void>("trust_host_key", { host, port, rawKey });

/** Spec 0008: stored host keys (algorithm + fingerprint) for the saved
 * host and port of a server; read-only, never returns key bytes. */
export const listStoredHostKeys = (id: string) =>
  invoke<StoredHostKeyDto[]>("list_stored_host_keys", { id });

/** Spec 0076, B-3/C-7: Vorab-Befund über eine Schlüsseldatei — liest sie,
 * gibt aber nie den Schlüssel selbst heraus (§4.2). */
export const inspectKeyFile = (path: string) =>
  invoke<KeyFileFactsDto>("inspect_key_file", { path });

/** Spec 0076, C-1/C-3 (BL-0222): „In den Schlüsselbund übernehmen" — setzt
 * voraus, dass der Nutzer den Dialog aus C-2 bereits gesehen hat. */
export const convertIdentityFileToKeychain = (id: string) =>
  invoke<ServerDto>("convert_identity_file_to_keychain", { id });

export const updateGroupNotes = (id: string, content: string) =>
  invoke<void>("update_group_notes", { id, content });

export const updateServerNotes = (id: string, content: string) =>
  invoke<void>("update_server_notes", { id, content });

/** Spec 0058, Teil 1 (Etappe 5): derselbe Schwellwert wie der
 * Sitzungsende-Kürzungs-Dialog (Etappe 4) — eine Quelle der Wahrheit,
 * keine zweite, hartkodierte Zahl im Frontend. Spec 0079: Zeichen statt
 * Byte. */
export const largeNoteDialogThresholdChars = () =>
  invoke<number>("large_note_dialog_threshold_chars");

/** Spec 0057, §4.2 (Etappe 4): "Ja, zusammenfassen" — löst den KI-Aufruf
 * aus; das Ergebnis kommt asynchron über `note-update-suggested`/
 * `note-shrink-failed` an (derselbe Diff-Bestätigungsablauf wie ein
 * regulärer KI-Notiz-Vorschlag), nicht als Rückgabewert dieses Aufrufs. */
export const requestNoteShrink = (serverId: string) =>
  invoke<void>("request_note_shrink", { serverId });

/** Spec 0032, Abschnitt 3: eigenes Befehlspaar für den lokalen
 * Pseudo-Server (keine Revisions-Historie, s. `crate::local_server`). */
export const updateLocalServerNotes = (content: string) =>
  invoke<void>("update_local_server_notes", { content });

export const updateLocalServerTags = (tags: string[]) =>
  invoke<void>("update_local_server_tags", { tags });

export const listNoteRevisions = (target: NoteTarget) =>
  invoke<NoteRevisionDto[]>("list_note_revisions", { target });

export const rollbackNote = (target: NoteTarget, revisionId: string) =>
  invoke<void>("rollback_note", { target, revisionId });

export const previewEffectiveNotes = (serverId: string) =>
  invoke<string>("preview_effective_notes", { serverId });

// --- Spec 0009: Filter-Regel-Verwaltung ---------------------------------

export const listRules = (scopeFilter?: Scope) =>
  invoke<RuleDto[]>("list_rules", { scopeFilter: scopeFilter ?? null });

export const createRule = (input: RuleInput) => invoke<string>("create_rule", { input });

export const updateRule = (id: string, input: RuleInput) =>
  invoke<void>("update_rule", { id, input });

/** Spec 0077, 3.2.3: tauscht die Prioritäten zweier Regeln atomar. */
export const swapRulePriorities = (first: string, second: string) =>
  invoke<void>("swap_rule_priorities", { first, second });

export const deleteRule = (id: string) => invoke<void>("delete_rule", { id });

export const listHardBlacklist = () => invoke<PatternDto[]>("list_hard_blacklist");

export const listKnownTags = () => invoke<string[]>("list_known_tags");

export const evaluateExplained = (command: string, ctx: EvalContextInput) =>
  invoke<EvaluationTraceDto>("evaluate_explained", { command, ctx });

// --- Spec 0011: Regel-Schnellvorschlag im Bestätigungsdialog ------------

/** Issue #1662: the command shown one independent command per line, split by
 * the filter engine's lexer; `null` when it cannot be laid out. Display only. */
export const commandDisplayLayout = (command: string) =>
  invoke<DisplayLineDto[] | null>("command_display_layout", { command });

/** Issue #596: coverage per segment, suggestions for uncovered segments and a
 * verdict per suggestion, evaluated by the backend for the session's server. */
export const explainConfirmation = (sessionId: string, command: string, scope: Scope) =>
  invoke<ConfirmationExplanationDto>("explain_confirmation", { sessionId, command, scope });

/** Issue #1356: suggestions for one segment (`segmentIndex` as in
 * `SegmentCoverageDto.index`) in `scope`, with a segment and a command verdict
 * each, given the rules staged so far. Read-only. */
export const explainSegmentRules = (
  sessionId: string,
  command: string,
  segmentIndex: number,
  scope: Scope,
  staged: StagedRuleDto[],
) =>
  invoke<SegmentRuleSuggestionsDto>("explain_segment_rules", {
    sessionId,
    command,
    segmentIndex,
    scope,
    staged,
  });

/** Issue #1356: saves the staged rules (own patterns and scope each) in one
 * transaction, all or nothing. Does not resolve a pending confirmation. */
export const createQuickRulesBatch = (rules: StagedRuleDto[]) =>
  invoke<string[]>("create_quick_rules_batch", { rules });

// --- Spec 0012: KI-generierte Dokumente ---------------------------------

export const exportDocument = (contentMarkdown: string, title: string, format: DocumentFormat) =>
  invoke<void>("export_document", { contentMarkdown, title, format });

// --- Spec 0015: Chat-Prompt-Historie -------------------------------------

/** Chronologisch aufsteigend (älteste zuerst), s. `crate::commands::list_prompt_history`. */
export const listPromptHistory = (serverId: string) =>
  invoke<string[]>("list_prompt_history", { serverId });

// --- Spec 0016: Strukturiertes Logging & Diagnose -----------------------

/** Öffnet den Log-Ordner im System-Dateimanager (Finder/Explorer). */
export const openLogDirectory = () => invoke<void>("open_log_directory");

/** Spec 0071, A15: der beim Start ermittelte Schlüsselbund-Zustand — damit
 * er auch dann nachschlagbar bleibt, wenn der Startdialog weggeklickt
 * wurde. Fragt den Schlüsselbund nicht erneut ab (A16). */
export const getKeychainStatus = () => invoke<KeychainStatusDto>("get_keychain_status");

/** Issue #16: die wirksamen Datenpfade dieser Instanz (nur Pfade). */
export const getDataPaths = () => invoke<DataPathEntryDto[]>("get_data_paths");

/** Issue #1314: name of the keychain service this instance uses (name only). */
export const getKeychainService = () => invoke<string>("get_keychain_service");

/** Issue #16: öffnet den Ordner zum Eintrag `id` aus `getDataPaths` — das
 * Backend löst den Pfad selbst auf, das Frontend übergibt keinen Pfad. */
export const openDataPathFolder = (id: string) => invoke<void>("open_data_path_folder", { id });

/**
 * Spec 0063: stellt das redigierte Diagnosepaket zusammen und liefert es als
 * fertigen Text zurück — kein automatisches Speichern/Versenden, das
 * Frontend zeigt ihn erst zur Durchsicht an (`DiagnosticsSettings.tsx`).
 */
export const generateDiagnosticsBundle = () => invoke<string>("generate_diagnostics_bundle");

/** Öffnet den nativen Speichern-unter-Dialog für ein bereits erzeugtes (und
 * vom Nutzer gesehenes) Diagnosepaket. */
export const saveDiagnosticsBundle = (content: string) =>
  invoke<void>("save_diagnostics_bundle", { content });

// --- Spec 0020, Abschnitt 5: Manueller Dateibrowser ---------------------

/** Spec 0102: Startpfad des Dateibrowsers dieser Sitzung (`"."` = Home). */
export const sftpStartDirectory = (sessionId: string) =>
  invoke<StartDirectoryDto>("sftp_start_directory", { sessionId });

/** Issue #544: `true` if the session's login user is root (`id -u` probe),
 * `null` if unknown. */
export const sessionIsRoot = (sessionId: string) =>
  invoke<boolean | null>("session_is_root", { sessionId });

export const sftpList = (sessionId: string, path: string, elevatedUser: string | null = null) =>
  invoke<RemoteEntryDto[]>("sftp_list", { sessionId, path, elevatedUser });

/** Öffnet den nativen Speichern-Dialog im Backend — kehrt ohne Fehler
 * zurück, wenn der Nutzer abbricht (s. `crate::commands::sftp_download`).
 * Nur für Dateien (s. Moduldoc-Kommentar in `crate::commands`). */
export const sftpDownload = (sessionId: string, remotePath: string, elevatedUser: string | null = null) =>
  invoke<DownloadResultDto | null>("sftp_download", { sessionId, remotePath, elevatedUser });

/** Spec 0054, Teil 2: ohne Dialog direkt ins Standard-Downloadverzeichnis
 * — Datei ODER Ordner (rekursiv), s. `crate::commands::sftp_download_default`. */
export const sftpDownloadDefault = (sessionId: string, remotePath: string, elevatedUser: string | null = null) =>
  invoke<DownloadResultDto>("sftp_download_default", { sessionId, remotePath, elevatedUser });

/** Spec 0054, Teil 2: Ordner-Download an einen per Dialog gewählten
 * Zielort (rekursiv) — kehrt ohne Fehler zurück, wenn der Nutzer abbricht.
 * `title` is the (translated) title of the native folder dialog (issue #153).
 * s. `crate::commands::sftp_download_dir`. */
export const sftpDownloadDir = (
  sessionId: string,
  remotePath: string,
  title: string,
  elevatedUser: string | null = null,
) => invoke<DownloadResultDto | null>("sftp_download_dir", { sessionId, remotePath, title, elevatedUser });

/** Issue #89: `localPath` must be a path the backend granted to this
 * session — returned by `pickUploadFiles` or `claimDroppedPaths`, or the
 * session's own edit copy. Any other path is refused before it is read
 * (s. `crate::commands::sftp_upload`). Issue #2270: without `overwrite` the
 * upload only creates a new file; a taken name ends with
 * `SSH_SFTP_ALREADY_EXISTS` and changes nothing. Pass `overwrite` only after
 * the user confirmed the overwrite preview: what `sftpOverwritePreview` said
 * (issue #2275). */
export const sftpUpload = (
  sessionId: string,
  localPath: string,
  remotePath: string,
  elevatedUser: string | null = null,
  overwrite: ConfirmedOverwriteDto | null = null,
) => invoke<void>("sftp_upload", { sessionId, localPath, remotePath, overwrite, elevatedUser });

/** Issue #2275: what the confirmation before overwriting `path` has to say;
 * `null` if nothing is there. Rejects where nothing would be uploaded (a link
 * without a determinable target, a folder, a special file). */
export const sftpOverwritePreview = (
  sessionId: string,
  path: string,
  elevatedUser: string | null = null,
) => invoke<ConfirmedOverwriteDto | null>("sftp_overwrite_preview", { sessionId, path, elevatedUser });

/** Issue #89: the upload button's native open dialog, run in the backend.
 * Only a title goes in; the picked paths come back already granted to this
 * session. `null` = cancelled. */
export const pickUploadFiles = (sessionId: string, title: string) =>
  invoke<string[] | null>("pick_upload_files", { sessionId, title });

/** Issue #128: the "Upload folder" entry's native folder dialog, run in the
 * backend; the picked folder comes back already granted to this session.
 * `null` = cancelled. */
export const pickUploadFolder = (sessionId: string, title: string) =>
  invoke<string | null>("pick_upload_folder", { sessionId, title });

/** Issue #128: which of the granted paths are folders (same order). */
export const sftpLocalPathsAreFolders = (sessionId: string, localPaths: string[]) =>
  invoke<boolean[]>("sftp_local_paths_are_folders", { sessionId, localPaths });

/** Issue #128: what a folder upload would do. Uploads nothing; on the normal
 * channel it briefly creates and removes an empty probe file next to each
 * existing target (issue #2275). */
export const sftpUploadFolderPreview = (
  sessionId: string,
  localPath: string,
  remoteDir: string,
  elevatedUser: string | null = null,
) =>
  invoke<FolderUploadPreviewDto>("sftp_upload_folder_preview", {
    sessionId,
    localPath,
    remoteDir,
    elevatedUser,
  });

/** Issue #128: uploads the folder. Existing remote files are overwritten
 * only if listed in `confirmedOverwrites` (taken from the preview). */
export const sftpUploadFolder = (
  sessionId: string,
  localPath: string,
  remoteDir: string,
  confirmedOverwrites: OverwriteTargetDto[],
  elevatedUser: string | null = null,
) =>
  invoke<FolderUploadSummaryDto>("sftp_upload_folder", {
    sessionId,
    localPath,
    remoteDir,
    confirmedOverwrites,
    elevatedUser,
  });

/** Issue #89: claims the most recent drop onto the window for this
 * session. The paths come from the native drag-and-drop event captured in
 * the backend, never from the webview's event payload. Empty = nothing
 * fresh to claim. */
export const claimDroppedPaths = (sessionId: string) =>
  invoke<string[]>("claim_dropped_paths", { sessionId });

/** Issue #571: whether the OS clipboard holds local files. Returns no
 * paths; only decides if "Paste" is offered. */
/** Issue #626: backend clipboard write for text that arrives after an await
 * (WebKit rejects `navigator.clipboard.writeText` without the user gesture). */
export const clipboardWriteText = (text: string) =>
  invoke<void>("clipboard_write_text", { text });
export const clipboardHasFiles = () => invoke<boolean>("clipboard_has_files");

/** Texts of the native confirmation dialog (plain text, already translated). */
export interface ConfirmDialogRequest {
  title: string;
  message: string;
  okLabel: string;
  cancelLabel: string;
}

/** Shows the native confirmation; `true` only after OK. Use `confirmAction`
 * from `confirmDialog.ts` instead of calling this directly. */
export const confirmNativeDialog = (request: ConfirmDialogRequest) =>
  invoke<boolean>("confirm_native_dialog", { request });

/** Wording of the native paste confirmation (the backend adds the file list
 * and the target directory; `{count}` in `moreLabel` is replaced). */
export interface ClipboardPasteDialogTexts {
  title: string;
  intro: string;
  targetLabel: string;
  moreLabel: string;
  confirmLabel: string;
  cancelLabel: string;
}

/** Issue #571: reads the clipboard files in the backend, asks the user in a
 * native dialog and — only after confirmation — grants them to this session
 * and returns the paths. `null` = nothing on the clipboard, `[]` = cancelled.
 * `targetDir` is display text only. */
export const claimClipboardFiles = (sessionId: string, targetDir: string, texts: ClipboardPasteDialogTexts) =>
  invoke<string[] | null>("claim_clipboard_files", { sessionId, targetDir, texts });

/** Löscht Datei ODER Ordner (rekursiv, Spec 0054, Teil 3) — die
 * Bestätigung (inkl. `sftpDeletePreview` bei Ordnern) läuft im Frontend. */
export const sftpDelete = (sessionId: string, path: string, elevatedUser: string | null = null) =>
  invoke<void>("sftp_delete", { sessionId, path, elevatedUser });

/** Spec 0054, Teil 3: Vorschau vor dem Löschen eines Ordners — Anzahl
 * Dateien/Unterordner für den Bestätigungsdialog. */
export const sftpDeletePreview = (sessionId: string, path: string, elevatedUser: string | null = null) =>
  invoke<DeletePreviewDto>("sftp_delete_preview", { sessionId, path, elevatedUser });

/** Umbenennen UND Verschieben (Spec 0054, Teil 3 — SFTP `RENAME` kennt
 * keinen Unterschied). Kollisionsprüfung läuft im Frontend über
 * `sftpExists`, bevor dieser Befehl aufgerufen wird. */
export const sftpRename = (
  sessionId: string,
  from: string,
  to: string,
  elevatedUser: string | null = null,
  overwrite = false,
) => invoke<void>("sftp_rename", { sessionId, from, to, overwrite, elevatedUser });

export const sftpMkdir = (sessionId: string, path: string, elevatedUser: string | null = null) =>
  invoke<void>("sftp_mkdir", { sessionId, path, elevatedUser });

/** Issue #570: legt eine leere Datei an; ein vorhandener Name wird nie
 * überschrieben (Fehlercode `SSH_SFTP_ALREADY_EXISTS`). */
export const sftpCreateFile = (sessionId: string, path: string, elevatedUser: string | null = null) =>
  invoke<void>("sftp_create_file", { sessionId, path, elevatedUser });

/** Spec 0054, Teil 2: "Dateiinhalt kopieren" — liefert den Textinhalt einer
 * Remote-Datei; lehnt zu große oder nicht als UTF-8 dekodierbare
 * (Binär-)Dateien mit einer erklärenden Fehlermeldung ab (s.
 * `crate::commands::sftp_read_text`). */
export const sftpReadText = (sessionId: string, path: string, elevatedUser: string | null = null) =>
  invoke<string>("sftp_read_text", { sessionId, path, elevatedUser });

/** Fortschritt von `sftpCopyContent`: `done` gelesene Bytes, `total` die
 * per `stat` gemeldete Größe (`null`, wenn sie unbekannt ist). */
export interface CopyContentProgress {
  done: number;
  total: number | null;
}

/** Issue #357, Spec 0086 A1.1/A1.5: „Dateiinhalt kopieren" bis 50 MB. Liest
 * begrenzt (Grenze + 1 Bytes), meldet den Fortschritt und lässt sich über
 * `sftpCancelCopyContent(requestId)` abbrechen (Fehler-Code
 * `SFTP_COPY_CANCELLED`). Zu groß: Code `SFTP_CONTENT_TOO_LARGE`. */
export const sftpCopyContent = (
  sessionId: string,
  path: string,
  elevatedUser: string | null,
  requestId: string,
  onProgress: (progress: CopyContentProgress) => void,
) => {
  const channel = new Channel<CopyContentProgress>();
  channel.onmessage = onProgress;
  return invoke<string>("sftp_copy_content", {
    sessionId,
    path,
    elevatedUser,
    requestId,
    onProgress: channel,
  });
};

/** Issue #358: „Datei kopieren" — legt die Remote-Datei (bis 50 MB) als
 * Dateiverweis in die Zwischenablage. Abbruch über `sftpCancelCopyContent`
 * (Code `SFTP_COPY_CANCELLED`); zu groß: `SFTP_CONTENT_TOO_LARGE`; Zwischenablage
 * nicht belegbar: `CLIPBOARD_FILE_FAILED`. */
export const sftpCopyFile = (
  sessionId: string,
  path: string,
  elevatedUser: string | null,
  requestId: string,
  onProgress: (progress: CopyContentProgress) => void,
) => {
  const channel = new Channel<CopyContentProgress>();
  channel.onmessage = onProgress;
  return invoke<void>("sftp_copy_file", {
    sessionId,
    path,
    elevatedUser,
    requestId,
    onProgress: channel,
  });
};

export const sftpCancelCopyContent = (requestId: string) =>
  invoke<void>("sftp_cancel_copy_content", { requestId });

/** Spec 0054, Teil 3: existiert `path` bereits? Grundlage für die
 * Kollisionsprüfung bei Umbenennen/Verschieben/Hochladen. Ein Link zählt als
 * vorhanden; nur „nicht gefunden" ist `false`, jeder andere Fehler wird
 * abgelehnt (Issue #2270). */
export const sftpExists = (sessionId: string, path: string, elevatedUser: string | null = null) =>
  invoke<boolean>("sftp_exists", { sessionId, path, elevatedUser });

/** Spec 0054, Teil 3: chmod. `mode` sind die reinen Rechte-Bits
 * (`0o755`-Stil), `recursive` gilt nur für Ordner. */
/** Liefert die Anzahl geänderter Einträge (Spec 0067, Teil B).
 * `elevatedUser` (alle `sftp*`-Wrapper): `null` = normaler Kanal, sonst der
 * erwartete Ziel-Nutzer des erhöhten Kanals — das Backend lehnt ab, wenn der
 * erhöhte Kanal fehlt oder als anderer Nutzer läuft (Spec 0067, A5). */
export const sftpChmod = (sessionId: string, path: string, mode: number, recursive: boolean, applySpecialBits: boolean, elevatedUser: string | null = null) =>
  invoke<number>("sftp_chmod", { sessionId, path, mode, recursive, applySpecialBits, elevatedUser });

/** Issue #654: change owner and/or group. `owner`/`group` are a name or a
 * number; `null` leaves that side unchanged. Resolves to the number of
 * changed entries. */
export const sftpChown = (sessionId: string, path: string, owner: string | null, group: string | null, recursive: boolean, elevatedUser: string | null = null) =>
  invoke<number>("sftp_chown", { sessionId, path, owner, group, recursive, elevatedUser });

/** Spec 0054, Teil 3: die lokale Seite der Upload-Überschreib-Diff-
 * Vorschau — `text: null` bei einer zu großen/nicht-Text-Datei, `size` ist
 * immer gesetzt (s. `crate::commands::read_local_text_preview`). */
export const readLocalTextPreview = (sessionId: string, localPath: string) =>
  invoke<LocalFilePreviewDto>("read_local_text_preview", { sessionId, localPath });

/** Spec 0054, Teil 4: einzelnen Eintrag abfragen (Konflikt-Prüfung vor dem
 * Hochladen aus dem "Lokal öffnen"-Flow). */
export const sftpStat = (sessionId: string, path: string, elevatedUser: string | null = null) =>
  invoke<RemoteEntryDto>("sftp_stat", { sessionId, path, elevatedUser });

/** Spec 0054, Teil 4, Punkt 1: Download in das kontrollierte
 * Editier-Temp-Verzeichnis dieser Session. */
export const sftpOpenForEditing = (sessionId: string, remotePath: string, elevatedUser: string | null = null) =>
  invoke<EditSessionDto>("sftp_open_for_editing", { sessionId, remotePath, elevatedUser });

/** Spec 0054, Teil 4, Punkt 3/4: Polling-Grundlage für die lokale
 * Änderungserkennung — RFC3339-Zeitstempel, oder `null`, wenn die Datei
 * (mehr) nicht lesbar ist oder nicht zu den Freigaben dieser Sitzung gehört
 * (Issue #89). */
export const localFileMtime = (sessionId: string, localPath: string) =>
  invoke<string | null>("local_file_mtime", { sessionId, localPath });

/** Issue #679: text of this session's edit copy for the in-app editor
 * (Android). Refuses any file outside the session's edit-copy folder. */
export const readEditCopyText = (sessionId: string, localPath: string) =>
  invoke<string>("read_edit_copy_text", { sessionId, localPath });

/** Issue #679: saves the in-app editor's text into the edit copy. */
export const writeEditCopyText = (sessionId: string, localPath: string, content: string) =>
  invoke<void>("write_edit_copy_text", { sessionId, localPath, content });

/** Spec 0054, Teil 4: opens this session's edit copy with the program set
 * for its type in the settings or the system's default application. The
 * backend reads the setting, derives the type again and never hands a
 * program type to the default application. */
export const openEditCopy = (sessionId: string, localPath: string) =>
  invoke<void>("open_edit_copy", { sessionId, localPath });

/** Spec 0054, Teil 4, Punkt 6: Watcher beenden + Temp-Datei aufräumen.
 * `sessionId` schränkt den Befehl auf den Editier-Temp-Ordner GENAU dieser
 * Session ein, damit der Befehl keinen beliebigen lokalen Pfad löschen
 * kann. */
export const closeEditSession = (sessionId: string, localPath: string) =>
  invoke<void>("close_edit_session", { sessionId, localPath });

// --- Spec 0028: MCP-Server-Integration -----------------------------------

export const getMcpServerSettings = () =>
  invoke<McpServerSettingsDto>("get_mcp_server_settings");

export const setMcpServerEnabled = (enabled: boolean) =>
  invoke<McpServerSettingsDto>("set_mcp_server_enabled", { enabled });

export const regenerateMcpServerToken = () =>
  invoke<McpServerSettingsDto>("regenerate_mcp_server_token");

export const setMcpServerAllowedServers = (serverIds: string[]) =>
  invoke<McpServerSettingsDto>("set_mcp_server_allowed_servers", { serverIds });

export const setMcpServerConfirmTimeoutSecs = (secs: number) =>
  invoke<McpServerSettingsDto>("set_mcp_server_confirm_timeout_secs", { secs });

// --- Spec 0052: Versions- & Build-Anzeige ---------------------------------

export const getAppInfo = () => invoke<AppInfoDto>("get_app_info");

// --- Spec 0067: Erhöhter Dateibrowser-Kanal ----------------------------

/** Spec 0067, A1–A3: erhöhten Dateibrowser-Kanal einschalten (`sudo -n
 * <sftp-server>`). Ein Fehlschlag kommt als `failure`, nicht als Exception.
 * Hat die Prüfung von `sftp-server` den Pfad nicht freigegeben, startet nichts
 * (`unsafeSftpServerConfirmation`), bis der Aufruf mit `confirmedUnsafeSftpServer`
 * wiederholt wird: genau die gemeldeten Werte `unsafeSftpServerConfirmation`
 * (`path`), `unsafeSftpServerAuth` (`sudoAuth`) und `unsafeSftpServerKind`
 * (`kind`). Die Zustimmung gilt nur für diesen einen Aufruf und nur, wenn die
 * Prüfung wieder denselben Pfad, sudo-Anmeldemodus und dieselbe Art des
 * Ergebnisses meldet; ein fehlender Teil ist keine Zustimmung. */
export const sftpElevationEnable = (
  sessionId: string,
  targetUser: string | null,
  confirmStop = false,
  confirmedUnsafeSftpServer: UnsafeSftpServerConsentDto | null = null,
) =>
  invoke<ElevationResultDto>("sftp_elevation_enable", {
    sessionId,
    targetUser,
    confirmStop,
    confirmedUnsafeSftpServer,
  });

/** Issue #622: without `confirmStop`, running elevated operations are listed
 * in `runningOperations` and nothing changes (`disabled: false`). */
export const sftpElevationDisable = (sessionId: string, confirmStop = false) =>
  invoke<ElevationDisableDto>("sftp_elevation_disable", { sessionId, confirmStop });

/** Issue #622: per-transfer cancel button. */
export const sftpCancelTransfer = (sessionId: string, transferId: string) =>
  invoke<boolean>("sftp_cancel_transfer", { sessionId, transferId });

/** Issue #1194: does the server profile allow elevated rights? */
export const sftpElevationAllowed = (sessionId: string) =>
  invoke<boolean>("sftp_elevation_allowed", { sessionId });

/** Ziel-Nutzer des aktiven erhöhten Kanals, `null` = aus. */
export const sftpElevationStatus = (sessionId: string) =>
  invoke<string | null>("sftp_elevation_status", { sessionId });

// --- Spec 0075: Import/Export von OpenSSH-`ssh_config` --------------------

/** Öffnet den Öffnen-Dialog im Backend (§5.1 — das Frontend bestimmt nie
 * einen Pfad) und baut die Vorschau (§3.1.7). `null`, wenn der Nutzer den
 * Dialog abbricht — kein Fehlerfall. Der Plan liegt danach im `AppState`
 * (`pending_ssh_config_import`); `applySshConfigImport` nimmt nur Indizes. */
export const previewSshConfigImport = (title: string) =>
  invoke<SshConfigImportPreviewDto | null>("preview_ssh_config_import", { title });

/** Führt die zuletzt gebaute Vorschau aus (§3.1.11: alles oder nichts).
 * Ohne vorherige `previewSshConfigImport` (oder nach einem zweiten Aufruf,
 * der den Plan schon verbraucht hat) liefert das Backend einen Fehler. */
export const applySshConfigImport = (choices: SshConfigEntryChoice[]) =>
  invoke<SshConfigApplyOutcomeDto>("apply_ssh_config_import", { choices });

/** Öffnet den Speichern-unter-Dialog im Backend, lehnt `~/.ssh/config` als
 * Ziel ab (§3.2.5) und schreibt die Server (ohne den lokalen
 * Pseudo-Server). `null`, wenn der Nutzer den Dialog abbricht. */
export const exportSshConfig = (title: string) =>
  invoke<SshConfigExportResultDto | null>("export_ssh_config", { title });

// --- Spec 0101, Etappe 3: Master-Passwort ---------------------------------
//
// **Die ersten fünf stehen in der Positivliste des Tors** (A16,
// `crate::startup_gate`): Sie sind die einzigen Kommandos, die vor der
// Entsperrung durchkommen. Jedes andere `invoke()` dieser Datei antwortet
// im gesperrten Zustand mit `APP_LOCKED` — deshalb rendert `StartupGate`
// die App erst, wenn der Zustand steht.
//
// **Kein Passwort kommt zurück:** Die Kommandos nehmen es an, kein
// Rückgabewert trägt eines (A19/§6).

/** A16/A18: das erste Kommando, das die Oberfläche beim Start aufruft. */
export const getStartupState = () => invoke<StartupStateDto>("get_startup_state");

/** A16: entsperren und den Zustand nachbauen. Im Schlüsselbund-Modus
 * (Startmaske `setUpMasterPassword`, §2 Frage 3) wird das Passwort
 * nicht gebraucht — dort setzt der Aufruf den Startablauf im Fenster fort,
 * und die Entscheidung fällt im Dialog D1. */
export const unlockWithMasterPassword = (password: string) =>
  invoke<StartupStateDto>("unlock_with_master_password", { password });

/** A16/A5, Klarstellung 9 + 11: „Neu anfangen" aus der Entsperrmaske. Wird
 * abgelehnt, solange die Verpackungsdatei K noch hergeben könnte — die
 * Oberfläche entscheidet das nicht, sie kann es nur anfragen. */
export const startOverFromUnlockScreen = () =>
  invoke<StartupStateDto>("start_over_from_unlock_screen");

/** §2 Frage 3: die Antwort auf eine Startfrage im Fenster. Das neue
 * Master-Passwort kommt getrennt mit — es gehört nicht in das Ereignis, mit
 * dem gefragt wurde (§6: kein Passwort in einem DTO).
 *
 * `warningConfirmed` ist die Bestätigung aus A13/E10 (Klarstellung 12): Das
 * Backend prüft sie selbst und richtet ohne sie nichts ein. Das Häkchen in
 * der Maske ist die freundliche Hälfte, nicht die maßgebliche. */
export const answerStartupPrompt = (
  answer: StartupPromptAnswer,
  password?: string,
  repeated?: string,
  warningConfirmed?: boolean,
) =>
  invoke<void>("answer_startup_prompt", {
    answer,
    password: password ?? null,
    repeated: repeated ?? null,
    warningConfirmed: warningConfirmed ?? null,
  });

/** A16: „Beenden" aus einer Startmaske. */
export const quitApplication = () => invoke<void>("quit_application");

/** A18: welcher Modus ist aktiv? Für die Einstellungen. */
export const getMasterPasswordMode = () => invoke<"password" | "keychain">("get_master_password_mode");

/** A13: Master-Passwort aus den Einstellungen einrichten.
 *
 * `warningConfirmed` ist die Bestätigung aus A13/E10 (Klarstellung 12) —
 * ohne sie lehnt das Backend mit
 * `MASTER_PASSWORD_WARNING_NOT_CONFIRMED` ab und verändert nichts. */
export const setUpMasterPassword = (
  password: string,
  repeated: string,
  warningConfirmed: boolean,
) =>
  invoke<"password" | "keychain">("set_up_master_password", {
    password,
    repeated,
    warningConfirmed,
  });

/** A15: Passwort ändern. Die Datenbank wird dabei nicht angefasst. */
export const changeMasterPassword = (current: string, password: string, repeated: string) =>
  invoke<void>("change_master_password", { current, password, repeated });

/** A15: zurück auf den Schlüsselbund. `replaceAnotherKey` ist die
 * Bestätigung aus Klarstellung 10b: Erst **ohne** sie aufrufen; kommt
 * `KEYCHAIN_HOLDS_ANOTHER_KEY` zurück, die Frage stellen und erneut
 * aufrufen. Ohne Bestätigung bleibt alles, wie es war. */
export const switchToOsKeychain = (current: string, replaceAnotherKey: boolean) =>
  invoke<"password" | "keychain">("switch_to_os_keychain", { current, replaceAnotherKey });

// --- Spec 0109, Issue #666: encrypted backup -------------------------------

export interface BackupKeyStatusDto {
  exists: boolean;
  hasCode: boolean;
  hasPassphrase: boolean;
}
export interface BackupCountsDto {
  servers: number;
  groups: number;
  rules: number;
  notes: number;
  aiProviders: number;
}
export interface BackupExportDto {
  path: string;
  servers: number;
  groups: number;
  rules: number;
  notes: number;
  aiProviders: number;
  secrets: number;
  hostKeys: number;
}
export interface BackupImportPreviewDto {
  local: BackupCountsDto;
  file: BackupCountsDto;
  openSessions: number;
  safetyBackupDir: string;
  /** False when local data is empty: nothing to save, no backup key needed. */
  needsSafetyBackup: boolean;
  /** Security settings the backup changes (#2033); empty without the section. */
  securityChanges: BackupSecurityChangeDto[];
  /** The local settings could not be read: every key the backup changes or removes is listed as weaker. */
  securityLocalUnreadable: boolean;
}
export interface BackupSecurityChangeDto {
  key: string;
  /** The change lowers a protection. */
  relaxing: boolean;
  valueKind: "bool" | "number" | "count" | "text" | "unknownProvider" | "none";
  value: string | null;
}
export interface BackupImportSummaryDto {
  counts: BackupCountsDto;
  safetyBackup: string | null;
  previousDataFolder: string | null;
  hostKeysReloadFailed: boolean;
}
export interface BackupImportStartDto {
  imported: BackupImportSummaryDto | null;
  preview: BackupImportPreviewDto | null;
}

export const backupKeyStatus = () => invoke<BackupKeyStatusDto>("backup_key_status");
/** K2: creates the backup key; the code is returned once and not retrievable later. */
export const createBackupKeyWithCode = () => invoke<string>("create_backup_key_with_code");
export const setBackupPassphrase = (passphrase: string) =>
  invoke<void>("set_backup_passphrase", { passphrase });
/** K6: replaces the recovery code; returned once. */
export const newBackupCode = () => invoke<string>("new_backup_code");
/** Opens the system save dialog in the backend; `null` when cancelled. */
export const exportEncryptedBackup = () => invoke<BackupExportDto | null>("export_encrypted_backup");
/** Opens the system file picker in the backend; returns the file name, `null` when cancelled. */
export const pickBackupImportFile = (title: string) =>
  invoke<string | null>("pick_backup_import_file", { title });
/** Opens the system folder picker for this import's safety backup; returns the folder, `null` when cancelled. */
export const pickBackupSafetyDir = (title: string) =>
  invoke<string | null>("pick_backup_safety_dir", { title });
export const startBackupImport = (kind: "code" | "passphrase", secret: string) =>
  invoke<BackupImportStartDto>("start_backup_import", { kind, secret });
export const confirmBackupImport = () => invoke<BackupImportSummaryDto>("confirm_backup_import");
export const cancelBackupImport = () => invoke<void>("cancel_backup_import");
