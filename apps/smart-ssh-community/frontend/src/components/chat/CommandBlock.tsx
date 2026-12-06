import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { loadCommandLayout } from "../../lib/commandLayoutCache";
import type { DisplayLineDto } from "../../api/types";
import { setCommandFormatted, useCommandFormatted } from "../../settings/commandLayoutSettings";
import { Button, Icon } from "../ui";

/** `;` hugs its command, the other operators stand apart: `echo a;` / `ls &&`. */
function lineText(line: DisplayLineDto): string {
  if (!line.operator) return line.text;
  return line.operator === ";" ? `${line.text};` : `${line.text} ${line.operator}`;
}

/** Characters of the original command that a selection inside the rendered
 * lines covers: the slice from the first to the last selected character,
 * taken from `command`. `null` when the selection touches no line (e.g. only
 * the `$` prompt) or a line cannot be located in the original. */
function selectedOriginal(
  command: string,
  lines: DisplayLineDto[],
  spans: HTMLElement[],
  range: Range,
): string | null {
  let from = Infinity;
  let to = -Infinity;
  let cursor = 0;
  for (const [i, line] of lines.entries()) {
    const span = spans[i];
    const at = command.indexOf(line.text, cursor);
    if (!span || at < 0) return null;
    cursor = at + line.text.length;
    if (!range.intersectsNode(span)) continue;
    const offsetIn = (container: Node, offset: number) => {
      const r = document.createRange();
      r.selectNodeContents(span);
      r.setEnd(container, offset);
      return r.toString().length;
    };
    const rendered = span.textContent?.length ?? 0;
    const startOff = span.contains(range.startContainer) ? offsetIn(range.startContainer, range.startOffset) : 0;
    const endOff = span.contains(range.endContainer) ? offsetIn(range.endContainer, range.endOffset) : rendered;
    const s = at + Math.min(startOff, line.text.length);
    let e = at + Math.min(endOff, line.text.length);
    if (endOff > line.text.length && line.operator) {
      // The selection reaches into the operator shown after the text.
      const rest = command.slice(cursor);
      const gap = rest.length - rest.trimStart().length;
      if (rest.startsWith(line.operator, gap)) e = cursor + gap + line.operator.length;
    }
    if (s >= e) continue;
    from = Math.min(from, s);
    to = Math.max(to, e);
  }
  return from < to ? command.slice(from, to) : null;
}

/** The command of an action card (Spec 0118): one command per line when the
 * core layout splits it, the original single line otherwise. Display only —
 * what is confirmed and executed is always the original text, which is also
 * what a copy puts on the clipboard: only the selected part, cut from it. */
export function CommandBlock({ command, struck }: { command: string; struck: boolean }) {
  const { t } = useTranslation();
  const formatted = useCommandFormatted();
  const [layout, setLayout] = useState<{ command: string; lines: DisplayLineDto[] | null } | null>(null);

  useEffect(() => {
    let current = true;
    void loadCommandLayout(command).then((lines) => {
      if (current) setLayout({ command, lines });
    });
    return () => {
      current = false;
    };
  }, [command]);

  const lines = layout?.command === command ? layout.lines : null;
  const multiLine = lines !== null;
  const showLines = multiLine && formatted;

  const codeRef = useRef<HTMLElement>(null);
  // Listens on the document so that a selection reaching beyond the block
  // (starting in the card header, ending after it) is handled too: the
  // text outside the block is kept, the part inside is cut from the original.
  // The latest layout is read through a ref so the listener is registered once.
  const copyState = useRef({ command, lines: showLines ? lines : null });
  const copyLines = showLines ? lines : null;
  // Layout effect: the ref is current as soon as the new lines are in the DOM.
  useLayoutEffect(() => {
    copyState.current = { command, lines: copyLines };
  }, [command, copyLines]);
  useEffect(() => {
    const onCopy = (e: ClipboardEvent) => {
      const { command, lines } = copyState.current;
      const code = codeRef.current;
      if (!lines) return;
      const selection = window.getSelection();
      if (!code || !e.clipboardData || !selection || selection.isCollapsed || selection.rangeCount === 0) return;
      const range = selection.getRangeAt(0);
      if (!range.intersectsNode(code)) return;
      // A selection across several blocks is left to the browser.
      const blocks = Array.from(document.querySelectorAll("[data-command-block]"));
      if (blocks.filter((b) => range.intersectsNode(b)).length !== 1) return;
      const spans = Array.from(code.querySelectorAll<HTMLElement>("[data-line]"));
      const inside = selectedOriginal(command, lines, spans, range);
      if (inside === null) return;
      let before = "";
      if (!code.contains(range.startContainer)) {
        const r = document.createRange();
        r.setStart(range.startContainer, range.startOffset);
        r.setEnd(code, 0);
        before = r.toString();
      }
      let after = "";
      if (!code.contains(range.endContainer)) {
        const r = document.createRange();
        r.setStart(code, code.childNodes.length);
        r.setEnd(range.endContainer, range.endOffset);
        after = r.toString();
      }
      e.clipboardData.setData("text/plain", before + inside + after);
      e.preventDefault();
    };
    document.addEventListener("copy", onCopy);
    return () => document.removeEventListener("copy", onCopy);
  }, []);

  const toggleLabel = formatted ? t("actionCard.showOriginal") : t("actionCard.showFormatted");

  return (
    <div className="flex items-start gap-2" data-command-block="">
      <code
        ref={codeRef}
        className={`min-w-0 flex-1 font-mono text-xs break-words whitespace-pre-wrap ${
          struck ? "text-fg-subtle line-through decoration-danger-strong/60" : "text-fg-soft"
        }`}
      >
        <span aria-hidden="true" className="select-none">$ </span>
        {showLines
          ? lines.map((line, i) => (
              // The layout is display-only and static per command, so the index is a stable key.
              // oxlint-disable-next-line react/no-array-index-key
              <span key={i} data-line="" className={i === 0 ? "" : "block"}>
                {lineText(line)}
              </span>
            ))
          : command}
      </code>
      {multiLine && (
        <Button
          variant="bare"
          onClick={() => setCommandFormatted(!formatted)}
          aria-label={toggleLabel}
          aria-pressed={formatted}
          title={toggleLabel}
          className="flex h-6 w-6 shrink-0 items-center justify-center text-fg-subtle hover:text-fg focus-ring-flush narrow:min-h-11 narrow:min-w-11"
        >
          <Icon name="split" />
        </Button>
      )}
    </div>
  );
}
