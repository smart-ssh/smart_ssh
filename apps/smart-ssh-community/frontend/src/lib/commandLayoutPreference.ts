// Issue #1663: the action card's "formatted / original" choice. One global,
// remembered frontend preference (default: formatted), mirrored into
// `localStorage` like the theme cache so it survives an app restart.
import { useSyncExternalStore } from "react";

export const COMMAND_FORMATTED_KEY = "smart-ssh.commandFormatted";

const listeners = new Set<() => void>();

/** `true` (formatted, one command per line) unless the user chose the original. */
export function getCommandFormatted(): boolean {
  try {
    return window.localStorage.getItem(COMMAND_FORMATTED_KEY) !== "false";
  } catch {
    return true;
  }
}

export function setCommandFormatted(formatted: boolean): void {
  try {
    window.localStorage.setItem(COMMAND_FORMATTED_KEY, String(formatted));
  } catch (err) {
    // Display preference only: the choice still applies until the next start.
    console.error("Command display preference could not be saved:", err);
  }
  listeners.forEach((l) => l());
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  window.addEventListener("storage", listener);
  return () => {
    listeners.delete(listener);
    window.removeEventListener("storage", listener);
  };
}

export function useCommandFormatted(): boolean {
  return useSyncExternalStore(subscribe, getCommandFormatted);
}
