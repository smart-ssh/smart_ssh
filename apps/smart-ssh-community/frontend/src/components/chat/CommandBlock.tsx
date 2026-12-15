import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { loadCommandLayout } from "../../lib/commandLayoutCache";
import type { DisplayLineDto } from "../../api/types";
import { setCommandFormatted, useCommandFormatted } from "../../settings/commandLayoutSettings";
import { Button, Icon } from "../ui";
import { registerFormattedBlock } from "./commandCopy";
import { CommandText } from "./CommandText";

/** `;` hugs its command, the other operators stand apart: `echo a;` / `ls &&`. */
function lineText(line: DisplayLineDto): string {
  if (!line.operator) return line.text;
  return line.operator === ";" ? `${line.text};` : `${line.text} ${line.operator}`;
}

/** The command of an action card (Spec 0118): one command per line when the
 * core layout splits it, the original single line otherwise. Display only —
 * what is confirmed and executed is always the original text, which is also
 * what a copy puts on the clipboard: only the selected part, cut from it
 * (see `commandCopy.ts`, which also handles selections across several blocks).
 * Hidden characters show as escapes in both views (`CommandText`). */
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

  const blockRef = useRef<HTMLDivElement>(null);
  // Only a block that is currently shown as lines takes over the copy; every
  // other block (no layout, original view) is left to the browser's own copy.
  const copyLines = showLines ? lines : null;
  // A layout effect, so the copy handling exists in the same commit as the
  // lines it serves: a passive effect leaves a gap in which the lines are
  // visible but a copy still falls back to the browser's formatted text.
  useLayoutEffect(() => {
    if (!copyLines || !blockRef.current) return;
    return registerFormattedBlock(blockRef.current, { command, lines: copyLines });
  }, [command, copyLines]);

  const toggleLabel = formatted ? t("actionCard.showOriginal") : t("actionCard.showFormatted");

  return (
    <div ref={blockRef} className="flex items-start gap-2" data-command-block="">
      <code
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
                <CommandText text={lineText(line)} />
              </span>
            ))
          : <CommandText text={command} />}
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
