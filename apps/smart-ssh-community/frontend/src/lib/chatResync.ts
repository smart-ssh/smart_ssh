// Issue #1020, Spec 0114 §4: rebuilding the chat from the backend after the
// app returns from the background.
import type { ChatItem } from "../components/ChatPanel";
import type { ChatActionProposedEvent, ChatHistoryEntryDto, OpenProviderConfirmationDto } from "../api/types";

/** History plus the confirmation that still waits (`chat-action-proposed`
 * payload), to rebuild a chat after missed events. */
export interface ChatResyncDto {
  history: ChatHistoryEntryDto[];
  pendingProposal: ChatActionProposedEvent | null;
  /** The provider confirmations that are still open. */
  openProviderConfirmations: OpenProviderConfirmation[];
}

/** An open provider confirmation as listed by the re-sync (same content as
 * the `chat-provider-confirmation` event). */
export type OpenProviderConfirmation = OpenProviderConfirmationDto;

/** The open card for a provider confirmation (live event and re-sync). The id
 * derives from the key, which is never reused in a session. */
export function openProviderConfirmationItem(c: OpenProviderConfirmation): ChatItem {
  return {
    type: "providerConfirmation",
    id: `provider-confirmation:${c.key}`,
    key: c.key,
    title: c.title,
    detail: c.detail,
    options: c.options,
    status: "open",
    chosenOptionId: null,
  };
}

/** Process-wide counter behind `freshId`. */
let nextId = 0;
/** A new, unique id for a chat list item. */
export const freshId = () => `item-${nextId++}`;

/** Rebuilds one chat item from a stored history entry (resumed chat and the
 * re-sync after the app returns from the background, issue #1020). */
export function historyEntryToItem(entry: ChatHistoryEntryDto): ChatItem {
  switch (entry.type) {
    case "providerActivity":
      // Issue #1641: same item id as the live event, so a live notice replaces the stored one.
      return { type: "providerActivity", id: `provider-activity:${entry.activity.id}`, activity: entry.activity };
    case "text":
      // Issue #1020: an action result is not something the assistant said.
      if (entry.role === "action_result") {
        return { type: "historyActionResult", id: freshId(), text: entry.text };
      }
      return {
        type: entry.role === "user" ? "user" : "assistant",
        id: freshId(),
        text: entry.text,
      };
    case "commandResult":
      return {
        type: "historyCommandResult",
        id: freshId(),
        command: entry.command,
        stdout: entry.stdout,
        stderr: entry.stderr,
        exitCode: entry.exitCode,
        cancelled: entry.cancelled,
        truncated: entry.truncated,
      };
    case "actionRejected":
      return {
        type: "historyRejected",
        id: freshId(),
        command: entry.command,
        reason: entry.reason,
      };
    case "webActivity":
      return { type: "webActivity", id: freshId(), activity: entry.activity };
    case "extensionParts":
      // Issue #504: shown like attachments — label and kind only,
      // never content, without asking any extension.
      return {
        type: "historyAttachments",
        id: freshId(),
        items: entry.items.map((p) => ({ name: p.label, kind: p.media })),
      };
    case "question":
      return {
        type: "question",
        id: freshId(),
        questionId: entry.questionId,
        question: entry.question,
        options: entry.options,
        multiSelect: entry.multiSelect,
      };
  }
}

