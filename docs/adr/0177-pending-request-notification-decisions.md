# ADR 0177 — Notifications for waiting requests: decisions the issue left open

## Status

Accepted · Issue: #1709 · Spec 0119, Spec 0028

## Context

Issue #1709 asks for one mechanism that tells the user about every request that waits for them while the window is in the background. The issue fixes the trait, the kinds, the settings and the activation path, but leaves a few calls open.

## Decision

- **Provider confirmations have their own category.** A confirmation the AI provider asks for itself is reported as an action confirmation of category `Provider`. The app does not know whether it is about a command or a file, so the text says "action" and never guesses.
- **Source `App` for requests nobody proposed.** The issue names AI chat or an MCP client as source. Host key checks, login prompts and note suggestions after a disconnect come from the app itself, so they carry source `App`; note suggestions use `AiChat` because the AI produced them. `App` and `AiChat` add nothing to the text.
- **The foreground check happens when the request starts.** A request that starts while the window is in the foreground does not notify, even if the window goes to the background a moment later. A request that is already waiting when the window leaves is not announced afterwards. This keeps the notifier a pure observer with one decision point; the user who just looked at the request knows about it. Attention that was asked for is cleared when the window comes to the front or the last request ends.
- **The MCP-only notification is gone, also on Android.** `notify_pending_confirmation` is removed as the issue demands. On Android the new notifier is a no-op, so waiting MCP actions no longer produce an OS notification there. The issue states the no-op for Android explicitly; a notification backend for Android is follow-up work.
- **Text per UI language lives in the app shell.** Every UI language has fixed templates (`{c}` category, `{s}` server, `{n}` client) so nothing but the kind, the server name and the client name can reach the text. Names are cleaned with the deceptive-Unicode set of the filter engine (re-used, not copied), only an allow-list of characters stays (letters and digits of any script, space, a few ASCII marks; no quotes, brackets or combining marks), and on Linux the markup characters of the freedesktop body are escaped.
- **The MCP client name goes last, without a closing character.** Letters that look like an apostrophe or bracket cannot all be enumerated (three review rounds of ever-longer lists), so the cleaning stays basic and the layout removes the attack class: each `via_named` template ends with `{n}` (checked by a test for every language), so nothing the app writes follows the name and it cannot imitate the end of its own quote. Residual risk: a name can still read like a misleading short sentence of its own (it may contain `.`, `,`, `:` and single spaces; runs of spaces are collapsed so it cannot fake a separate line), but it cannot continue or close text of the app. This residual risk is accepted; punctuation stays. The notification cannot approve anything; approval stays in the app.
- **Settings sit in "Sessions & Data".** The two switches live next to the other session behaviour (auto reconnect, chat retention), the category that ADR 0041 allows for such settings, as separate `ui` preferences with default on.

## Consequences

- A user who has the window in the background sees one notification per waiting request, with no content in it.
- Android users lose the old MCP notification until an Android backend exists.
- Delivered notifications are not removed and clicks do not reach the app yet; the platform backends of the follow-up issues replace the plugin implementation behind `NotificationBackend`.
