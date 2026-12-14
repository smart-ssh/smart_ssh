# ADR 0178 — Shell tokenizer: decisions where the issue is narrowed

## Status

Accepted · Issue: #1986 (epic #1983)

## Context

The tokenizer in `crates/shell-syntax` (ADR 0176) is the one place that decides where a shell word starts and ends. The issue asks for a left-to-right cursor that reads every byte once, with nested substitutions tokenized in the same pass. A few shell rules cannot be met literally with text-exact spans and a cursor that never goes back. This ADR records where the tokenizer departs from the requirement lines and what it does instead. Every departure either keeps the result exact or refuses the input with a `TokenKind::Error`; none returns a part that the consumer must remember to check. The maintainer accepted the bounded re-reads and decided that the tokenizer itself refuses escaped backticks (issue #1986).

## Decisions

- **Re-reads.** The shell finds the end of `` `…` `` and of an unquoted here-document body before it reads what is inside. The tokenizer does the same, so it reads these two ranges a second time, bounded to the range. A body inside the expansions of a body reads once more (`MAX_HEREDOC_DEPTH`). The work counter allows a constant factor for this; the property tests assert it.
- **`$((`.** Whether `$((` is arithmetic depends on a `))` that may come much later. The tokenizer tries arithmetic first and, if the text ends without the matching `))`, reads the same bytes again as `$(` and a subshell. The work of failed attempts is charged to a budget of the input length. When the budget is used up the tokenizer reports `LexError::WorkBudget`; it never switches the reading, so the reading of one `$((` does not depend on what came earlier in the text.
- **Backticks with a backslash are refused.** `` `…\`…` `` needs the text after the shell's backslash removal, which has other byte offsets than the input; spans into it would not be exact. The tokenizer reports `LexError::EscapedBackticks` for the substitution wherever it is read (top level, double quotes, nested lists, here-document bodies) until the parser (#1987) decodes it. It is a refusal (`LexError::is_refusal`), so a failed `$((` attempt passes it through.
- **Line continuation.** A backslash-newline is a word part and blank space between words; inside words it is part of the word. Where the shell would remove it before recognizing an operator, a `$`-form, a reserved word or `))`, the tokenizer reports `LexError::LineContinuation` instead of reading the pieces as separate tokens. No comment or quoted text is affected.
- **Refusals in nested lists.** The list driver that finds the end of `$(…)`, `<(…)`, `` `…` `` and `${ …; }` is not a parser. It refuses (`LexError::AmbiguousConstruct`) what it cannot follow with the shell's rules: `((…))` arithmetic commands, `[[ … ]]`, the words `function` and `coproc` at command position, and extended glob groups (`?(`, `*(`, `+(`, `@(`, `!(`) anywhere. Whether `extglob` is set is not in the text, and without it the same text is a syntax error. The parser (sub-issue #1987) reads these at the top level by switching modes.
- **Here-document delimiters.** The delimiter is the word with quotes and backslashes removed. `$'…'`, `$"…"` and any substitution inside the word are refused (`LexError::AmbiguousHereDocDelimiter`) instead of computed, as is an operator or a newline directly after `<<`. The shells compare the delimiter on the line after removing continuations; a continuation that spells the delimiter is refused. Inside a nested list a body line that starts with the delimiter without being it, or that holds the closer of the list, is refused (`LexError::AmbiguousConstruct`), because the shells disagree where the list ends.
- **Quotes.** A single quote in an arithmetic expression, anywhere in a `${…}` argument or subscript that sits inside double quotes or an unquoted here-document body, after any operator (also `#`, `%` and `/`), is refused: bash 3.2 and zsh run the substitution around it, so the shells pair it differently. `$'` in a double-quoted `${…}` argument and in an unquoted here-document body is refused.
- **Hidden characters.** The flags cover at least everything the current filter treats as deceptive, plus `Default_Ignorable_Code_Point`, the format characters of the scripts that have them, the braille blank U+2800 and U+FFFC.
- **Limits.** Substitutions, quotes and expansions nest at most 64 deep, here-document bodies inside the expansions of another body at most 2 deep (a scope reduction); beyond that the tokenizer reports `LexError::NestingTooDeep`.
- **More refusals.** A word that is a reserved word, `[[` or `((` only once continuations are removed, an fd number separated from `<`/`>` by a continuation, continuations before `#` at the start of a word, a `(` right after an expansion that ends in `?*+@!` (extended glob), and a reserved word after a leading redirection in a nested list (DIALECT: bash 5 reads it, other shells do not) are refused.
- **Public API.** The `lexer` module is private; the crate re-exports `Lexer`, `Mode` and `Tokenized`, which refines ADR 0176.

## Consequences

- A hostile or merely odd input costs a `LexError`, which the caller must treat as "not readable" (a confirmation or refusal), never as an empty command.
- The equivalence test lists every excused input with its reason (`crates/shell-syntax/tests/data/filter-test-differences.jsonl`) and fails on any difference not listed and any listed one that is gone; the old lexer's errors are not differences (it returns no result there).
- Until the parser (#1987) reads `[[`, `((`, extended globs and escaped backticks, commands with these forms fall to confirmation or refusal.
