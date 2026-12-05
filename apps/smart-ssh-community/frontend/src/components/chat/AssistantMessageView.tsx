import { TakeIntoNoteButton } from "./ActionCard";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import type { DocumentFormat } from "../../api/types";
import { Button, Icon } from "../ui";
import { MARKDOWN_COMPONENTS } from "./DocumentCard";

/** An assistant reply as Markdown, with a hover action bar (take into note,
 * export) and, for a reply cut off by the length limit, a permanent notice with
 * a "Continue" button (Spec 0065, part 2).
 *
 * Spec 0055, part 2: the action bar fades in on hover or keyboard focus
 * (`focus-within`) instead of being permanently visible. It is deliberately
 * never removed for short replies: a short reply can still be worth a note, and
 * removing the bar from the DOM would make it unreachable, also by keyboard. */
export function AssistantMessageView({
  text,
  onExport,
  sessionId,
  truncated,
  onContinue,
}: {
  text: string;
  onExport: (contentMarkdown: string, title: string, format: DocumentFormat) => Promise<void>;
  sessionId: string;
  /** Spec 0065, Teil 2 — s. `ChatItem`s `truncated`-Feld-Kommentar. */
  truncated: boolean;
  onContinue: () => void;
}) {
  const { t } = useTranslation();
  const [exporting, setExporting] = useState<DocumentFormat | null>(null);
  const [savedFormat, setSavedFormat] = useState<DocumentFormat | null>(null);
  const [noteState, setNoteState] = useState<"idle" | "sending" | "error">("idle");

  const handleExportClick = async (format: DocumentFormat) => {
    setExporting(format);
    try {
      const firstLine =
        text
          .trim()
          .split("\n")[0]
          .replace(/^[#\s*-]+/, "")
          .slice(0, 40) || t("chat.exportDefaultTitle");
      await onExport(text, firstLine, format);
      setSavedFormat(format);
    } finally {
      setExporting(null);
    }
  };

  // A mouse click on a `<Button variant="bare">` does not focus it in WKWebView
  // (macOS/Tauri), so `focus-within` would not keep the bar visible. Without
  // this flag the bar, including a failed note attempt's error, would vanish
  // as soon as the pointer leaves. Force it visible while an action runs,
  // failed or shows its success confirmation.
  const forceVisible = exporting !== null || savedFormat !== null || noteState !== "idle";

  return (
    <div className="group max-w-[85%] narrow:max-w-[95%] min-w-0 space-y-2 text-sm text-fg-soft">
      <div className="prose prose-sm prose-invert max-w-none prose-pre:bg-surface-sunken prose-p:text-fg-soft prose-headings:text-fg prose-strong:text-fg prose-code:bg-surface-raised prose-p:my-1 prose-ul:my-1 prose-ol:my-1 prose-headings:my-1.5">
        <ReactMarkdown remarkPlugins={[remarkGfm]} components={MARKDOWN_COMPONENTS}>{text}</ReactMarkdown>
      </div>
      {/* Spec 0080, A3: no export/note bar for an empty text (e.g. a truncated
       * reply without any text, created by `onChatResponseTruncated`): there is
       * nothing to export. Unlike a minimum-length rule, this is about empty,
       * not short. */}
      {text.trim().length > 0 && (
        <div
          className={`flex flex-wrap items-center gap-2 border-t border-border/60 pt-2 text-xs transition-opacity duration-150 group-hover:opacity-100 focus-within:opacity-100 ${
            forceVisible ? "opacity-100" : "opacity-0"
          }`}
        >
          <TakeIntoNoteButton sessionId={sessionId} content={text} onStateChange={setNoteState} />
          <span className="text-fg-subtle">Export:</span>
          <Button
            size="sm"
            disabled={exporting !== null}
            onClick={() => handleExportClick("markdown")}
          >
            {exporting === "markdown" ? t("common.saving") : <><Icon name="file-text" className="mr-1 inline align-text-bottom" />{t("chat.exportAsMarkdown")}</>}
          </Button>
          {savedFormat && <span className="text-xs text-success-fg"><Icon name="check" className="mr-1 inline align-text-bottom" /> {t("chat.exportedAsMarkdown")}</span>}
        </div>
      )}
      {truncated ? (
        // Spec 0065, Teil 2: always visible, not part of the hover bar above: it
        // explains why the reply ends incomplete. A UI element driven by the
        // `truncated` flag, not part of `text`, so the model cannot forge it.
        <div className="flex flex-wrap items-center gap-2 border-t border-warning-border-strong/40 pt-2 text-xs text-warning-fg-soft">
          <span><Icon name="scissors" className="mr-1 inline align-text-bottom" /> {t("chat.responseTruncated")}</span>
          <Button size="sm" onClick={onContinue}>
            {t("chat.continue")}
          </Button>
        </div>
      ) : null}
    </div>
  );
}

