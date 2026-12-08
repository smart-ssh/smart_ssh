import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import type { ProviderConfirmationOptionDto } from "../../api/types";
import type { ChatItem } from "./chatItem";
import { Button, Icon } from "../ui";
import { ProviderText } from "./ProviderText";

type CardItem = Extract<ChatItem, { type: "providerConfirmation" }>;

/** Issue #1641 (Spec 0006 §5b): a question the AI provider asks. Deliberately
 * unlike the command confirmation (own heading, neutral colours, an explicit
 * "nothing is run on the server" line): answering goes only to the provider.
 * Texts are untrusted and shown as plain text. A reject option gets the
 * initial focus; once answered or cancelled the card is read-only. */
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
  useEffect(() => {
    if (open) rejectRef.current?.focus();
    // Focus once, when the question appears.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const chosen = item.options.find((o) => o.id === item.chosenOptionId);
  return (
    <section
      aria-label={t("chat.providerConfirmation.heading")}
      className="border-2 border-dashed border-border-strong bg-surface-raised px-3 py-2 text-xs text-fg"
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
                onClick={() => onAnswer(item.requestId, option.id)}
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
