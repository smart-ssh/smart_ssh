// Spec 0019, Abschnitt 4: Zuordnung verschobener und ähnlicher entfernter/
// hinzugefügter Zeilen und Vergleich innerhalb einer Zeile (Wörter/Satzzeichen,
// in einem geänderten Wort zeichengenau). Reine Anzeigelogik; `textDiff.ts`
// ruft sie nach dem Zeilen-LCS auf. Bewusst ohne externes Paket: der LCS unten
// arbeitet auf Token-Arrays und ist derselbe für Wörter und Zeichen. Grenzen
// der Rechenmenge: Spec 0019, Abschnitt 5.

/** One piece of a changed line: `same` is in both versions, `removed` only in
 * the old line, `added` only in the new line. Concatenating `same` + `removed`
 * gives the old line, `same` + `added` the new one. */
export type DiffSegment = { kind: "same" | "removed" | "added"; text: string };

/** Minimum share of common non-whitespace characters (`2·common / (old + new)`)
 * for a removed and an added line to be shown as one changed line. */
export const SIMILARITY_THRESHOLD = 0.5;

/** Upper bound on the work of deciding which lines are similar: the sum of
 * `tokens(old) × tokens(new)` over all candidate pairs, which is exactly
 * `Σtokens(removed) × Σtokens(added)`. Above it no lines are paired at all. */
export const PAIRING_MAX_TOKEN_PRODUCT = 2_000_000;

/** Upper bound on the number of candidate pairs (`removed × added`); keeps the
 * sorted candidate list small for blocks with very many changed lines. */
export const PAIRING_MAX_CANDIDATES = 250_000;

/** Upper bound on the character-level refinement of all chosen pairs
 * together (sum of `chars(old word) × chars(new word)`). Once it is used up,
 * further replaced words are shown as a whole removed and added word. */
export const REFINE_MAX_CHAR_PRODUCT = 2_000_000;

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
 * (`80` → `8080` marks only the added `80`). Each refinement is charged to
 * `refineBudget.left` (by default a fresh [`REFINE_MAX_CHAR_PRODUCT`]); without
 * budget left the word is not refined. */
export function diffInline(
  oldLine: string,
  newLine: string,
  refineBudget: { left: number } = { left: REFINE_MAX_CHAR_PRODUCT },
): DiffSegment[] {
  return diffTokens(tokenize(oldLine), tokenize(newLine), refineBudget);
}

/** Word-level segments only, no character refinement. */
function wordDiff(a: string[], b: string[]): DiffSegment[] {
  return diffTokens(a, b, undefined);
}

function diffTokens(
  a: string[],
  b: string[],
  refineBudget: { left: number } | undefined,
): DiffSegment[] {
  const segments: DiffSegment[] = [];
  let i = 0;
  let j = 0;
  const flush = (iEnd: number, jEnd: number) => {
    const removedTokens = a.slice(i, iEnd);
    const addedTokens = b.slice(j, jEnd);
    if (
      refineBudget !== undefined &&
      removedTokens.length === 1 &&
      addedTokens.length === 1 &&
      isWord(removedTokens[0]) &&
      isWord(addedTokens[0]) &&
      removedTokens[0].length <= MAX_REFINE_CHARS &&
      addedTokens[0].length <= MAX_REFINE_CHARS &&
      removedTokens[0].length * addedTokens[0].length <= refineBudget.left
    ) {
      refineBudget.left -= removedTokens[0].length * addedTokens[0].length;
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

/** Matches removed lines to added lines of identical text that only changed
 * their place: a non-blank line that exists exactly once in `before` and
 * exactly once in `after`. Blank and repeated lines are never matched, so the
 * result does not depend on which copy is "the" moved one. `removed` and
 * `added` are indices into `before` and `after`; returns pairs of those. */
export function pairExactMoves(
  before: string[],
  after: string[],
  removed: number[],
  added: number[],
): Array<{ removed: number; added: number }> {
  const countIn = (lines: string[]) => {
    const counts = new Map<string, number>();
    for (const line of lines) counts.set(line, (counts.get(line) ?? 0) + 1);
    return counts;
  };
  const countBefore = countIn(before);
  const countAfter = countIn(after);
  const removedByText = new Map<string, number>();
  for (const i of removed) removedByText.set(before[i], i);
  const pairs: Array<{ removed: number; added: number }> = [];
  for (const j of added) {
    const text = after[j];
    const from = removedByText.get(text);
    if (
      from !== undefined &&
      text.trim() !== "" &&
      countBefore.get(text) === 1 &&
      countAfter.get(text) === 1
    ) {
      pairs.push({ removed: from, added: j });
    }
  }
  return pairs;
}

/** Pairs removed lines with the added line they most likely became, if their
 * similarity (decided on the word level, so unrelated hex or key material is
 * never merged) is at least [`SIMILARITY_THRESHOLD`]. Each line is in at most
 * one pair; the choice is greedy by similarity and fully deterministic.
 * Returns no pair at all when the word-level work would exceed
 * [`PAIRING_MAX_TOKEN_PRODUCT`] or [`PAIRING_MAX_CANDIDATES`] — the caller then
 * shows separate lines. The character-level refinement of the chosen pairs is
 * bounded by [`REFINE_MAX_CHAR_PRODUCT`]. */
export function pairSimilarLines(removed: PairItem[], added: PairItem[]): LinePair[] {
  if (removed.length === 0 || added.length === 0) return [];
  if (removed.length * added.length > PAIRING_MAX_CANDIDATES) return [];
  const removedTokens = removed.map((r) => tokenize(r.text));
  const addedTokens = added.map((a) => tokenize(a.text));
  const sum = (lists: string[][]) => lists.reduce((n, l) => n + l.length, 0);
  if (sum(removedTokens) * sum(addedTokens) > PAIRING_MAX_TOKEN_PRODUCT) return [];

  const candidates: Array<{ removed: number; added: number; sim: number; sameBlock: boolean }> =
    [];
  removed.forEach((r, ri) => {
    if (r.text.trim() === "") return;
    added.forEach((a, ai) => {
      // Identical text is never "changed": repeated copies cannot be told
      // apart, so they stay separate lines (completeness over compactness).
      if (a.text.trim() === "" || a.text === r.text) return;
      const sim = segmentsSimilarity(wordDiff(removedTokens[ri], addedTokens[ai]));
      if (sim >= SIMILARITY_THRESHOLD) {
        candidates.push({ removed: ri, added: ai, sim, sameBlock: r.block === a.block });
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
  const chosen: typeof candidates = [];
  for (const c of candidates) {
    if (usedRemoved.has(c.removed) || usedAdded.has(c.added)) continue;
    usedRemoved.add(c.removed);
    usedAdded.add(c.added);
    chosen.push(c);
  }
  // A pair of another block, or one that crosses another pair of its block,
  // changed its place.
  const refineBudget = { left: REFINE_MAX_CHAR_PRODUCT };
  return chosen.map((c) => ({
    removed: c.removed,
    added: c.added,
    segments: diffInline(removed[c.removed].text, added[c.added].text, refineBudget),
    moved:
      !c.sameBlock ||
      chosen.some(
        (q) =>
          q !== c &&
          q.sameBlock &&
          removed[q.removed].block === removed[c.removed].block &&
          (c.removed - q.removed) * (c.added - q.added) < 0,
      ),
  }));
}
