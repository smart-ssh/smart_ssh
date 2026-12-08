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

/** The composer textarea of the chat panel that holds this card. */
function findComposer(from: HTMLElement): HTMLElement | null {
  for (let node = from.parentElement; node !== null; node = node.parentElement) {
    const found = node.querySelector<HTMLElement>("textarea[data-chat-composer]");
    if (found) return found;
  }
  return null;
}

type CardItem = Extract<ChatItem, { type: "providerConfirmation" }>;

/** Issue #1641 (Spec 0006 §5b): a question the AI provider asks. Deliberately
 * unlike the command confirmation (own heading, neutral colours, an explicit
 * "nothing is run on the server" line): answering goes only to the provider.
 * Texts are untrusted and shown as plain text. A reject option gets the
 * initial focus unless a text field has it; after an answer focus moves to the
 * composer (or the card); once answered or cancelled the card is read-only. */
export function ProviderConfirmationCard({
  item,
  onAnswer,
}: {
  item: CardItem;
  onAnswer: (requestId: string, optionId: string) => void;
}) {
  const { t } = useTranslation();
  const open = item.status === "open";
  const rejectRef = useRef<HTMLButtonElement>(null);
  const firstRejectId = item.options.find((o) => o.kind === "reject")?.id;
  const sectionRef = useRef<HTMLElement>(null);
  // The element this card moved focus to after an answer; a reopened card
  // treats focus still resting there as "idle", not as the user typing.
  const movedFocusTo = useRef<Element | null>(null);
  const wasOpen = useRef(false);
  useEffect(() => {
    const section = sectionRef.current;
    if (open) {
      const active = document.activeElement;
      if (active === null || !isTextField(active) || active === movedFocusTo.current) {
        rejectRef.current?.focus();
      }
      movedFocusTo.current = null;
    } else if (wasOpen.current && section !== null) {
      const active = document.activeElement;
      if (active === null || active === document.body || section.contains(active)) {
        const composer = findComposer(section);
        const target = composer ?? section;
        target.focus();
        movedFocusTo.current = target;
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
      className="border-2 border-dashed border-border-strong bg-surface-raised px-3 py-2 text-xs text-fg"
      data-testid="provider-confirmation"
      data-status={item.status}
    >
      <p className="flex items-center gap-1.5 text-fg-subtle">
        <Icon name="chat" />
        {t("chat.providerConfirmation.heading")}
      </p>
      <p className="mt-1 break-words text-sm font-medium">{item.title}</p>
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
                onClick={() => onAnswer(item.requestId, option.id)}
              >
                {option.label}
              </Button>
            ))}
          </div>
          <p className="mt-2 text-fg-subtle">{t("chat.providerConfirmation.notRun")}</p>
        </>
      ) : (
        <p className="mt-2 break-words text-fg-muted" data-testid="provider-confirmation-result">
          {item.status === "cancelled" || !chosen
            ? t("chat.providerConfirmation.cancelled")
            : t("chat.providerConfirmation.chosen", { label: chosen.label })}
        </p>
      )}
    </section>
  );
}
