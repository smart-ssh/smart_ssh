import { useMemo, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { Badge, Icon } from "./ui";
import { formatBytes } from "../lib/format";
import {
  type DiffLine,
  isDiffTooLargeToCompute,
  shortNoteDiff,
} from "../lib/textDiff";

/**
 * Spec 0019, Abschnitt 4: kurze Änderungs-Vorschau für einen
 * `ProposeNoteUpdate`-Vorschlag — nur die tatsächlich geänderten Zeilen
 * (hinzugefügt grün, entfernt rot/durchgestrichen, in einer geänderten
 * Zeile nur die geänderten Teile, verschobene Zeilen mit Marke), nicht der
 * volle bestehende Notiztext. Gemeinsam genutzt von `ChatPanel` (In-Chat-
 * Vorschlag) und `NoteSuggestionToast` (Disconnect-Vorschlag, Spec 0010) —
 * beide sollen dieselbe Darstellung zeigen.
 */
export function NoteDiffPreview({
  previousContent,
  newContent,
}: {
  previousContent: string | null;
  newContent: string;
}) {
  const { t } = useTranslation();
  const before = previousContent ?? "";
  const tooLarge = isDiffTooLargeToCompute(before, newContent);
  // Computed once per content: the pairing is the costly part of a render.
  const lines = useMemo(
    () => (tooLarge ? [] : shortNoteDiff(previousContent, newContent)),
    [tooLarge, previousContent, newContent],
  );

  // Spec 0046, Fund 3: über dem Cap keinen O(n·m)-Zeilen-Diff berechnen
  // (Confirm-Dialog-Renderer-Einfrierer bei großen Dateien, s.
  // `isDiffTooLargeToCompute`-Doc-Kommentar) — Hinweis + Größenangabe statt
  // Diff, analog zum Binärdatei-Fall (`BinaryFileChangeHint`). Der
  // Schreibvorgang selbst ist davon unberührt, nur diese Vorschau ist
  // gekürzt.
  if (tooLarge) {
    const byteLength = (s: string) => new TextEncoder().encode(s).length;
    return (
      <p className="border border-border bg-surface-sunken px-2 py-1.5 text-xs text-fg-subtle">
        <Icon name="warn" className="mr-1 inline align-text-bottom" />
        {t("confirmDialog.diffTooLargeHint", {
          oldSize: formatBytes(byteLength(before)),
          newSize: formatBytes(byteLength(newContent)),
        })}
      </p>
    );
  }

  if (lines.length === 0) {
    return (
      <p className="text-xs text-fg-subtle">
        {t("confirmDialog.noContentChange")}
      </p>
    );
  }

  return (
    <div className="space-y-0.5 border border-border bg-surface-sunken px-2 py-1.5 font-mono text-xs">
      {lines.map((line, i) => (
        <DiffRow key={i} line={line} />
      ))}
    </div>
  );
}

const ROW_COLOR = {
  added: "text-success-fg",
  removed: "text-danger-fg line-through decoration-danger-strong/60",
  changed: "text-fg",
  unchanged: "text-fg",
} as const;

const MARKER = {
  added: "+ ",
  removed: "− ",
  changed: "~ ",
  unchanged: "↕ ",
} as const;

/** Characters that render as nothing or break the line: control and format
 * characters (zero-width, bidi, BOM), default-ignorable ones (fillers,
 * variation selectors), unassigned, private-use and surrogate code points, and
 * line/paragraph separators. A tab is the exception (it shows as space). */
const INVISIBLE_RE =
  /[\p{Cc}\p{Cf}\p{Cn}\p{Co}\p{Cs}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/gu;

/** At most this many boxes per piece; the rest is summarised in one box, so a
 * long alternating run within the size cap cannot create an element per
 * character. */
const MAX_INVISIBLE_BOXES = 50;

type TFn = TFunction<"common">;

function invisibleLabel(ch: string): string {
  return ch === "\r"
    ? "CR"
    : `U+${ch.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}`;
}

/** One boxed escape. The visible text is hidden from assistive technology and
 * replaced by a spoken name that typed text cannot produce, so a real control
 * character never reads like the same escape text typed literally. A run of
 * the same character is one box with a count. */
function InvisibleBox({
  label,
  times,
  summary,
  t,
}: {
  label: string;
  times: number;
  summary?: boolean;
  t: TFn;
}) {
  const spoken = summary
    ? t("noteDiff.invisibleMore", { times })
    : times > 1
      ? t("noteDiff.invisibleCharRun", { label, times })
      : t("noteDiff.invisibleChar", { label });
  return (
    <span
      data-invisible={summary ? "more" : label}
      className="mx-px border border-current px-0.5 text-[0.85em] font-semibold"
    >
      <span aria-hidden="true">
        {summary ? `‹+${times}›` : `‹${label}›${times > 1 ? `×${times}` : ""}`}
      </span>
      <span className="sr-only">{spoken}</span>
    </span>
  );
}

/** Shows invisible characters of a changed text as a boxed, labelled
 * escape (text `‹CR›` / `‹U+200B›`), so a change in them is never an empty
 * highlight and never looks like the same text typed literally. A run of one
 * character is a single box with a count. A piece that starts with a combining
 * mark gets a leading `◌`, so the mark has a base to sit on. A tab stays as it
 * is; a line never contains `\n`. */
function showInvisible(text: string, t: TFn): ReactNode {
  // A combining mark with no base in the piece would render as an empty
  // highlight; the dotted circle gives it something to sit on.
  const base = /^\p{M}/u.test(text) ? "◌" : "";
  const out: ReactNode[] = [];
  let last = 0;
  let boxes = 0;
  let more = 0;
  const matches = [...text.matchAll(INVISIBLE_RE)].filter((m) => m[0] !== "\t");
  for (let i = 0; i < matches.length; ) {
    const ch = matches[i][0];
    const idx = matches[i].index!;
    let end = idx + ch.length;
    let j = i + 1;
    while (
      j < matches.length &&
      matches[j][0] === ch &&
      matches[j].index === end
    ) {
      end += ch.length;
      j++;
    }
    const times = j - i;
    if (boxes < MAX_INVISIBLE_BOXES) {
      if (idx > last) out.push(text.slice(last, idx));
      out.push(
        <InvisibleBox key={idx} label={invisibleLabel(ch)} times={times} t={t} />,
      );
      boxes++;
    } else {
      // Over the cap: keep the visible text, count what is left out.
      if (idx > last) out.push(text.slice(last, idx));
      more += times;
    }
    last = end;
    i = j;
  }
  if (last < text.length) out.push(text.slice(last));
  if (more > 0) {
    out.push(<InvisibleBox key="more" label="" times={more} summary t={t} />);
  }
  return (
    <>
      {base}
      {out}
    </>
  );
}

/** Keeps the reading direction of one piece from leaking into its neighbours. */
const ISOLATE = "[unicode-bidi:isolate]";

/** One entry of the diff. The kind is readable without colour: a marker
 * character, `<ins>`/`<del>` for the changed parts (underlined / struck
 * through) and a hidden label for screen readers; moved lines also carry a
 * visible "moved" badge with both line numbers. Line text is rendered as React
 * text nodes, never as HTML. */
function DiffRow({ line }: { line: DiffLine }) {
  const { t } = useTranslation();
  const moved = line.moved === true;
  const kindLabel = line.type === "unchanged" ? "" : t(`noteDiff.${line.type}`);
  const movedLabel = t("noteDiff.movedFromTo", {
    from: line.oldLineNumber,
    to: line.lineNumber,
  });
  return (
    <div className={`flex ${ROW_COLOR[line.type]}`}>
      <span className="mr-2 w-8 shrink-0 select-none text-right opacity-50">
        {line.lineNumber}
      </span>
      <span aria-hidden="true" className="select-none opacity-70">
        {MARKER[line.type]}
      </span>
      <span className="sr-only">
        {[kindLabel, moved ? movedLabel : ""].filter(Boolean).join(", ")}:{" "}
      </span>
      <span className="min-w-0 whitespace-pre-wrap break-words [overflow-wrap:anywhere]">
        {line.type === "changed" && line.segments ? (
          line.segments.map((seg, k) =>
            seg.kind === "same" ? (
              <span key={k} className={ISOLATE}>
                {seg.text}
              </span>
            ) : seg.kind === "removed" ? (
              <del
                key={k}
                className={`${ISOLATE} bg-danger-subtle text-danger-fg line-through decoration-danger-strong/60`}
              >
                <span className="sr-only">{t("noteDiff.removedPart")}: </span>
                {showInvisible(seg.text, t)}
              </del>
            ) : (
              <ins
                key={k}
                className={`${ISOLATE} bg-success-subtle text-success-fg underline decoration-success-strong/60`}
              >
                <span className="sr-only">{t("noteDiff.addedPart")}: </span>
                {showInvisible(seg.text, t)}
              </ins>
            ),
          )
        ) : (
          <span className={ISOLATE}>
            {line.text === "" ? " " : showInvisible(line.text, t)}
          </span>
        )}
      </span>
      {moved && (
        <span
          aria-hidden="true"
          title={movedLabel}
          className="ml-2 shrink-0 select-none"
        >
          <Badge>
            {t("noteDiff.moved")} {line.oldLineNumber}→{line.lineNumber}
          </Badge>
        </span>
      )}
    </div>
  );
}
