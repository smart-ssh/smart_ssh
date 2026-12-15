import { useTranslation } from "react-i18next";
import { Icon } from "./ui";
import { formatBytes } from "../lib/format";
import { type DiffLine, isDiffTooLargeToCompute, shortNoteDiff } from "../lib/textDiff";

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

  // Spec 0046, Fund 3: über dem Cap keinen O(n·m)-Zeilen-Diff berechnen
  // (Confirm-Dialog-Renderer-Einfrierer bei großen Dateien, s.
  // `isDiffTooLargeToCompute`-Doc-Kommentar) — Hinweis + Größenangabe statt
  // Diff, analog zum Binärdatei-Fall (`BinaryFileChangeHint`). Der
  // Schreibvorgang selbst ist davon unberührt, nur diese Vorschau ist
  // gekürzt.
  if (isDiffTooLargeToCompute(before, newContent)) {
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

  const lines = shortNoteDiff(previousContent, newContent);

  if (lines.length === 0) {
    return <p className="text-xs text-fg-subtle">{t("confirmDialog.noContentChange")}</p>;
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

const MARKER = { added: "+ ", removed: "− ", changed: "~ ", unchanged: "↕ " } as const;

/** One entry of the diff. The kind is readable without colour: a marker
 * character, `<ins>`/`<del>` for the changed parts and a hidden label for
 * screen readers; moved lines also carry a visible "moved" badge. All text is
 * rendered as React text nodes. */
function DiffRow({ line }: { line: DiffLine }) {
  const { t } = useTranslation();
  const moved = line.moved === true;
  const kindLabel =
    line.type === "unchanged" ? "" : t(`noteDiff.${line.type}`);
  const movedLabel = t("noteDiff.movedFromTo", {
    from: line.oldLineNumber,
    to: line.lineNumber,
  });
  return (
    <div className={`flex ${ROW_COLOR[line.type]}`}>
      <span className="mr-2 w-12 shrink-0 select-none text-right opacity-50">
        {moved ? `${line.oldLineNumber}→${line.lineNumber}` : line.lineNumber}
      </span>
      <span aria-hidden="true" className="select-none opacity-70">
        {MARKER[line.type]}
      </span>
      <span className="sr-only">{[kindLabel, moved ? movedLabel : ""].filter(Boolean).join(", ")}: </span>
      <span className="min-w-0 whitespace-pre-wrap break-words [overflow-wrap:anywhere]">
        {line.type === "changed" && line.segments ? (
          line.segments.map((seg, k) =>
            seg.kind === "same" ? (
              <span key={k}>{seg.text}</span>
            ) : seg.kind === "removed" ? (
              <del
                key={k}
                className="bg-danger-subtle text-danger-fg line-through decoration-danger-strong/60"
              >
                {seg.text}
              </del>
            ) : (
              <ins key={k} className="bg-success-subtle text-success-fg no-underline">
                {seg.text}
              </ins>
            ),
          )
        ) : (
          line.text || " "
        )}
      </span>
      {moved && (
        <span
          title={movedLabel}
          className="ml-2 shrink-0 select-none border border-border px-1 text-fg-subtle"
        >
          {t("noteDiff.moved")}
        </span>
      )}
    </div>
  );
}
