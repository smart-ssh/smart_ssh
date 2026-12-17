// Spec 0019, section 4: pairing of moved and similar removed/added lines and
// the comparison inside one line (words/punctuation, character by character
// inside a changed short word). Pure display logic; `textDiff.ts` calls it
// after the line LCS. Deliberately without an external package: the LCS below
// works on token arrays and is the same for words and characters. Limits on
// the amount of work: Spec 0019, section 5.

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

/** A replaced word is shown refined only if its character-level difference has
 * at most this many separate changed stretches. */
const MAX_REFINE_GAPS = 3;

/** A changed word longer than this is not refined to characters; it is shown
 * as a whole removed and added word (ADR 0180: when in doubt, separate). */
const MAX_REFINE_CHARS = 32;

/** Work done per candidate (or per line) that must not grow with the length
 * of a token or line: characters examined by the checks below. Tests inject
 * one to prove the bound; production passes none. */
export type WorkMeter = { scanned: number };

/** From this length on, a word mixing letters and digits looks like a key,
 * hash or base64 run. */
const KEY_LIKE_MIN_CHARS = 12;
/** A word this long or longer that is mostly hexadecimal digits (see
 * [`HEX_WORD_SHARE_NUM`]) looks like a hash, key or long number (git short hash, checksum, a hex value with a typo or a prefix). */
const HEX_WORD_MIN_CHARS = 7;
/** A word is mostly hex when at least this share (numerator/denominator) of
 * its characters are hex digits. Above one half would also catch
 * `webserver01` (6 of 11), which must stay refinable. */
const HEX_WORD_SHARE_NUM = 2;
const HEX_WORD_SHARE_DEN = 3;
/** A run of this many hex pieces of two or more characters (`aa:bb:cc`,
 * `8-4-4-4-12`) looks like a fingerprint, MAC address or UUID when at least
 * one piece has a letter, or this many plus one when all are digits. */
const HEX_PIECES_MIN = 3;
const LETTER_RE = /\p{L}/u;
const DIGIT_RE = /\p{N}/u;
const PERCENT_ESCAPE_RE = /^(?:[0-9a-fA-F]{2}|[uU][0-9a-fA-F]{4})/;
const HEX_RE = /^[0-9a-fA-F]+$/;
const HEX_LETTER_RE = /[a-fA-F]/;
const HEX_CHAR_RE = /[0-9a-fA-F]/;

/** Whether `word` may be compared on characters. Length is checked first, so
 * the cost of this check never depends on how long a token is. */
function isRefinable(word: string, meter?: WorkMeter): boolean {
  if (word.length > MAX_REFINE_CHARS) return false;
  if (meter) meter.scanned += word.length;
  return isWord(word);
}

function isBlank(text: string, meter?: WorkMeter): boolean {
  if (meter) meter.scanned += text.length;
  return text.trim() === "";
}

/** Whether `word` has [`HEX_WORD_MIN_CHARS`] or more characters and at least
 * two thirds of them are hex digits. No letter is needed: a long number counts
 * like a hash. One pass. */
function isMostlyHexWord(word: string): boolean {
  let hex = 0;
  let total = 0;
  for (const ch of word) {
    total++;
    if (HEX_CHAR_RE.test(ch)) hex++;
  }
  return (
    total >= HEX_WORD_MIN_CHARS &&
    hex * HEX_WORD_SHARE_DEN >= total * HEX_WORD_SHARE_NUM
  );
}

function isHexRun(pieces: number, letter: boolean): boolean {
  return pieces >= HEX_PIECES_MIN + (letter ? 0 : 1);
}

/** For every token whether it lies in a key-like run: a maximal stretch of
 * non-whitespace tokens that contains a word of 12+ characters mixing letters
 * and digits, a word of 7+ characters of which two thirds or more are hex digits, or hex pieces
 * of a fingerprint/MAC/UUID, or escape syntax (a backslash, an `&#` reference,
 * `%41`/`%u0041`). Such values are never refined to characters, and
 * their separators do not count towards line similarity: two unrelated keys
 * must not read as one edited line (ADR 0180). One pass over the tokens. */