/** Card for a `chat-action-proposed` payload (live event and re-sync). */
export function actionItemFromProposed(
  event: ChatActionProposedEvent,
  riskSecondOpinionEnabled: boolean,
): ChatItem {
  // Spec 0026, Abschnitt 3/4: eine Zweitmeinung ist nur zu erwarten, wenn
  // sie aktiviert ist, die Einschätzung noch Raum nach oben hat und sie noch
  // nicht gelaufen ist.
  const riskSecondOpinionPending =
    riskSecondOpinionEnabled &&
    event.riskAssessment !== null &&
    event.riskAssessment.dataRisk !== "red" &&
    !event.riskAssessment.aiReviewed;
  return {
    type: "action",
    id: freshId(),
    actionId: event.actionId,
    action: event.action,
    decision: event.decision,
    responded: false,
    previousNoteContent: event.previousNoteContent,
    usesStoredSudoPassword: event.usesStoredSudoPassword,
    previousFile: event.previousFile,
    targetName: event.targetName,
    riskAssessment: event.riskAssessment,
    riskSecondOpinionPending,
    secondOpinionUnavailable: false,
    // Spec 0027: bei AutoExec beginnt die Ausführung sofort.
    startedAt: event.decision === "AutoExec" ? Date.now() : null,
    origin: event.origin,
    autoExecRules: event.autoExecRules,
    outgoingPreview: event.outgoingPreview,
  };
}

/** Live-only notices: the backend history holds no entry for them, so a
 * rebuilt list never contains them (issue #1041). `aiBudgetWaiting` is
 * transient and stays out. */
const LIVE_ONLY_TYPES: ReadonlySet<ChatItem["type"]> = new Set([
  "error",
  "providerConfirmation",
  "contextCompacted",
  "autoContinuationLimitReached",
  "emptyResponse",
  "refusedResponse",
  "webResearchUnavailable",
  "responseCancelled",
]);

/** Issue #1020: the chat after a re-sync — stored history, the still-waiting
 * confirmation, and the live items the backend history does not hold yet
 * (running commands, the partial answer being streamed). A carried provider
 * confirmation whose key is not in `openProviderConfirmations` was settled
 * while events were missed (an unanswered request counts as rejected), so it
 * is closed as cancelled; a listed one without a card was asked while events
 * were missed and is added as an open card unless its settled event was seen
 * (`settledProviderKeys`). Keys are never reused, so a card and a listed
 * confirmation are the same question exactly when the keys match. Only items that existed when the re-sync request was
 * sent (`existedAtRequest`, item ids) are judged by the backend's answer: a
 * provider card or action card added after that point is carried unchanged,
 * since the backend may have registered it after reading its state (issue #1823). */
export function mergeResyncedItems(
  current: ChatItem[],
  rebuilt: ChatItem[],
  pendingActionId: string | null,
  openProviderConfirmations: readonly OpenProviderConfirmation[],
  existedAtRequest: ReadonlySet<string>,
  settledProviderKeys: ReadonlySet<string>,
): ChatItem[] {
  const last = current[current.length - 1];
  const rebuiltLast = rebuilt[rebuilt.length - 1];
  const keepStreamingTail =
    last?.type === "assistant" &&
    !(
      rebuiltLast?.type === "assistant" &&
      rebuiltLast.text.startsWith(last.text)
    );
  const carried = current.filter(
    (item) =>
      LIVE_ONLY_TYPES.has(item.type) ||
      (item === last &&
      (item.type === "assistant" || existedAtRequest.has(item.id))
        ? keepStreamingTail
        : item.type === "action" &&
          item.actionId !== pendingActionId &&
          (!existedAtRequest.has(item.id) ||
            (!item.result &&
              (item.decision === "AutoExec" ||
                (item.responded && item.userDecision !== "deny"))))),
  );
  const openKeys = new Set(openProviderConfirmations.map((c) => c.key));
  const shownKeys = new Set(
    current.flatMap((item) => (item.type === "providerConfirmation" ? [item.key] : [])),
  );
  // A key the backend reported settled (event seen) is not open any more,
  // whatever an older listing says.
  const missed: ChatItem[] = openProviderConfirmations
    .filter((c) => !shownKeys.has(c.key) && !settledProviderKeys.has(c.key))
    .map(openProviderConfirmationItem);
  return [
    ...rebuilt,
    ...carried.map((item) =>
      item.type === "providerConfirmation" &&
      item.status === "open" &&
      existedAtRequest.has(item.id) &&
      !openKeys.has(item.key)
        ? { ...item, status: "cancelled" as const }
        : item,
    ),
    ...missed,
  ];
}
