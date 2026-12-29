# ADR 0188 — AI file actions: which paths run automatically and how rules match them

## Status

Accepted · Issue: #2330

## Context

AI file reads and writes are evaluated as the pseudo commands `sftp-read <path>` and `sftp-write <path>`. The command evaluation reads them word by word: it collapses whitespace, normalises each word and splits at shell operator characters. SFTP opens the path as one string. The issue asks for file-action rules to be matched against the path as one string. Quoting the path does not achieve that: an `Allow` rule never matches a token with quote characters.

## Decisions

- **Only a plain absolute path runs automatically.** It starts with `/` and has only ASCII letters, digits and `/ . _ - + , : @`. For these, the word view equals the opened path. Every other verdict `AutoExec` becomes `Confirm`.
- **`Deny` and `Confirm` rules are also matched against the unsplit text** (`FilterEngine::evaluate_file_action_explained`). The result is only ever raised. The command evaluation still runs, so nothing it refused before is allowed now.
- **On the unsplit text a deny or confirm rule reads more widely.** The `.` of a regex also covers line breaks, and a glob `<word> /<path>` is also tried with its path normalised as one string. Both are added to the previous matchers, never replace them.
- **A path with a NUL character is denied**, whatever the rules say: a server may read it only up to that character.
- **`Allow` rules are not matched against the unsplit text.** This narrows requirement 2 and the third acceptance criterion of the issue: a path with a space or a non-ASCII letter inside an allowed folder is confirmed although it ran automatically before. Matching `Allow` rules on one string widens what runs automatically and needs its own adversarial review.
- **Relative paths are not resolved.** The login directory is not known at evaluation time, so a rule for an absolute path does not match them. They are always confirmed.

## Consequences

- A rule that covers the path as SFTP opens it refuses, whatever characters the path has.
- AI access to files with such names costs one click each.