function keyLikeTokens(tokens: string[], meter?: WorkMeter): boolean[] {
  const flags: boolean[] = new Array(tokens.length).fill(false);
  let from = 0;
  let keyLike = false;
  let hexPieces = 0;
  let hexLetter = false;
  const close = (to: number) => {
    if (keyLike || isHexRun(hexPieces, hexLetter)) flags.fill(true, from, to);
    from = to + 1;
    keyLike = false;
    hexPieces = 0;
    hexLetter = false;
  };
  for (let k = 0; k < tokens.length; k++) {
    const t = tokens[k];
    if (/^\s/u.test(t)) {
      close(k);
      continue;
    }
    if (meter) meter.scanned += t.length;
    // Escape syntax anywhere in the run (backslash, `&#` reference, `%XX` /
    // `%uXXXX`) makes the whole run unrefinable, whatever the digits after it.
    if (
      t.startsWith("\\") ||
      (t.startsWith("#") && k > 0 && tokens[k - 1].startsWith("&")) ||
      (k > 0 && tokens[k - 1].startsWith("%") && PERCENT_ESCAPE_RE.test(t))
    )
      keyLike = true;
    if (!isWord(t)) continue;
    // `0xdeadbeef` is a hex value like `deadbeef`: judge the digits only.
    const hex = /^0[xX]/.test(t) ? t.slice(2) : t;
    if (isMostlyHexWord(hex)) keyLike = true;
    if (HEX_RE.test(hex)) {
      const letter = HEX_LETTER_RE.test(hex);
      if (hex.length >= 2) {
        hexPieces++;
        if (letter) hexLetter = true;
      }
    }
    if (t.length >= KEY_LIKE_MIN_CHARS && LETTER_RE.test(t) && DIGIT_RE.test(t))
      keyLike = true;
  }
  close(tokens.length);
  return flags;
}

/** A word is letters, digits, `_` and combining marks, so an accent stays with
 * its base letter. */
const WORD_CLASS = "\\p{L}\\p{N}\\p{M}_";
// A combining mark that follows whitespace or punctuation belongs to that
// character, so a changed mark never stands alone as a token.
const TOKEN_RE = new RegExp(
  `\\s+\\p{M}*|[${WORD_CLASS}]+|[^\\s${WORD_CLASS}]\\p{M}*`,
  "gu",
);
const WORD_RE = new RegExp(`^[${WORD_CLASS}]+$`, "u");
// A token is a whole word or one punctuation character, so its first
// character tells which of the two it is.
const WORD_START_RE = new RegExp(`^[${WORD_CLASS}]`, "u");
/** A base character with the marks that follow it (a user-perceived character). */
const CLUSTER_RE = /\P{M}\p{M}*|\p{M}+/gu;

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

/** Receives the pieces of an inline diff in order, one token (or character
 * cluster) at a time. */
type Sink = (kind: DiffSegment["kind"], text: string, keyLike: boolean) => void;

function isWord(token: string): boolean {
  return WORD_RE.test(token);
}

/** Walks the inline diff of two token lists and hands every piece to `emit`.
 * A word replaced by exactly one other word is compared on characters; it is
 * shown refined only when its own share of common characters reaches
 * [`SIMILARITY_THRESHOLD`] in at most [`MAX_REFINE_GAPS`] stretches, so two
 * unrelated words inside a line are never interleaved. Words in a key-like
 * run (`aKey`/`bKey`, see [`keyLikeTokens`]) are never refined, and `emit`
 * learns for every piece whether it came from such a run. Each comparison is
 * charged to `refineBudget.left`; without budget left (or for a long word)
 * the word is one removed and one added piece. */
