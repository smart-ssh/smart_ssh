# ADR 0180 — Redactor: secret key names, multi-word values and block scalars

## Status

Accepted · Spec: 0095 (A7, A8) · Issue: #1951

## Context

Spec 0095 A7/A8 make the redactor mask the value of whole key names
(`SECRET_KEY=`, `db_password=`, `"apiKey":`), the rest of the line after an
unquoted password value (`passphrase: correct horse battery staple`) and the
body of a YAML block scalar. The redactor is a list of regular expressions
applied one after the other on free text. A regex has no look-behind and no
back-reference, and every rule can consume the anchor a later rule needs.
Redaction may only grow: nothing masked before may become visible.

The first designs put the new rules into that ordered list (early, then late,
with markers between them). Three review rounds each closed cases and opened
new loosenings, because every order change moves an anchor from one rule to
another. The maintainer decided on a structure that rules loosening out.

## Decision

1. **Two passes on the original text, the union is masked.** The ordered rule
   list (`built_in_patterns`) is unchanged: the keyword-line rule is the old
   single rule, the session literals are appended as before. A second pass
   (`redactor_key_names::secret_spans`) runs on the original text and returns
   byte ranges; `redactor_apply::redact_plain` (with escape sequences, `terminal_escapes::redact_escaped`) tracks where every output
   byte of the list comes from and masks a range that the list left readable.
   What the list masks stays masked, whatever the second pass finds, and a
   second-pass rule cannot take an anchor from a list rule. A run of masked
   bytes becomes one placeholder, and none next to a placeholder the list wrote.
   Without a range from the second pass the output is the list's, byte for byte
   (and no tracking cost). Text that a list rule copies back from a capture
   group (`${head}[REDACTED]`) is not "written by the rule": a range of the
   second pass masks it, while ranges that stem from the list's own matches in
   the raw view of coloured output (ADR for #1605) leave it readable, as before.
2. **The second pass finds values only.** Key names with an affix (a keyword
   with a prefix or a suffix, letters of any script, the `…_KEY` stems): one
   quoted value, HTTP credential or word on the line of the key. The search
   continues behind each key, not behind its value, so a key inside a value
   keeps its own value masked (values up to 4 KB; longer ones are masked whole).
   A bare keyword stays with the list. A password keyword with an affix:
   the value to the end of the line. For the keyword rule's own match: the rest
   of the line behind its first word (`password: correct horse`), starting at
   the blank so it joins the list's placeholder; the token behind `Bearer`/
   `Basic`/`Digest` behind any key name (it stops at a shell separator).
   Query parameters with `@` for the new names. Block scalars: the header
   token and every following line indented deeper than the key line, computed
   procedurally (no rule per indentation depth, no limit). Session literals.
3. **Escape sequences:** the second pass runs on both views of a text with
   terminal escape sequences (raw and stripped, ADR for issue #1605), in the
   same union.
4. **A key glued to a masked token is no key.** A range found for a key name is
   dropped when the name character glued to the left of the key's keyword
   (inside the name, or in front of it) was replaced by the list
   (`…0123SECRETTAIL:` inside a hash that a list rule masked as a whole): that
   text is part of the token, not a key of its own. A key behind a blank,
   bracket, quote, comma, semicolon, `&`, `?`, `<` or `|` is always a key
   (`secret: {db_token: x}`), and so is a key whose keyword follows other
   punctuation directly (`AccountKey=abc+apiKey: v`: the list's token takes
   the key's name and leaves the value, which stays masked). Existing
   tests that pin such outputs (a hash, a userinfo password) keep passing.
   Nested keys are searched inside values of up to 4 KB. Each line has a budget
   of twice its own length plus one key, at least 512 bytes and at most 32 KB
   (the floor keeps a few bare keywords on a short line from using it up); the
   values searched again and a fixed cost per key match, bare keywords
   (`token=`) included, are charged to it, counted from the first key of the
   line so that no decision depends on later text or on where the
   live view's window starts. Beyond that the rest of the line is masked as a
   whole without the search (the key's value keeps its guard, the rest of the
   line has none and starts at the first delimiter inside the value), which
   bounds the work on crafted output of repeated keys to a constant per byte of
   text, however it is cut into lines:
   a fixed bound, counted by tests (the live view repeats it for each release
   over its small window). The two
   limits of Spec 0095 §5 (a stem name glued to a masked token loses its
   prefix, a name prefix over 64 characters) stay as on the earlier rule list.
5. **Password words are listed per language** (`PASSWORD_KEYWORDS`), a subset of
   the credential keywords with at least one entry per language, spelled with the
   same NFD and apostrophe variants. A test keeps it a subset.
6. **`aws_secret_access_key` keeps its own rule** (it is part of the list).
7. **Live view.** The context of the live redactor (Spec 0106) is kept back to
   the outermost key line while the released tail may be a block scalar body
   (also when it is only blank, or starts inside a long line). The header and
   the indentation are decided on the decoded line with the redactor's own
   header pattern (`redactor_key_names::ends_in_block_header`), for the raw and
   the stripped view each; the earlier start wins, as the redactor masks the
   union of both views.

## Consequences

- Loosening against the list is impossible by construction; a differential test
  against the frozen reference redactor and the tests of the review points keep
  it that way.
- Over-masking is possible and accepted: `--password=x --host=h` masks the rest
  of the line, a key name with any keyword inside (`tokenizer=…`) is masked, and
  the query rule can mask the host after the last `@` of a URL that the list read
  as userinfo.
- Where the list's keyword-line rule already masks a name, its output stays
  (`clientSecret: x` → `[REDACTED]`, the name part may go with it); only names
  that are new keep the name readable.
- Cost: two passes. The second pass is a handful of regular expressions on the
  original text; tracking the origin of every byte is only done when the second
  pass found something.
- Live output redacts with up to 4 KB of earlier output as context. While the
  context ends inside a block scalar, `live_redaction` keeps the key line as
  well (up to the hold limit, then the live view of that stream stops), so
  Spec 0106 §3.1 holds for block scalars of any length.
- A name rule that is new only masks a value on the line of its key; a value on
  the next line is not taken, because that line may be a key of its own.

## Amendment: known secret values (issue #2334)

The known values of a session (sudo password, extension secrets, values an
outgoing transform inserted) are a third source of ranges beside the rule list
and the second pass, matched on the original text; if one occurs, the rule list
and the second pass run once more over the result. That order alone loses
context that masking the values first provides (a rule reading on over the
placeholder), so a second view is redacted: the literal values replaced one
after the other, longest first, then the patterns. A byte that either view
removes is removed (`redactor_apply::redact_bytes_knowing`, using the origin of
every output byte); fragments next to a placeholder are absorbed again at the
end. Only values added by an outgoing transform, a connect, a rebuild or an
incomplete reconnect join the second view. A sudo password or a value that is
only kept (complete reconnect, registration re-read) does not: it was never
masked first, and a common word among such values would hide a key name from
that view. A differential test on generated inputs compares the core functions
with masking the literal values first; which value joins which view has its own
tests.
