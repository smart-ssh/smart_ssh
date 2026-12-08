# ADR 0168 — The real-app upgrade path starts on an already converted database

## Status

Accepted · Issue: #1718 · Spec 0101 (D5), Spec 0090 (A14)

## Context

Spec 0090 A14 path 2 starts the real app on a plaintext database written by release 0.5.2. Since #1718 the app never converts a plaintext database without asking (Spec 0101, D5). In the keychain mode that question is a native dialog before any window exists. The real-app harness drives the window through WebDriver and cannot answer a native dialog, so the test would hang on it.

## Decision

- The harness converts the 0.5.2 fixture before the app starts, with the same function and key the app uses after the user confirms ("Convert and continue"). The app then runs the rest of the upgrade on that file: migrations, moving the credentials out of the keychain, listing the servers. The seed function is named `seed_converted_upgrade`.
- Spec 0090 A14 path 2 says so.
- The question itself and its answers are covered by unit tests in `database_startup` (`tests_plaintext_confirmation.rs`) and in the window prompt mapping.

## Consequences

- Coverage reduction: the real app is no longer started on a file that is still plaintext, so the dialog and the conversion step run in the real binary only through the unit tests, not in the real-app job.
- If the harness ever gets a way to answer startup dialogs, the seed can go back to the unconverted fixture and this ADR is superseded.
