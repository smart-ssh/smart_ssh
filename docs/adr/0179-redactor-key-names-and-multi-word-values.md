# ADR 0179 — Redactor: secret key names, multi-word values and block scalars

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

## Decision

1. **Rules that extend a match run last.** The name rules, the "rest of the
   line" extension, the block scalar body and the extended query-parameter rule
   are appended after the command-line, htpasswd, netrc and URL userinfo rules
   (`redactor_key_names::late_rules`). Earlier they took the anchor of a rule
   that would have masked something else (`password=a curl -u user:x`,
   `db_token: Bearer …`, a netrc entry behind a password). The early
   query-parameter rules keep the plain keywords for the same reason.
2. **The keyword-line rule stays where it was.** It is split into block
   header, quoted value, unquoted password word and all other keywords
   (`credential_line_rules`) and consumes what the former single rule consumed
   (an HTTP credential `Bearer <token>` as a value is taken whole). A bare
   keyword is replaced together with its separator as before; the same value
   shapes after a keyword that ends a longer name (`db_token:`) are masked at
   the same place, with the name kept readable. Names that only the new rules
   know (a keyword with a suffix, the `…_KEY` stems) run late, so they can
   never take an anchor away. For an unquoted password word the early rule
   leaves a private-use marker (U+E000) after the placeholder instead of
   masking the rest of the line at once; the late rules turn the marker into
   "mask to the line end" and remove it. A block scalar header leaves U+E001
   the same way. Every late rule keeps a marker it finds as a value. A marker in
   the input itself can only cause more masking and is removed only directly
   behind a placeholder.
3. **The bare keyword rule consumes the character in front of the keyword
   (`pre`) and runs twice.** `pre` is part of the match, so a match cannot
   supply the first character of the next one (`"a"password=b`); the second
   application closes that gap, as the query-parameter and command-line rules
   do. The name rules for a longer name need no `pre`.
4. **Block scalar rules exist per indentation depth.** A body ends at the first
   line that is not indented deeper than the key line. A regex cannot compare
   two indentations, so there is one rule per depth of the key line (0 to 32,
   spaces and tabs count alike) plus one for deeper keys, which masks every line
   indented deeper than 33 and may take siblings with it (over-masking, never
   under-masking). The per-depth rules are cheap: each only matches a line that
   ends in the block marker.
5. **Password words are listed per language** (`PASSWORD_KEYWORDS`), a subset of
   the credential keywords with at least one entry per language, spelled with the
   same NFD and apostrophe variants. A test keeps it a subset.
6. **netrc needs no special case.** The first version of the end-of-line value
   stopped in front of `machine`/`default` to keep netrc anchors. Running after
   the netrc rule makes that stop unnecessary, so a passphrase containing such a
   word is masked completely.
7. **`aws_secret_access_key` keeps its own rule.** The name rule covers it too,
   but the old rule runs before the anchor rules and replaces the whole name;
   removing it would change an existing output.

## Consequences

- A rule list that is order dependent gets one more ordering constraint:
  "late" rules must stay behind the anchor rules.
- Over-masking is possible and accepted: `--password=x --host=h` masks the rest
  of the line, a key name with any keyword inside (`tokenizer=…`) is masked.
- Live output (Spec 0106) redacts with up to 4 KB of earlier output as context.
  While the context ends inside a block scalar, `live_redaction` keeps the key
  line as well (up to the hold limit, then the live view of that stream stops),
  so Spec 0106 §3.1 holds for block scalars of any length.
- A name rule that is new (suffix, `…_KEY` stem) only masks a value on the
  line of its key; a value on the next line is not taken, because that line may
  be a key of its own.
