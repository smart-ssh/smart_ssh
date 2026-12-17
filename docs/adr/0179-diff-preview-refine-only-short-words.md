# ADR 0179 — Diff preview: refine to characters only inside short words

## Status

Accepted · Issue: #2122 (epic #2119)

## Context

The approval preview shows a similar removed and added line as one changed line. A replaced word was compared on characters, and the first versions allowed this for words of up to 200 characters. Review rounds found, one after the other, unrelated key, hash and base64 material interleaved into one "edited" line, and inputs inside every size limit that kept the preview busy for seconds. Each fix of one case opened a neighbouring one.

## Decision

- A replaced word is compared on characters only when both words are at most 32 characters long and neither lies in a key-like run. The run is the whole stretch without whitespace, because hex values split at `:` or `-` (fingerprints, MAC addresses, UUIDs) fall into short tokens: a run is key-like when it holds a word of 12 or more characters mixing letters and digits, a word of 7 or more characters of which at least two thirds are hex digits (no letter needed, so a long number counts like a hash, and a hex value with a typo or prefix counts too), or three hex pieces of two or more characters (four when all are digits, so dates and addresses stay refinable); an escape such as `\x41` or `\u00e9` after a backslash, or a hex numeric reference such as `&#x1F600;`, counts as a hex piece; the escape token is judged on its digits and as a whole, and the hex digits of all escapes in one run are added up (single digits included), so a run of 7 or more digits (or one escape of 6 digits, whose token is 7 characters and mostly hex) is key-like (`\x41\x42\x43\x44`, `\u00e9\u00e8`), while one `\u00e9` stays refinable. Separators matched inside a key-like run do not count towards the similarity of two lines, so unrelated keys are not paired through them. All other replaced words are shown as one whole removed and one whole added word. `port: 80` → `port: 8080` and `webserver01` → `webserver02` still mark only the changed characters.
- A `0x`/`0X` prefix is ignored when a word is tested for hex, so `0xdeadbeef` counts like `deadbeef`. Deliberately still refinable: a hex word of 6 characters or fewer, a run of only two hex pieces, and mixed-case base64-like words under 12 characters or without digits. They are as likely to be ordinary words, short numbers or names (`decade`, `10:30`, `webserver01`) as secrets, and refining them shows the change more clearly than splitting; a run is never refined once it holds a longer hex word or a 12+ character letter-and-digit word.
- Whether a separator or a word counts is decided on the first character of its token, so rating a pair never scans a long word.
- The length of a word is checked before anything else, and the blank-line check runs once per line, so the cost of rating a candidate never depends on the length of a token.
- A combining mark after whitespace or punctuation belongs to that character; a mark with no base character in a highlighted piece is shown on a dotted circle, so a change is never an empty highlight.
- The mostly-hex rule closes the class of hex-like shapes that earlier rounds found one by one. Two thirds rather than "more than half" because `webserver01` (6 of 11) must stay refinable. The price is accepted: short ordinary words of 7+ characters made mostly of `a`–`f` and digits, and long numbers, show as whole words.
- When in doubt, the preview shows separate removed and added lines.

## Consequences

- Long tokens (hashes, keys, long paths) that change are shown as whole removed and added words; the preview is more often split but never misleading.
- The limit and the key rule are constants in `lineDiffPairing.ts`; widening them needs a new decision.
- Spec 0019 describes the narrowed behaviour.
