import { memo } from "react";
import { Icon } from "../ui";
import { type ChatItem } from "./chatItem";
import { ActionCard, TakeIntoNoteButton } from "./ActionCard";
import { AssistantMessageView } from "./AssistantMessageView";
import { errorCardText, ErrorCardExtras } from "./ErrorCard";
import { useTranslation } from "react-i18next";
import { type LiveOutput } from "../../lib/liveOutput";
import { type ComposerAttachment } from "../../extensions/registry";
import type { ActionUserDecision, DocumentFormat, InjectionCheckState } from "../../api/types";
import { ProviderActivityCard } from "./ProviderActivityCard";
import { ProviderConfirmationCard } from "./ProviderConfirmationCard";
import { DocumentCard } from "./DocumentCard";
import { WebActivityCard } from "../WebActivityCard";
import { InjectionCheckStatus } from "../InjectionCheckStatus";
import { QuestionCard, type QuestionState } from "../QuestionCard";
import type { TranslateFn } from "../../i18nTypes";
import { CommandText } from "./CommandText";

/** One transcript entry; picks the card for `item.type` (an `action` item falls through to `ActionCard`). */
export const ChatItemView = memo(function ChatItemView({
  item,
  liveOutput,
  waitingForInput = false,
  injectionCheck,
  onRespond,
  onExport,
  onContinueTruncated,
  onRetryTurn,
  retryDisabled = false,
  questionState,
  onQuestionAnswer,
  onProviderAnswer,
  focusComposer,
  serverId,
  sessionId,
}: {
  item: ChatItem;
  /** Live output while the command runs (`undefined` before
   * the first output and after the result). */
  liveOutput?: LiveOutput;
  /** The backend marked the running command as probably
   * waiting for input. */
  waitingForInput?: boolean;
  /** State of the injection check of this item, if any. */
  injectionCheck?: InjectionCheckState;
  onRespond: (actionId: string, decision: ActionUserDecision) => void;
  onExport: (contentMarkdown: string, title: string, format: DocumentFormat) => Promise<void>;
  /** Spec 0065, Teil 2 — s. `useChatSend`s `handleContinueTruncated`-Kommentar. */
  onContinueTruncated: (itemId: string) => void;
  /** "Try again" on a retryable error card. */
  onRetryTurn?: (itemId: string) => void;
  retryDisabled?: boolean;
  /** Derived lock state / answer handler of a question card. */
  questionState?: QuestionState;
  onQuestionAnswer?: (text: string) => void;
  /** Answer to a provider question (issue #1641). */
  onProviderAnswer?: (requestId: string, optionId: string) => void;
  /** Focuses the composer; returns whether it took focus (provider card). */
  focusComposer?: () => boolean;
  serverId: string;
  sessionId: string;
}) {
  const { t } = useTranslation();
  if (item.type === "question") {
    return (
      <QuestionCard
        question={item.question}
        options={item.options}
        multiSelect={item.multiSelect}
        state={questionState ?? { locked: true, selected: [], ownWords: false }}
        onAnswer={onQuestionAnswer ?? (() => {})}
      />
    );
  }
  if (item.type === "providerActivity") {
    return <ProviderActivityCard activity={item.activity} />;
  }
  if (item.type === "providerConfirmation") {
    return <ProviderConfirmationCard item={item} onAnswer={onProviderAnswer ?? (() => {})}
        focusComposer={focusComposer}
      />;
  }
  if (item.type === "document") {
    return (
      <DocumentCard title={item.title} contentMarkdown={item.contentMarkdown} onExport={onExport} />
    );
  }
  if (item.type === "user") {
    return (
      <div className="ml-auto max-w-[86%] narrow:max-w-[85%] break-words border border-border-strong bg-surface-raised px-3 py-2 text-sm text-fg">
        {item.text}
        {item.attachments && item.attachments.length > 0 && (
          <p className="mt-1 text-xs text-fg-subtle">
            {t("chat.historyAttached", { files: attachmentLine(t, item.attachments) })}
          </p>
        )}
        {item.queued && (
          <p className="mt-1 text-xs text-fg-subtle"><Icon name="clock" className="mr-1 inline align-text-bottom" /> {t("chat.queued")}</p>
        )}
      </div>
    );
  }
  if (item.type === "assistant") {
    return (
      <AssistantMessageView
        text={item.text}
        onExport={onExport}
        sessionId={sessionId}
        truncated={item.truncated ?? false}
        onContinue={() => onContinueTruncated(item.id)}
      />
    );
  }
  if (item.type === "error") {
    return (
      <div className="border border-danger-border-strong/50 bg-danger-subtle px-3 py-2 text-sm text-danger-fg-soft">
        <Icon name="warn" className="mr-1 inline align-text-bottom" /> {errorCardText(t, item)}
        {(item.details || item.retryable) && (
          <ErrorCardExtras item={item} onRetryTurn={onRetryTurn} retryDisabled={retryDisabled} />
        )}
      </div>
    );
  }
  if (item.type === "autoContinuationLimitReached") {
    // Spec 0021, Abschnitt 4 / ADR 0021: weicher Stopp, kein Fehler — eigener,
    // neutraler Ton statt der roten Fehler-Karte oben.
    return (
      <div className="border border-border-strong/50 bg-surface-raised px-3 py-2 text-sm text-fg-muted">
        {t("actionCard.autoContinuationLimitReached", { limit: item.limit })}
      </div>
    );
  }
  if (item.type === "contextCompacted") {
    return <div className="px-1 text-xs text-fg-subtle">{t("chat.contextCompactedNotice")}</div>;
  }
  if (item.type === "responseCancelled") {
    return <div className="px-1 text-xs text-fg-subtle"><Icon name="stop" className="mr-1 inline align-text-bottom" /> {t("chat.responseCancelled")}</div>;
  }
  if (item.type === "emptyResponse") {
    // Spec 0080, A3: a notice only. No "Continue" button (its text refers to a
    // truncated reply) and no export/note bar (nothing to export), unlike the
    // truncation notice in `AssistantMessageView`.
    return (
      <div className="border border-warning-border-strong/40 bg-surface-raised px-3 py-2 text-sm text-warning-fg-softer">
        {t("chat.emptyResponse")}
      </div>
    );
  }
  if (item.type === "refusedResponse") {
    return (
      <div className="border border-warning-border-strong/40 bg-surface-raised px-3 py-2 text-sm text-warning-fg-softer">
        {t("chat.refusedResponse")}
      </div>
    );
  }
  if (item.type === "webResearchUnavailable") {
    // Spec 0105 §7: Hinweis, kein Fehler — die Antwort folgt ohne
    // Web-Recherche. Neutraler Ton wie bei "autoContinuationLimitReached".
    return (
      <div className="border border-border-strong/50 bg-surface-raised px-3 py-2 text-sm text-fg-muted">
        {t("chat.webResearchUnavailable")}
      </div>
    );
  }
  if (item.type === "aiBudgetWaiting") {
    // Spec 0061, Abschnitt 4: rein informativ, kein Button — der Request
    // geht nach `waitSeconds` automatisch raus.
    return (
      <div className="border border-border-strong/50 bg-surface-raised px-3 py-2 text-sm text-fg-muted">
        {t("actionCard.aiBudgetWaiting", { seconds: item.waitSeconds })}
      </div>
    );
  }
  if (item.type === "historyCommandResult") {
    const noteContent = [`$ ${item.command}`, item.stdout, item.stderr]
      .filter(Boolean)
      .join("\n");
    return (
      <div className="border border-border bg-surface-sunken px-3 py-2 text-xs">
        <div className="flex items-start justify-between gap-2">
          <p className="font-mono text-fg-muted">$ <CommandText text={item.command} /></p>
          <TakeIntoNoteButton sessionId={sessionId} content={noteContent} />
        </div>
        {item.cancelled && (
          <p className="mt-1 font-sans text-warning-fg-soft"><Icon name="warn" className="mr-1 inline align-text-bottom" />{t("actionCard.commandCancelledNotice")}</p>
        )}
        {item.truncated && (
          <p className="mt-1 font-sans text-warning-fg-soft"><Icon name="warn" className="mr-1 inline align-text-bottom" />{t("actionCard.commandTruncatedNotice")}</p>
        )}
        {item.stdout && (
          <pre className="mt-1 whitespace-pre-wrap text-fg-subtle">{item.stdout}</pre>
        )}
        {item.stderr && <pre className="mt-1 whitespace-pre-wrap text-danger-fg">{item.stderr}</pre>}
        {!item.cancelled && (
          <p className="mt-1 text-fg-subtle">{t("actionCard.exitCode", { code: item.exitCode ?? "—" })}</p>
        )}
      </div>
    );
  }
  if (item.type === "historyAttachments") {
    return (
      <div className="ml-auto max-w-[86%] narrow:max-w-[85%] border border-border-strong bg-surface-raised px-3 py-1 text-xs text-fg-subtle">
        {t("chat.historyAttached", { files: attachmentLine(t, item.items) })}
      </div>
    );
  }
  if (item.type === "webActivity") {
    return (
      <div className="space-y-1">
        <WebActivityCard activity={item.activity} />
        <InjectionCheckStatus check={injectionCheck} />
      </div>
    );
  }
  if (item.type === "historyActionResult") {
    return (
      <div
        className="border border-border bg-surface-sunken px-3 py-2 text-xs"
        data-testid="history-action-result"
      >
        <p className="whitespace-pre-wrap break-words font-mono">{item.text}</p>
      </div>
    );
  }
  if (item.type === "historyRejected") {
    return (
      <div className="border border-warning-border/50 bg-warning-subtle/30 px-3 py-2 text-xs text-warning-fg-soft">
        <p className="font-mono">$ <CommandText text={item.command} /></p>
        <p className="mt-1">{item.reason}</p>
      </div>
    );
  }

  return (
    <ActionCard
      item={item}
      liveOutput={liveOutput}
      waitingForInput={waitingForInput}
      injectionCheck={injectionCheck}
      onRespond={onRespond}
      serverId={serverId}
      sessionId={sessionId}
    />
  );
});

/** "name (Art), …" — nur Namen und Art, nie Inhalt (Spec 0110, §5). */
export function attachmentLine(
  t: TranslateFn,
  items: { name: string; kind: ComposerAttachment["kind"] }[],
): string {
  const kindLabel = (k: ComposerAttachment["kind"]) =>
    k === "text"
      ? t("chat.attachmentKindText")
      : k === "image"
        ? t("chat.attachmentKindImage")
        : "PDF";
  return items.map((a) => `${a.name} (${kindLabel(a.kind)})`).join(", ");
}

