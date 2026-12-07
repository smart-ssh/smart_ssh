import { act, waitFor } from "@testing-library/react";
import { confirm } from "@tauri-apps/plugin-dialog";
import { expect, vi } from "vitest";

/**
 * Makes the confirmation dialog answer `answer`. Test files that use this
 * mock the dialog plugin with `vi.mock("@tauri-apps/plugin-dialog", () => ({ confirm: vi.fn() }))`.
 *
 * `window.confirm` behaves as in the desktop app: it opens the same dialog
 * but returns without waiting for the answer, so code that still calls it
 * goes ahead in these tests, as it would in the app.
 */
export function answerConfirmDialog(answer: boolean): void {
  vi.mocked(confirm).mockResolvedValue(answer);
  // oxlint-disable-next-line no-restricted-properties -- the test double for the plugin's replacement
  window.confirm = ((message?: string) => confirm(message ?? "")) as unknown as typeof window.confirm;
}

/**
 * Waits until the dialog was shown and the code that awaited its answer has
 * finished: every pending promise callback runs before the zero-delay timer.
 */
export async function afterConfirmDialog(): Promise<void> {
  await waitFor(() => expect(confirm).toHaveBeenCalled());
  await act(() => new Promise<void>((resolve) => setTimeout(resolve, 0)));
}
