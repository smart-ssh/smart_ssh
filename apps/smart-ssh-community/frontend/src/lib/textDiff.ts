// Spec 0019, Abschnitt 4: einfacher zeilenbasierter Diff für die
// Notiz-Änderungs-Vorschau — bewusst kein externes Paket (Notiztexte sind
// kurz, ein voller Text-Diff-Algorithmus wäre hier unnötige Komplexität).
// Ähnliche entfernte/hinzugefügte Zeilen und verschobene Zeilen ordnet
// `lineDiffPairing.ts` zu.
// Klassischer LCS-basierter Zeilen-Diff (dynamische Programmierung über die
// Zeilenzahl beider Texte) — für die hier realistische Textlänge (kurze
// Notizen, keine großen Dateien) unproblematisch in Laufzeit/Speicher.

import {
  type DiffSegment,
  type PairItem,
  pairSimilarLines,
} from "./lineDiffPairing";

export type { DiffSegment } from "./lineDiffPairing";

/** One entry of the diff, in the order of the new text (removed lines stand
 * where they were).
 *
 * - `unchanged`: in both texts; `lineNumber` is the number in `after`,
 *   `oldLineNumber` the one in `before`. With `moved` it stands at a different
 *   place than before.
 * - `added`: only in `after`; `lineNumber` is the number in `after`.
 * - `removed`: only in `before`; `lineNumber` is the number in `before`.
 * - `changed`: a removed and an added line shown as one; `text` is the new
 *   line, `oldText` the old one, `segments` the difference (concatenating
 *   `same` + `removed` gives `oldText`, `same` + `added` gives `text`),
 *   `lineNumber` the number in `after`, `oldLineNumber` the one in `before`.
 *   With `moved` the line also changed its place.
 *
 * From the entries before filtering, both texts can be rebuilt completely. */
export type DiffLine = {
  type: "unchanged" | "added" | "removed" | "changed";
  text: string;
  lineNumber: number;
  oldLineNumber?: number;
  oldText?: string;
  segments?: DiffSegment[];
  moved?: boolean;
};

/** Spec 0046, Fund 3: derselbe 256-KB-Cap wie der Lesepfad
 * (`orchestration::MAX_READ_FILE_BYTES`) — deckt den Fall ab, dass eine
 * Seite eine einzelne (oder sehr wenige) riesige Zeile(n) ist, wo
 * [`MAX_DIFF_LINE_PRODUCT`] allein (das an der Zeilen*anzahl* ansetzt)
 * nichts abfangen würde. */
export const MAX_DIFF_INPUT_BYTES = 256 * 1024;

/** Der Byte-Cap allein verhindert den in Spec 0046 §Fund 3 beschriebenen
 * Renderer-Freeze NICHT
 * — die LCS-DP-Tabelle in [`diffLines`] kostet O(Zeilenzahl(before) ×
 * Zeilenzahl(after)), nicht O(Bytes). Ein 250-KB-Inhalt aus lauter
 * kurzen Zeilen (z. B. 5 Byte/Zeile ⇒ ~50.000 Zeilen je Seite) bleibt
 * unter dem Byte-Cap, erzeugt aber eine ~2,5-Milliarden-Zellen-Tabelle
 * (OOM/Freeze). Deshalb zusätzlich ein
 * Zeilenanzahl-*Produkt*-Cap, der direkt an der tatsächlichen
 * DP-Tabellengröße ansetzt: 2000×2000 Zeilen (4 Mio. Zellen) ist für jede
 * realistische Notiz/Datei-Vorschau großzügig, aber weit unter jeder
 * spürbaren Verzögerung. */
export const MAX_DIFF_LINE_PRODUCT = 4_000_000;

function countLines(s: string): number {
  return s.length === 0 ? 0 : s.split("\n").length;
}

/** `true`, wenn `before`/`after` den Diff-Cap überschreiten — entweder weil
 * eine Seite allein schon über [`MAX_DIFF_INPUT_BYTES`] liegt (Byte-Länge,
 * UTF-8, nicht JS-String-Länge, damit dieselbe Grenze wie am Lesepfad
 * gilt) ODER weil das Produkt ihrer Zeilenzahlen über
 * [`MAX_DIFF_LINE_PRODUCT`] liegt (die eigentliche Kostengröße der
 * LCS-Berechnung in [`diffLines`]; Begründung bei [`MAX_DIFF_LINE_PRODUCT`]). */
export function isDiffTooLargeToCompute(before: string, after: string): boolean {
  const byteLength = (s: string) => new TextEncoder().encode(s).length;
  if (byteLength(before) > MAX_DIFF_INPUT_BYTES || byteLength(after) > MAX_DIFF_INPUT_BYTES) {
    return true;
  }
  return countLines(before) * countLines(after) > MAX_DIFF_LINE_PRODUCT;
}

/** Thrown by [`diffLines`] when `before`/`after` exceed
 * [`MAX_DIFF_LINE_PRODUCT`]. */
export class DiffTooLargeError extends Error {
  constructor() {
    super("diff input exceeds MAX_DIFF_LINE_PRODUCT");
    this.name = "DiffTooLargeError";
  }
}

/** Line-based diff (LCS) from `before` to `after`. Throws
 * [`DiffTooLargeError`] above [`MAX_DIFF_LINE_PRODUCT`] instead of allocating
 * a possibly huge DP table — a defence inside this function itself, not only
 * in the `isDiffTooLargeToCompute` check that `NoteDiffPreview` runs before
 * `shortNoteDiff`, so no future
 * caller can bypass it. Normally unreachable, because the caller checks
 * `isDiffTooLargeToCompute` first and both use the same constant. */
