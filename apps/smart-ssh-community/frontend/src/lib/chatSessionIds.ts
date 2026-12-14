// Issue #611: the persisted chat session id of each runtime session, fed by
// `chat-session-changed` (sent at connect/resume, after a reconnect and after
// "New Chat") and by `list_sessions` after a reload. Kept outside the tab
// state because the event for a new session arrives before its tab turns
// into the connected session tab.
import { useSyncExternalStore } from "react";

const ids = new Map<string, string | null>();
const listeners = new Set<() => void>();

/** Stores the chat session id of a runtime session (`null` = none) and notifies subscribers when it changed. */
export function setChatSessionId(sessionId: string, chatSessionId: string | null): void {
  if (ids.has(sessionId) && ids.get(sessionId) === chatSessionId) return;
  ids.set(sessionId, chatSessionId);
  for (const listener of Array.from(listeners)) listener();
}

/** The stored chat session id of a runtime session, `null` when unknown. */
export function getChatSessionId(sessionId: string): string | null {
  return ids.get(sessionId) ?? null;
}

/** Drops the entry of an ended runtime session. */
export function forgetChatSessionId(sessionId: string): void {
  if (ids.delete(sessionId)) for (const listener of Array.from(listeners)) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** Re-renders when the chat session id of `sessionId` changes. */
export function useChatSessionId(sessionId: string): string | null {
  return useSyncExternalStore(subscribe, () => getChatSessionId(sessionId));
}

/** Test-only: empties the store. */
export function resetChatSessionIdsForTests(): void {
  ids.clear();
}
