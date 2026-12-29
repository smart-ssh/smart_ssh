# ADR 0186 — Native notifications for waiting requests on Linux and Windows: decisions the issue left open

## Status

Accepted · Issue: #1710 · Spec 0119 · extends ADR 0177

## Context

Issue #1710 replaces the plugin notification on Linux and Windows with a native one that can be removed again when its request ends and that routes a click to the request. The issue leaves the Windows API, the identity of the app and the failure behaviour open.

## Decision

- **Windows uses the `windows` crate (WinRT toasts) directly.** The notification plugin cannot remove a delivered toast or observe a click on desktop, and the WinRT calls needed (`ToastNotifier`, `ToastNotificationHistory`, the `Activated` event) are few. The crate is only a dependency of the Windows target.
- **The Tauri identifier is the AppUserModelID.** An installed build registers its identifier as AppUserModelID, so toasts show under the app's name and icon. A development build (`tauri::is_dev()`) has no such registration; there the plugin shows the notification (under the host's identity) and nothing is removed.
- **Each toast carries a tag per request and one fixed group.** One request is removed with its tag, all with the group, so toasts of other apps and of other requests stay.
- **Fallback per notification, logged once.** When a native notification cannot be shown (no notification service, a failing WinRT call, no AppUserModelID), that one notification goes to the plugin backend, and the reason is logged once per run, never with the text. A later notification tries the native path again. A notification shown by the fallback cannot be removed or clicked.
- **Linux sends in a supervised task.** `Notification::show` opens a D-Bus connection without a timeout, so a hung notification service must not stall a confirmation, host key or login prompt. The send runs asynchronously under the app's task supervisor and the fallback happens from there. If the request ends before the send completes, the late notification is closed at once instead of being kept.

## Consequences

- A request that ends while its notification is still being sent leaves no notification behind.
- A hung notification service delays or loses only the notification, never the request.
- Fallback notifications and development builds keep the behaviour of ADR 0177 (no removal, no click).
