// confirmAction through the public import surface (issue #2114).
import { beforeEach, describe, expect, it, vi } from "vitest";

const confirmMock = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/plugin-dialog", () => ({ confirm: confirmMock }));

import { confirmAction, type ConfirmTexts } from "./public-api";

const texts: ConfirmTexts = { title: "T", message: "M", okLabel: "Yes", cancelLabel: "No" };

describe("public API confirmAction", () => {
  beforeEach(() => {
    confirmMock.mockReset();
    vi.spyOn(console, "error").mockImplementation(() => {});
  });

  it("passes title, message and both labels on and resolves true on OK", async () => {
    confirmMock.mockResolvedValue(true);
    await expect(confirmAction(texts)).resolves.toBe(true);
    expect(confirmMock).toHaveBeenCalledWith("M", {
      title: "T",
      kind: "warning",
      okLabel: "Yes",
      cancelLabel: "No",
    });
  });

  it("resolves false on cancel", async () => {
    confirmMock.mockResolvedValue(false);
    await expect(confirmAction(texts)).resolves.toBe(false);
  });

  it("resolves false when the dialog fails", async () => {
    confirmMock.mockRejectedValue(new Error("no dialog"));
    await expect(confirmAction(texts)).resolves.toBe(false);
  });
});
