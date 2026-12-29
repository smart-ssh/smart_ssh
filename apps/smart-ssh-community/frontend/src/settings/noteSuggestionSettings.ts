import { setUiPreference, settingsStore } from "../i18n";

/** Issue #2120, Spec 0010 §4: switch "Suggest note changes when a tab is
 * closed". The backend reads the same key at every close
 * (`app_shell::note_suggestion_setting::NOTE_SUGGESTION_ON_DISCONNECT_KEY`), so a
 * change applies from the next close on. A missing or non-boolean value
 * means the default: on. */
const KEY = "noteSuggestionOnDisconnect";

export async function loadNoteSuggestionOnDisconnect(): Promise<boolean> {
  const store = await settingsStore();
  return (await store.get<unknown>(KEY)) !== false;
}

export async function saveNoteSuggestionOnDisconnect(enabled: boolean): Promise<void> {
  await setUiPreference(KEY, enabled);
}
