import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../ui";

/** Longer provider text is collapsed to this many characters. */
export const PROVIDER_TEXT_COLLAPSED_CHARS = 240;

/** Issue #1641: untrusted text of an AI provider. Rendered only as a React
 * text node inside `<bdi>` (so bidi controls cannot reorder the app's own
 * text; no markdown, no HTML, no links) and collapsed when long. The backend already
 * removed bidi formatting characters and turned U+2028/U+2029 into line breaks
 * (Spec 0006 §5b); `<bdi>` is the second layer. */
export function ProviderText({ text, className = "" }: { text: string; className?: string }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  // Cut on code points, never inside a surrogate pair.
  const chars = Array.from(text);
  const long = chars.length > PROVIDER_TEXT_COLLAPSED_CHARS;
  const shown =
    long && !expanded ? `${chars.slice(0, PROVIDER_TEXT_COLLAPSED_CHARS).join("")}…` : text;
  return (
    <div className={className}>
      <p className="whitespace-pre-wrap break-words">
        <bdi>{shown}</bdi>
      </p>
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
