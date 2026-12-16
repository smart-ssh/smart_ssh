# ADR 0177 — Diff preview: refine to characters only inside short words

## Status

Accepted · Issue: #2122 (epic #2119)

## Context

The approval preview shows a similar removed and added line as one changed line. A replaced word was compared on characters, and the first versions allowed this for words of up to 200 characters. Review rounds found, one after the other, unrelated key, hash and base64 material interleaved into one "edited" line, and inputs inside every size limit that kept the preview busy for seconds. Each fix of one case opened a neighbouring one.

## Decision

- A replaced word is compared on characters only when both words are at most 32 characters long and neither looks like a key (12 or more characters mixing letters and digits, which covers hex and base64 runs). All other replaced words are shown as one whole removed and one whole added word. `port: 80` → `port: 8080` and `webserver01` → `webserver02` still mark only the changed characters.
- The length of a word is checked before anything else, and the blank-line check runs once per line, so the cost of rating a candidate never depends on the length of a token.
- A combining mark after whitespace or punctuation belongs to that character; a mark with no base character in a highlighted piece is shown on a dotted circle, so a change is never an empty highlight.
- When in doubt, the preview shows separate removed and added lines.

## Consequences

- Long tokens (hashes, keys, long paths) that change are shown as whole removed and added words; the preview is more often split but never misleading.
- The limit and the key rule are constants in `lineDiffPairing.ts`; widening them needs a new decision.
- Spec 0019 describes the narrowed behaviour.
