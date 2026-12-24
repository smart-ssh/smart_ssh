// confirmAction through the public import surface (issue #2114). The dialog is
// shown by the app command (issue #2271), so a `%` in the text reaches it unchanged.
import { beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock, Channel: class {} }));

import { confirmAction, type ConfirmTexts } from "./public-api";

const texts: ConfirmTexts = { title: "T", message: "M", okLabel: "Yes", cancelLabel: "No" };

describe("public API confirmAction", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    vi.spyOn(console, "error").mockImplementation(() => {});
  });

  it("passes title, message and both labels on unchanged and resolves true on OK", async () => {
    invokeMock.mockResolvedValue(true);
    const message = "Upload 100%.txt and %s %% to /a%20b?";
    await expect(confirmAction({ ...texts, message })).resolves.toBe(true);
    expect(invokeMock).toHaveBeenCalledWith("confirm_native_dialog", {
      request: { title: "T", message, okLabel: "Yes", cancelLabel: "No" },
    });
  });

  it("resolves false on cancel", async () => {
    invokeMock.mockResolvedValue(false);
    await expect(confirmAction(texts)).resolves.toBe(false);
  });

  it("resolves false when the command fails", async () => {
    invokeMock.mockRejectedValue(new Error("no dialog"));
    await expect(confirmAction(texts)).resolves.toBe(false);
  });
});
