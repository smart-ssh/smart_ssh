// Issue #1663 (Spec 0118): the action card's "formatted / original" choice.
// One global UI preference in the settings store, like the other remembered
// UI choices; default: formatted.
import { useEffect, useSyncExternalStore } from "react";
import { setUiPreference, settingsStore } from "../i18n";

/** Registered as a `Bool` in the backend's `UiPreferenceRegistry`. */
export const COMMAND_FORMATTED_KEY = "commandFormatted";

let formatted = true;
let loaded: Promise<void> | null = null;
let chosen = false;
const listeners = new Set<() => void>();

function emit(): void {
  listeners.forEach((l) => l());
}

/** Reads the stored choice once; only an explicit `false` selects the original. */
function ensureLoaded(): Promise<void> {
  loaded ??= Promise.resolve()
    .then(() => settingsStore())
    .then((store) => store.get<unknown>(COMMAND_FORMATTED_KEY))
    .then((value) => {
      // A choice made before the store answered wins over the stored one.
      if (value === false && !chosen) {
        formatted = false;
        emit();
      }
    })
    .catch((err: unknown) => {
      loaded = null;
      console.error("Command display preference could not be read:", err);
    });
  return loaded;
}

export async function setCommandFormatted(value: boolean): Promise<void> {
  // The choice applies at once; a failed save only loses it at the next start.
  formatted = value;
  chosen = true;
  loaded ??= Promise.resolve();
  emit();
  try {
    await setUiPreference(COMMAND_FORMATTED_KEY, value);
  } catch (err) {
    console.error("Command display preference could not be saved:", err);
  }
}

/** Test hook: back to the default, forget what was loaded. */
export function resetCommandFormattedForTests(): void {
  formatted = true;
  chosen = false;
  loaded = null;
  emit();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** `true` (formatted, one command per line) unless the user chose the original. */
export function useCommandFormatted(): boolean {
  useEffect(() => {
    void ensureLoaded();
  }, []);
  return useSyncExternalStore(subscribe, () => formatted);
}
