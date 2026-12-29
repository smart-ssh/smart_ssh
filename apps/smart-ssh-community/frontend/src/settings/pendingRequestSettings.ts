import { setUiPreference, settingsStore } from "../i18n";

/** Issue #1709, Spec 0119: the two switches for requests that wait for the
 * user while the window is in the background. The backend reads the same keys
 * (`pending_request_notifications::settings`), so a change applies to the next
 * request. A missing or non-boolean value means the default: on. */
export type PendingRequestSetting = "notifyPendingRequests" | "attentionOnPendingRequests";

export async function loadPendingRequestSetting(key: PendingRequestSetting): Promise<boolean> {
  const store = await settingsStore();
  return (await store.get<unknown>(key)) !== false;
}

export async function savePendingRequestSetting(
  key: PendingRequestSetting,
  enabled: boolean,
): Promise<void> {
  await setUiPreference(key, enabled);
}
