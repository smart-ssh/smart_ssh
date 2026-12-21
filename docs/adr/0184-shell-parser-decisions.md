# ADR 0184 — Shell parser: decisions where the issue leaves room

## Status

Accepted · Issue: #1987 (epic #1983)

## Context

`crates/shell-syntax` (ADR 0176) now builds a syntax tree with byte spans in one pass (`parse`). It builds on the tokenizer of ADR 0179. The filter does not call it yet (sub-issue #1988). This ADR records the choices the issue left open and the refusals that remain.

## Decisions

- **The parser drives the lexer.** The parser asks the `Lexer` for the next token with a `Mode`; there is no second token pass. Substitutions are parsed by the tokenizer calling back into the parser, so the nested text is read once.
- **Two forms of a substitution part.** `PartKind::CommandSubstitution(Vec<Token>)` stays for the tokenizer API and the equivalence test against the old filter lexer; the parser uses the new `*Tree` variants that hold a `Program`. Follow-up: remove the list driver and the token-only variants once the filter uses the parser.
- **ADR 0179 refusals lifted.** Compound commands inside `$(…)`, `<(…)`, backticks and here-document bodies, any token after the end of a compound command, function definitions `f() { … }` and `function f { … }`, array assignments `name=(…)`, `case (a) …`, `time (a)`, `time --`, and escaped backticks (decoded, spans mapped back to the input) are read by the parser. The tokenizer alone still refuses them.
- **Read as a new tree part.** Function substitutions `${ …; }` and `${| …; }` become `PartKind::FunctionSubstitutionTree` (also inside double quotes; the `}` must stand at the start of a command). `$[…]` becomes `PartKind::Arithmetic`; it is read only when its text holds none of `; & | ( ) < > \ '` or a newline, since other shells read a different end.
- **Still `Opaque(Unreadable)`.** A `(` glued to a word in argument position, `((a);(b))` and `$((a);(b))` (arithmetic only), and a body line that holds a closer inside a nested here-document. `&>` stays refused. Opaque nodes carry their span; the parser resumes after the failed item, except after an `Unreadable` word of a substitution, where the rest of the input is opaque.
- **`OpaqueReason::Ambiguous`.** Dialect-dependent forms are kept unread until #1988 reads them per dialect: `((…))` whose text outside expansions has letters or subscripts (POSIX shells read nested subshells), `[[` with operators or with an operand that holds a computed expansion (or a `$'…'` escape) next to an arithmetic-evaluating operator, an assignment subscript that holds a computed expansion or quoted text with `[`, `$` or a backtick (the shell evaluates it as arithmetic), `!` after a pipe, and a line continuation in the first word or after `function`. Parsing resumes after the item. Four forms are tokenizer refusals and therefore `Unreadable`, and they end the input like any unreadable substitution: escaped backticks in here-document bodies, line continuations inside other tokens, a newline in a substitution while a here-document waits for its body, and the substring offset or length and the subscript of a `${…}` that hold a computed expansion or such quoted text (`AmbiguousConstruct`).
- **Recovery.** An opaque span runs from the start of the failed item to where the parser resumes; a failed compound command loses its already read children (they lie inside the opaque span). A `;` or `&` after a failed item is part of the opaque span, and so are the bodies of the here-documents the item declared (the tokens up to the end of the last body are skipped).
- **Depth.** Nesting deeper than `ParseOptions::max_depth` (default `DEFAULT_MAX_DEPTH`) is `TooDeep`. For a substitution it is fatal by maintainer decision: the rest of the input becomes one `Opaque { TooDeep }` node, which the filter treats fail-closed. This replaces the issue's requirement that parsing continues after it; no second scanner for the end of a substitution is built. The child cursor that reads unescaped backtick text carries the nesting state and the parse budget of its parent, so escaped backticks cannot reset them; the depth test also covers ten levels of escaped backticks around 24 nested `$(…)`. For compound commands it is recoverable. The test `depth_cap_holds_on_a_small_stack` runs on a 256 KB stack (the smallest stack the filter can run on); the dev profile of this crate is built with `opt-level = 3`, and the recursive functions keep their frames small, so the debug build fits.
- **`[[ … ]]`** holds words only (`CompoundKind::Test(Vec<Word>)`); operators are words; a `(` glued to a word is opaque, and forms whose operators the dialects read differently are `Ambiguous`.
- **Here-documents.** Each `<<` redirection has a slot; the body is attached when the line ends. The body span lies after the command line, outside the span of the command.
- **Backticks.** The text between the backticks is unescaped as the shell does, and spans are mapped back to the input. `\"` is unescaped only inside double quotes.
- **Dialects.** The tree is the bash reading; per-dialect readings are #1988. Until then the parser keeps forms that other dialects read differently unread as `Ambiguous` (see above).

## Consequences

- The tree is exact: every node span points into the input.
- Work is linear in the input length (property test: at most 16 steps per byte).
- Until the filter is switched over, nothing changes for users.
