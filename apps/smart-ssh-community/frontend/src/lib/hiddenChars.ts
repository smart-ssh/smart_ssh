/**
 * Characters that make a command look different from what the shell reads
 * (the same set the filter engine treats as control or deceptive): control
 * characters other than tab and newline, whitespace outside ASCII (also the
 * line and paragraph separators) and invisible format characters
 * (zero-width, bidi controls, variation selectors, tags), the blank braille
 * pattern U+2800, U+FFFC, the Khitan filler U+16FE4 and the null notehead U+1D159. Kept equal to the filter's set by
 * `crates/core/tests/fixtures/hidden_code_points.txt`.
 */
export const HIDDEN_CHARS =
  // Matching these characters is the point; the ranges are code point escapes.
  // eslint-disable-next-line no-control-regex, no-misleading-character-class
  /[\u0000-\u0008\u000b-\u001f\u007f-\u00a0\u00ad\u034f\u0600-\u0605\u061c\u06dd\u070f\u0890\u0891\u08e2\u115f\u1160\u1680\u17b4\u17b5\u180b-\u180f\u2000-\u200f\u2028-\u202f\u205f-\u206f\u2800\u3000\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff0-\ufffc\u{110bd}\u{110cd}\u{13430}-\u{1343f}\u{16fe4}\u{1bca0}-\u{1bca3}\u{1d159}\u{1d173}-\u{1d17a}\u{e0000}-\u{e0fff}]/gu;

const NAMED: Record<string, string> = { "\r": "\\r", "\u000b": "\\v", "\u000c": "\\f", "\u0000": "\\0" };

/** The visible escape for one hidden character: `\r`, `\x1b`, `\u200b`, `\u{e0041}`. */
export function hiddenCharEscape(c: string): string {
  const code = c.codePointAt(0) ?? 0;
  if (NAMED[c]) return NAMED[c];
  if (code < 0x80) return `\\x${code.toString(16).padStart(2, "0")}`;
  if (code <= 0xffff) return `\\u${code.toString(16).padStart(4, "0")}`;
  return `\\u{${code.toString(16)}}`;
}

/** `text` with every hidden character replaced by its visible escape. */
export function escapeHiddenChars(text: string): string {
  return text.replace(HIDDEN_CHARS, hiddenCharEscape);
}
