// Spec 0019, Abschnitt 4: Zuordnung ähnlicher entfernter/hinzugefügter Zeilen
// und Vergleich innerhalb einer Zeile (Wörter/Satzzeichen, in einem geänderten
// Wort zeichengenau). Reine Anzeigelogik; `textDiff.ts` ruft sie nach dem
// Zeilen-LCS auf. Bewusst ohne externes Paket (Spec 0019, Abschnitt 5): der
// LCS unten arbeitet auf Token-Arrays und ist derselbe für Wörter und Zeichen.

/** One piece of a changed line: `same` is in both versions, `removed` only in
 * the old line, `added` only in the new line. Concatenating `same` + `removed`
 * gives the old line, `same` + `added` the new one. */
export type DiffSegment = { kind: "same" | "removed" | "added"; text: string };

/** Minimum share of common non-whitespace characters (`2·common / (old + new)`)
 * for a removed and an added line to be shown as one changed line. */
export const SIMILARITY_THRESHOLD = 0.5;

/** Upper bound on the work of the in-line comparison: the sum of
 * `tokens(old) × tokens(new)` over all candidate pairs, which is exactly
 * `Σtokens(removed) × Σtokens(added)`. Above it no lines are paired at all. */
export const PAIRING_MAX_TOKEN_PRODUCT = 2_000_000;

/** Upper bound on the number of candidate pairs (`removed × added`); keeps the
 * sorted candidate list small for blocks with very many changed lines. */
export const PAIRING_MAX_CANDIDATES = 250_000;

/** A changed word longer than this is not refined to characters. */
const MAX_REFINE_CHARS = 200;

const TOKEN_RE = /\s+|[\p{L}\p{N}_]+|[^\s\p{L}\p{N}_]/gu;

/** Words, punctuation characters and whitespace runs of `line`, in order;
 * concatenated they give `line` again. */
export function tokenize(line: string): string[] {
  return line.match(TOKEN_RE) ?? [];
}

/** Index pairs `[i, j]` with `a[i] === b[j]` of a longest common subsequence,
 * in ascending order. Deterministic (prefers matching early). */
function lcsMatches(a: string[], b: string[]): Array<[number, number]> {
  const w = b.length + 1;
  const table = new Uint32Array((a.length + 1) * w);
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) {
      table[i * w + j] =
        a[i] === b[j]
          ? table[(i + 1) * w + j + 1] + 1
          : Math.max(table[(i + 1) * w + j], table[i * w + j + 1]);
    }
  }
  const matches: Array<[number, number]> = [];
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length) {
    if (a[i] === b[j]) {
      matches.push([i, j]);
      i++;
      j++;
    } else if (table[(i + 1) * w + j] >= table[i * w + j + 1]) {
      i++;
    } else {
      j++;
    }
  }
  return matches;
}

function pushSegment(out: DiffSegment[], kind: DiffSegment["kind"], text: string) {
  if (text.length === 0) return;
  const last = out[out.length - 1];
  if (last && last.kind === kind) last.text += text;
  else out.push({ kind, text });
}

/** Removed run before added run, so the old text reads first. */
function pushChange(out: DiffSegment[], removed: string, added: string) {
  pushSegment(out, "removed", removed);
  pushSegment(out, "added", added);
}

function isWord(token: string): boolean {
  return /^[\p{L}\p{N}_]+$/u.test(token);
}

/** Splits `oldLine` → `newLine` into [`DiffSegment`]s: word-level first, and a
 * word that was replaced by exactly one other word is refined to characters
 * (`80` → `8080` marks only the added `80`). */
export function diffInline(oldLine: string, newLine: string): DiffSegment[] {
  const a = tokenize(oldLine);
  const b = tokenize(newLine);
  const segments: DiffSegment[] = [];
  let i = 0;
  let j = 0;
  const flush = (iEnd: number, jEnd: number) => {
    const removedTokens = a.slice(i, iEnd);
    const addedTokens = b.slice(j, jEnd);
    if (
      removedTokens.length === 1 &&
      addedTokens.length === 1 &&
      isWord(removedTokens[0]) &&
      isWord(addedTokens[0]) &&
      removedTokens[0].length <= MAX_REFINE_CHARS &&
      addedTokens[0].length <= MAX_REFINE_CHARS
    ) {
      const ca = Array.from(removedTokens[0]);
      const cb = Array.from(addedTokens[0]);
      let ci = 0;
      let cj = 0;
      for (const [mi, mj] of [...lcsMatches(ca, cb), [ca.length, cb.length] as [number, number]]) {
        pushChange(segments, ca.slice(ci, mi).join(""), cb.slice(cj, mj).join(""));
        if (mi < ca.length) pushSegment(segments, "same", ca[mi]);
        ci = mi + 1;
        cj = mj + 1;
      }
    } else {
      pushChange(segments, removedTokens.join(""), addedTokens.join(""));
    }
    i = iEnd;
    j = jEnd;
  };
  for (const [mi, mj] of lcsMatches(a, b)) {
    flush(mi, mj);
    pushSegment(segments, "same", a[mi]);
    i = mi + 1;
    j = mj + 1;
  }
  flush(a.length, b.length);
  return segments;
}

