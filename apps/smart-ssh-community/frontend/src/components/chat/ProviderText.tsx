import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../ui";

/** Longer provider text is collapsed to this many characters. */
export const PROVIDER_TEXT_COLLAPSED_CHARS = 240;

/** Issue #1641: untrusted text of an AI provider. Rendered only as a React
 * text node (no markdown, no HTML, no links) and collapsed when long. */
export function ProviderText({ text, className = "" }: { text: string; className?: string }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const long = text.length > PROVIDER_TEXT_COLLAPSED_CHARS;
  const shown = long && !expanded ? `${text.slice(0, PROVIDER_TEXT_COLLAPSED_CHARS)}…` : text;
  return (
    <div className={className}>
      <p className="whitespace-pre-wrap break-words">{shown}</p>
      {long && (
        <Button
          variant="ghost"
          size="sm"
          aria-expanded={expanded}
          onClick={() => setExpanded((v) => !v)}
        >
          {expanded ? t("chat.providerText.showLess") : t("chat.providerText.showMore")}
        </Button>
      )}
    </div>
  );
}