function walkTokens(
  a: string[],
  b: string[],
  aKey: boolean[],
  bKey: boolean[],
  refineBudget: { left: number },
  emit: Sink,
  meter?: WorkMeter,
) {
  let i = 0;
  let j = 0;
  const flush = (iEnd: number, jEnd: number) => {
    const removedTokens = a.slice(i, iEnd);
    const addedTokens = b.slice(j, jEnd);
    const i0 = i;
    const j0 = j;
    i = iEnd;
    j = jEnd;
    if (
      removedTokens.length === 1 &&
      addedTokens.length === 1 &&
      !aKey[i0] &&
      !bKey[j0] &&
      isRefinable(removedTokens[0], meter) &&
      isRefinable(addedTokens[0], meter) &&
      removedTokens[0].length * addedTokens[0].length <= refineBudget.left
    ) {
      refineBudget.left -= removedTokens[0].length * addedTokens[0].length;
      const ca = removedTokens[0].match(CLUSTER_RE) ?? [];
      const cb = addedTokens[0].match(CLUSTER_RE) ?? [];
      const matches = lcsMatches(ca, cb);
      const anchors = [...matches, [ca.length, cb.length] as [number, number]];
      let gaps = 0;
      let ci = 0;
      let cj = 0;
      for (const [mi, mj] of anchors) {
        if (mi > ci || mj > cj) gaps++;
        ci = mi + 1;
        cj = mj + 1;
      }
      // Few contiguous edits only: random strings of the same alphabet share
      // many characters but scattered, and interleaving them reads as noise.
      if (
        gaps <= MAX_REFINE_GAPS &&
        (2 * matches.length) / (ca.length + cb.length) >= SIMILARITY_THRESHOLD
      ) {
        ci = 0;
        cj = 0;
        for (const [mi, mj] of anchors) {
          for (const c of ca.slice(ci, mi)) emit("removed", c, false);
          for (const c of cb.slice(cj, mj)) emit("added", c, false);
          if (mi < ca.length) emit("same", ca[mi], false);
          ci = mi + 1;
          cj = mj + 1;
        }
        return;
      }
    }
    removedTokens.forEach((t, n) => emit("removed", t, aKey[i0 + n]));
    addedTokens.forEach((t, n) => emit("added", t, bKey[j0 + n]));
  };
  for (const [mi, mj] of lcsMatches(a, b)) {
    flush(mi, mj);
    emit("same", a[mi], aKey[mi]);
    i = mi + 1;
    j = mj + 1;
  }
  flush(a.length, b.length);
}

/** Splits `oldLine` → `newLine` into [`DiffSegment`]s: word-level first, and a
 * word that was replaced by exactly one similar word is refined to characters
 * (`80` → `8080` marks only the added `80`). Refinement is charged to
 * `refineBudget.left` (by default a fresh [`REFINE_MAX_CHAR_PRODUCT`]); without
 * budget left a replaced word is one removed and one added piece. */
export function diffInline(
  oldLine: string,
  newLine: string,
  refineBudget: { left: number } = { left: REFINE_MAX_CHAR_PRODUCT },
): DiffSegment[] {
  const segments: DiffSegment[] = [];
  const a = tokenize(oldLine);
  const b = tokenize(newLine);
  walkTokens(
    a,
    b,
    keyLikeTokens(a),
    keyLikeTokens(b),
    refineBudget,
    (kind, text) => {
      const last = segments[segments.length - 1];
      if (last && last.kind === kind) last.text += text;
      else segments.push({ kind, text });
    },
  );
  return segments;
}

/** Share of common non-whitespace characters of `a` → `b`, `0..1` (whitespace
 * does not count, so a shared indentation never makes two different lines
 * "similar"). Separators matched inside a key-like run do not count either.
 * Counts lengths of tokens only and never builds a string of the line, and
 * looks at the first character of a token only, so its cost depends on the
 * number of tokens, not on their length. */