export function diffLines(before: string, after: string): DiffLine[] {
  const a = before.length === 0 ? [] : before.split("\n");
  const b = after.length === 0 ? [] : after.split("\n");

  if (a.length * b.length > MAX_DIFF_LINE_PRODUCT) {
    throw new DiffTooLargeError();
  }

  // lcs[i][j] = Länge der längsten gemeinsamen Teilfolge von a[i..]/b[j..].
  const lcs: number[][] = Array.from({ length: a.length + 1 }, () =>
    new Array<number>(b.length + 1).fill(0),
  );
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) {
      lcs[i][j] =
        a[i] === b[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
    }
  }

  // Edit script: `i`/`j` are 0-based indices into `a`/`b`; `block` numbers the
  // runs of consecutive changes.
  type Op = { type: "unchanged" | "removed" | "added"; i: number; j: number; block: number };
  const ops: Op[] = [];
  let block = 0;
  let inBlock = false;
  const push = (type: Op["type"], oi: number, oj: number) => {
    if (type === "unchanged") {
      inBlock = false;
    } else if (!inBlock) {
      inBlock = true;
      block++;
    }
    ops.push({ type, i: oi, j: oj, block });
  };
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length) {
    if (a[i] === b[j]) {
      push("unchanged", i++, j++);
    } else if (lcs[i + 1][j] >= lcs[i][j + 1]) {
      push("removed", i++, -1);
    } else {
      push("added", -1, j++);
    }
  }
  while (i < a.length) push("removed", i++, -1);
  while (j < b.length) push("added", -1, j++);

  const removedOps = ops.filter((o) => o.type === "removed");
  const addedOps = ops.filter((o) => o.type === "added");

  // `partner[j]` = the removed line (index in `a`) that the added line `j`
  // stands for; the removed line then no longer appears on its own.
  const partner = new Map<number, { i: number; segments?: DiffSegment[]; moved: boolean }>();
  const consumed = new Set<number>();

  // A non-blank line that exists exactly once in each text and only moved is
  // one moved line. Blank and repeated lines are never matched this way, so
  // the result does not depend on which copy is "the" moved one.
  const countIn = (lines: string[]) => {
    const counts = new Map<string, number>();
    for (const line of lines) counts.set(line, (counts.get(line) ?? 0) + 1);
    return counts;
  };
  const countA = countIn(a);
  const countB = countIn(b);
  const removedByText = new Map<string, number>();
  for (const o of removedOps) removedByText.set(a[o.i], o.i);
  for (const o of addedOps) {
    const text = b[o.j];
    const from = removedByText.get(text);
    if (
      from !== undefined &&
      text.trim() !== "" &&
      countA.get(text) === 1 &&
      countB.get(text) === 1
    ) {
      partner.set(o.j, { i: from, moved: true });
      consumed.add(from);
    }
  }

  // Similar lines of what is left are one changed line.
  const removedLeft = removedOps.filter((o) => !consumed.has(o.i));
  const addedLeft = addedOps.filter((o) => !partner.has(o.j));
  const toItem = (o: Op, lines: string[], at: number): PairItem => ({
    text: lines[at],
    block: o.block,
  });
  const pairs = pairSimilarLines(
    removedLeft.map((o) => toItem(o, a, o.i)),
    addedLeft.map((o) => toItem(o, b, o.j)),
  );
  for (const p of pairs) {
    const from = removedLeft[p.removed].i;
    partner.set(addedLeft[p.added].j, { i: from, segments: p.segments, moved: p.moved });
    consumed.add(from);
  }

  const result: DiffLine[] = [];
  for (const op of ops) {
    if (op.type === "unchanged") {
      result.push({ type: "unchanged", text: a[op.i], lineNumber: op.j + 1, oldLineNumber: op.i + 1 });
    } else if (op.type === "removed") {
      if (!consumed.has(op.i)) result.push({ type: "removed", text: a[op.i], lineNumber: op.i + 1 });
    } else {
      const from = partner.get(op.j);
      if (!from) {
        result.push({ type: "added", text: b[op.j], lineNumber: op.j + 1 });
      } else if (from.segments) {
        result.push({
          type: "changed",
          text: b[op.j],
          oldText: a[from.i],
          lineNumber: op.j + 1,
          oldLineNumber: from.i + 1,
          segments: from.segments,
          ...(from.moved ? { moved: true } : {}),
        });
      } else {
        result.push({
          type: "unchanged",
          text: b[op.j],
          lineNumber: op.j + 1,
          oldLineNumber: from.i + 1,
          moved: true,
        });
      }
    }
  }
  return result;
}

/** Nur die tatsächlich geänderten Zeilen (Spec 0019, Abschnitt 4: "kurz" —
 * unveränderte Zeilen werden weggelassen, nicht der gesamte bestehende Text
 * erneut gezeigt; eine verschobene Zeile bleibt, sie hat sich geändert). `null`/leeres `before` (neue Notiz, keine Zielauflösung)
 * liefert den gesamten neuen Text als "added". */
export function shortNoteDiff(before: string | null, after: string): DiffLine[] {
  return diffLines(before ?? "", after).filter((line) => line.type !== "unchanged" || line.moved === true);
}