function nonWhitespaceLength(s: string): number {
  return s.replace(/\s+/gu, "").length;
}

/** Share of common non-whitespace characters, `0..1`; whitespace does not
 * count so that a shared indentation never makes two different lines "similar". */
export function segmentsSimilarity(segments: DiffSegment[]): number {
  let same = 0;
  let total = 0;
  for (const s of segments) {
    const n = nonWhitespaceLength(s.text);
    if (s.kind === "same") {
      same += n;
      total += 2 * n;
    } else {
      total += n;
    }
  }
  return total === 0 ? 0 : (2 * same) / total;
}

export type PairItem = {
  text: string;
  /** Id of the block of changes (run of non-unchanged lines) the line is in. */
  block: number;
};

export type LinePair = {
  removed: number;
  added: number;
  segments: DiffSegment[];
  /** The pair is not in the same place: other block, or crossing another pair
   * of its block. */
  moved: boolean;
};

/** Pairs removed lines with the added line they most likely became, if their
 * similarity is at least [`SIMILARITY_THRESHOLD`]. Each line is in at most one
 * pair; the choice is greedy by similarity and fully deterministic. Returns no
 * pair at all when the work would exceed [`PAIRING_MAX_TOKEN_PRODUCT`] or
 * [`PAIRING_MAX_CANDIDATES`] — the caller then shows separate lines. */
export function pairSimilarLines(removed: PairItem[], added: PairItem[]): LinePair[] {
  if (removed.length === 0 || added.length === 0) return [];
  if (removed.length * added.length > PAIRING_MAX_CANDIDATES) return [];
  let removedTokens = 0;
  for (const r of removed) removedTokens += tokenize(r.text).length;
  let addedTokens = 0;
  for (const a of added) addedTokens += tokenize(a.text).length;
  if (removedTokens * addedTokens > PAIRING_MAX_TOKEN_PRODUCT) return [];

  const candidates: Array<LinePair & { sim: number; sameBlock: boolean }> = [];
  removed.forEach((r, ri) => {
    if (r.text.trim() === "") return;
    added.forEach((a, ai) => {
      // Identical text is never "changed": repeated copies cannot be told
      // apart, so they stay separate lines (completeness over compactness).
      if (a.text.trim() === "" || a.text === r.text) return;
      const segments = diffInline(r.text, a.text);
      const sim = segmentsSimilarity(segments);
      if (sim >= SIMILARITY_THRESHOLD) {
        candidates.push({
          removed: ri,
          added: ai,
          segments,
          moved: false,
          sim,
          sameBlock: r.block === a.block,
        });
      }
    });
  });
  candidates.sort(
    (x, y) =>
      y.sim - x.sim ||
      Number(y.sameBlock) - Number(x.sameBlock) ||
      x.removed - y.removed ||
      x.added - y.added,
  );

  const usedRemoved = new Set<number>();
  const usedAdded = new Set<number>();
  const pairs: LinePair[] = [];
  const sameBlockOf = new Map<LinePair, boolean>();
  for (const c of candidates) {
    if (usedRemoved.has(c.removed) || usedAdded.has(c.added)) continue;
    usedRemoved.add(c.removed);
    usedAdded.add(c.added);
    const pair: LinePair = {
      removed: c.removed,
      added: c.added,
      segments: c.segments,
      moved: !c.sameBlock,
    };
    sameBlockOf.set(pair, c.sameBlock);
    pairs.push(pair);
  }
  // Pairs of one block that cross each other changed their order: moved.
  for (const p of pairs) {
    if (!sameBlockOf.get(p)) continue;
    for (const q of pairs) {
      if (
        p !== q &&
        sameBlockOf.get(q) &&
        removed[p.removed].block === removed[q.removed].block &&
        (p.removed - q.removed) * (p.added - q.added) < 0
      ) {
        p.moved = true;
      }
    }
  }
  return pairs;
}