function inlineSimilarity(
  a: string[],
  b: string[],
  aKey: boolean[],
  bKey: boolean[],
  refineBudget: { left: number },
  meter?: WorkMeter,
): number {
  let same = 0;
  let total = 0;
  walkTokens(
    a,
    b,
    aKey,
    bKey,
    refineBudget,
    (kind, text, keyLike) => {
      // A token is either all whitespace or none of it. Decided on its first
      // character: a long key-like word must not be scanned once per pair.
      if (meter) meter.scanned += 1;
      const white = /^\s/u.test(text);
      // A separator of a key-like run never raises the similarity: matched
      // ones add nothing, removed or added ones still count in the total.
      const n = white ? 0 : text.length;
      if (kind === "same") {
        if (!(keyLike && !WORD_START_RE.test(text))) {
          same += n;
          total += 2 * n;
        }
      } else {
        total += n;
      }
    },
    meter,
  );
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
 * similarity (common non-whitespace characters, see `inlineSimilarity`: words
 * decide, a replaced word counts only where its own characters are similar, so
 * unrelated hex or key material is never merged) is at least
 * [`SIMILARITY_THRESHOLD`]. Each line is in at most one pair; the choice is
 * greedy by similarity and fully deterministic. Returns no pair at all when
 * the word-level work would exceed [`PAIRING_MAX_TOKEN_PRODUCT`] or
 * [`PAIRING_MAX_CANDIDATES`] — the caller then shows separate lines. The
 * character-level comparisons are bounded by [`REFINE_MAX_CHAR_PRODUCT`]
 * twice: once while rating the candidates, once for the segments of the
 * chosen pairs; past a budget a replaced word is rated and shown as a whole. */
export function pairSimilarLines(
  removed: PairItem[],
  added: PairItem[],
  meter?: WorkMeter,
): LinePair[] {
  if (removed.length === 0 || added.length === 0) return [];
  if (removed.length * added.length > PAIRING_MAX_CANDIDATES) return [];
  const removedTokens = removed.map((r) => tokenize(r.text));
  const addedTokens = added.map((a) => tokenize(a.text));
  const sum = (lists: string[][]) => lists.reduce((n, l) => n + l.length, 0);
  if (sum(removedTokens) * sum(addedTokens) > PAIRING_MAX_TOKEN_PRODUCT)
    return [];

  const removedKey = removedTokens.map((t) => keyLikeTokens(t, meter));
  const addedKey = addedTokens.map((t) => keyLikeTokens(t, meter));
  const removedBlank = removed.map((r) => isBlank(r.text, meter));
  const addedBlank = added.map((a) => isBlank(a.text, meter));
  const similarityBudget = { left: REFINE_MAX_CHAR_PRODUCT };
  const candidates: Array<{
    removed: number;
    added: number;
    sim: number;
    sameBlock: boolean;
  }> = [];
  removed.forEach((r, ri) => {
    if (removedBlank[ri]) return;
    added.forEach((a, ai) => {
      // Identical text is never "changed": repeated copies cannot be told
      // apart, so they stay separate lines (completeness over compactness).
      if (addedBlank[ai] || a.text === r.text) return;
      const sim = inlineSimilarity(
        removedTokens[ri],
        addedTokens[ai],
        removedKey[ri],
        addedKey[ai],
        similarityBudget,
        meter,
      );
      if (sim >= SIMILARITY_THRESHOLD) {
        candidates.push({
          removed: ri,
          added: ai,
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
  const chosen: typeof candidates = [];
  for (const c of candidates) {
    if (usedRemoved.has(c.removed) || usedAdded.has(c.added)) continue;
    usedRemoved.add(c.removed);
    usedAdded.add(c.added);
    chosen.push(c);
  }
  // One budget for the segments of all chosen pairs.
  const refineBudget = { left: REFINE_MAX_CHAR_PRODUCT };
  return chosen.map((c) => ({
    removed: c.removed,
    added: c.added,
    segments: diffInline(
      removed[c.removed].text,
      added[c.added].text,
      refineBudget,
    ),
    // A pair of another block, or one that crosses another pair of its block,
    // changed its place.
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
