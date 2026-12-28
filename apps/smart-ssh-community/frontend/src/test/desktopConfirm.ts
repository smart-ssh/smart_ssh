import { act, waitFor } from "@testing-library/react";
import { confirmNativeDialog } from "../api/api";
import { expect, vi } from "vitest";

/**
 * Makes the confirmation dialog answer `answer`. Test files that use this
 * mock `../api/api` (`createApiMock`), where `confirmNativeDialog` is the
 * app command behind `confirmAction`.
 *
 * `window.confirm` behaves as in the desktop app: it opens the same dialog
 * but returns without waiting for the answer, so code that still calls it
 * goes ahead in these tests, as it would in the app.
 */
export function answerConfirmDialog(answer: boolean): void {
  vi.mocked(confirmNativeDialog).mockResolvedValue(answer);
  // oxlint-disable-next-line no-restricted-properties -- the test double for the desktop `window.confirm`
  window.confirm = ((message?: string) =>
    confirmNativeDialog({ title: "", message: message ?? "", okLabel: "OK", cancelLabel: "Cancel" })) as unknown as typeof window.confirm;
}

/**
 * Waits until the dialog was shown and the code that awaited its answer has
 * finished: every pending promise callback runs before the zero-delay timer.
 */
export async function afterConfirmDialog(): Promise<void> {
  await waitFor(() => expect(confirmNativeDialog).toHaveBeenCalled());
  await act(() => new Promise<void>((resolve) => setTimeout(resolve, 0)));
}
