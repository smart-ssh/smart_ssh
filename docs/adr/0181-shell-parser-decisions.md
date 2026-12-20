# ADR 0181 — Shell parser: decisions where the issue leaves room

## Status

Accepted · Issue: #1987 (epic #1983)

## Context

`crates/shell-syntax` (ADR 0176) now builds a syntax tree with byte spans in one pass (`parse`). It builds on the tokenizer of ADR 0179. The filter does not call it yet (sub-issue #1988). This ADR records the choices the issue left open and the refusals that remain.

## Decisions

- **The parser drives the lexer.** The parser asks the `Lexer` for the next token with a `Mode`; there is no second token pass. Substitutions are parsed by the tokenizer calling back into the parser, so the nested text is read once.
- **Two forms of a substitution part.** `PartKind::CommandSubstitution(Vec<Token>)` stays for the tokenizer API and the equivalence test against the old filter lexer; the parser uses the new `*Tree` variants that hold a `Program`. Follow-up: remove the list driver and the token-only variants once the filter uses the parser.
- **ADR 0179 refusals lifted.** Compound commands inside `$(…)`, `<(…)`, backticks and here-document bodies, and any token after the end of a compound command, are read by the parser. The tokenizer alone still refuses them.
- **Still `Opaque(Unreadable)`.** `$[…]`, function substitutions `${ …; }`, a `(` glued to a word in argument position, `((a);(b))` and `$((a);(b))` (arithmetic only), and a body line that holds a closer inside a nested here-document. Opaque nodes carry their span, so the rest of the input is still parsed.
- **Recovery.** An opaque span runs from the start of the failed item to where the parser resumes; a failed compound command loses its already read children (they lie inside the opaque span). A `;` or `&` after a failed item is part of the opaque span.
- **Depth.** Nesting deeper than `ParseOptions::max_depth` (default `DEFAULT_MAX_DEPTH`) is `TooDeep`. For a substitution it is fatal: the rest of the input becomes opaque. For compound commands it is recoverable. The test `depth_cap_holds_on_a_small_stack` runs on a 1 MiB stack (the smallest default stack of a platform); the dev profile of this crate is built with `opt-level = 1` so the debug build fits.
- **`[[ … ]]`** holds words only (`CompoundKind::Test(Vec<Word>)`); operators are words, and a `(` glued to a word is opaque.
- **Here-documents.** Each `<<` redirection has a slot; the body is attached when the line ends. The body span lies after the command line, outside the span of the command.
- **Backticks.** The text between the backticks is unescaped as the shell does, and spans are mapped back to the input. `\"` is unescaped only inside double quotes.
- **Dialects.** Bash only; per-dialect readings are #1988.

## Consequences

- The tree is exact: every node span points into the input.
- Work is linear in the input length (property test: at most 16 steps per byte).
- Until the filter is switched over, nothing changes for users.
