import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import type { ProviderConfirmationOptionDto } from "../../api/types";
import type { ChatItem } from "./chatItem";
import { Button, Icon } from "../ui";
import { ProviderText } from "./ProviderText";

function isTextField(el: Element): boolean {
  return (
    el instanceof HTMLInputElement ||
    el instanceof HTMLTextAreaElement ||
    (el instanceof HTMLElement && el.isContentEditable)
  );
}

type CardItem = Extract<ChatItem, { type: "providerConfirmation" }>;

/** Issue #1641 (Spec 0006 §5b): a question the AI provider asks. Deliberately
 * unlike the command confirmation (own heading, neutral colours, an explicit
 * "nothing is run on the server" line): answering goes only to the provider.
 * Texts are untrusted and shown as plain text. Whenever the card becomes open
 * (first shown, or reopened after a failed answer) a reject option gets focus
 * unless a text field has it. After an answer (or when the provider cancels the
 * question) focus moves to the composer via
 * `focusComposer`, or to the card if that did not take (e.g. composer hidden);
 * it only moves if focus was on the card or nowhere. An answer given by a touch
 * pointer focuses the card instead, so the on-screen keyboard does not open
 * (issue #1955). Once answered or cancelled the card is read-only. */
export function ProviderConfirmationCard({
  item,
  onAnswer,
  focusComposer,
}: {
  item: CardItem;
  onAnswer: (key: string, optionId: string) => void;
  /** Focuses the chat composer; returns whether it now has focus. */
  focusComposer?: () => boolean;
}) {
  const { t } = useTranslation();
  const open = item.status === "open";
  const rejectRef = useRef<HTMLButtonElement>(null);
  const firstRejectId = item.options.find((o) => o.kind === "reject")?.id;
  const sectionRef = useRef<HTMLElement>(null);
  const wasOpen = useRef(false);
  const focusComposerRef = useRef(focusComposer);
  focusComposerRef.current = focusComposer;
  const statusRef = useRef(item.status);
  statusRef.current = item.status;
  // Pointer type of the last interaction with an answer button ("keyboard" for
  // key presses). The settling effect consumes it and reopening clears it, so
  // an earlier press never steers a later settle that had no press of its own.
  const answerPointer = useRef<string | null>(null);
  useEffect(() => {
    const section = sectionRef.current;
    if (open) {
      answerPointer.current = null;
      const active = document.activeElement;
      if (active === null || !isTextField(active)) rejectRef.current?.focus();
    } else if (wasOpen.current && section !== null) {
      const pointer = answerPointer.current;
      answerPointer.current = null;
      const active = document.activeElement;
      if (active === null || active === document.body || section.contains(active)) {
        const byTouch = statusRef.current === "answered" && pointer === "touch";
        if (byTouch || !(focusComposerRef.current?.() ?? false)) section.focus();
      }
    }
    wasOpen.current = open;
  }, [open]);
  const chosen = item.options.find((o) => o.id === item.chosenOptionId);
  return (
    <section
      ref={sectionRef}
      tabIndex={-1}
      aria-label={t("chat.providerConfirmation.heading")}
      className="outline-none border-2 border-dashed border-border-strong bg-surface-raised px-3 py-2 text-xs text-fg"
      data-testid="provider-confirmation"
      data-status={item.status}
    >
      <p className="flex items-center gap-1.5 text-fg-subtle">
        <Icon name="chat" />
        {t("chat.providerConfirmation.heading")}
      </p>
      {open && <p className="mt-1">{t("chat.providerConfirmation.notRun")}</p>}
      <p className="mt-1 break-words text-sm font-medium">
        <bdi>{item.title}</bdi>
      </p>
      {item.detail !== null && <ProviderText text={item.detail} className="mt-1 text-fg-muted" />}
      {open ? (
        <>
          <div className="mt-2 flex flex-wrap gap-2">
            {item.options.map((option: ProviderConfirmationOptionDto) => (
              <Button
                key={option.id}
                ref={option.id === firstRejectId ? rejectRef : undefined}
                variant={option.kind === "reject" ? "secondary" : "ghost"}
                size="sm"
                className="max-w-full !whitespace-normal break-words"
                onPointerDown={(e) => {
                  answerPointer.current = e.pointerType;
                }}
                onKeyDown={() => {
                  answerPointer.current = "keyboard";
                }}
                onClick={() => onAnswer(item.key, option.id)}
              >
                <bdi>{option.label}</bdi>
              </Button>
            ))}
          </div>
        </>
      ) : (
        <p className="mt-2 break-words text-fg-muted" data-testid="provider-confirmation-result">
          {item.status === "cancelled" || !chosen ? (
            t("chat.providerConfirmation.cancelled")
          ) : (
            <ChosenLine label={chosen.label} />
          )}
        </p>
      )}
    </section>
  );
}

// The label sits inside <bdi> in the translated sentence; the sentence itself
// stays a plain text node on both sides.
const LABEL_MARKER = "\u0001";
function ChosenLine({ label }: { label: string }) {
  const { t } = useTranslation();
  const [before, ...rest] = t("chat.providerConfirmation.chosen", { label: LABEL_MARKER }).split(
    LABEL_MARKER,
  );
  return (
    <>
      {before}
      <bdi>{label}</bdi>
      {rest.join(LABEL_MARKER)}
    </>
  );
}
