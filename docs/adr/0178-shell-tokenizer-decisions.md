# ADR 0178 — Shell tokenizer: decisions where the issue is narrowed

## Status

Accepted · Issue: #1986 (epic #1983)

## Context

The tokenizer in `crates/shell-syntax` (ADR 0176) is the one place that decides where a shell word starts and ends. The issue asks for a left-to-right cursor that reads every byte once, with nested substitutions tokenized in the same pass. A few shell rules cannot be met literally with text-exact spans and a cursor that never goes back. This ADR records where the tokenizer departs from the requirement lines and what it does instead. Every departure either keeps the result exact or refuses the input (`TokenKind::Error`), never reads another command than the shell runs.

## Decisions

- **Re-reads.** The shell finds the end of `` `…` `` and of an unquoted here-document body before it reads what is inside. The tokenizer does the same, so it reads these two ranges a second time, bounded to the range. A body inside the expansions of a body reads once more (`MAX_HEREDOC_DEPTH`). The work counter allows a constant factor for this; the property tests assert it.
- **`$((`.** Whether `$((` is arithmetic depends on a `))` that may come much later. The tokenizer tries arithmetic first and, if the text ends without the matching `))`, reads the same bytes again as `$(` and a subshell. The work of failed attempts is charged to a budget of the input length. When the budget is used up the tokenizer reports `LexError::WorkBudget`; it never switches the reading, so the reading of one `$((` does not depend on what came earlier in the text.
- **Backticks with a backslash are opaque.** `` `…\`…` `` needs the text after the shell's backslash removal, which has other byte offsets than the input; spans into it would not be exact. The part keeps `has_escape: true` and no tokens, and the consumer must treat it as unreadable.
- **Line continuation.** A backslash-newline is a word part and blank space between words; inside words it is part of the word. Where the shell would remove it before recognizing an operator, a `$`-form, a reserved word or `))`, the tokenizer reports `LexError::LineContinuation` instead of reading the pieces as separate tokens. No comment or quoted text is affected.
- **Refusals in nested lists.** The list driver that finds the end of `$(…)`, `<(…)`, `` `…` `` and `${ …; }` is not a parser. It refuses (`LexError::AmbiguousConstruct`) what it cannot follow with the shell's rules: `((…))` arithmetic commands, `[[ … ]]`, the words `function` and `coproc` at command position, and extended glob groups (`?(`, `*(`, `+(`, `@(`, `!(`) anywhere. Whether `extglob` is set is not in the text, and without it the same text is a syntax error. The parser (sub-issue #1987) reads these at the top level by switching modes.
- **Here-document delimiters.** The delimiter is the word with quotes and backslashes removed. Escapes in `$'…'` and any substitution inside the word are refused (`LexError::AmbiguousHereDocDelimiter`) instead of computed. Inside `$(…)` a line that starts with the delimiter and a `)` ends the body and the `)` closes the substitution, as in bash; in other nested lists the same line is refused.
- **Quotes.** A single quote does not quote inside an arithmetic expression or in the argument of `${…}` inside double quotes; the tokenizer reads the expansions behind it.
- **Hidden characters.** The flags cover at least everything the current filter treats as deceptive, plus `Default_Ignorable_Code_Point` and the format characters of the scripts that have them.
- **Public API.** The `lexer` module is private; the crate re-exports `Lexer`, `Mode` and `Tokenized`.

## Consequences

- A hostile or merely odd input costs a `LexError`, which the caller must treat as "not readable" (a confirmation or refusal), never as an empty command.
- The equivalence test lists every difference to the current lexer with its reason; the old lexer's errors are not differences (it returns no result there).
