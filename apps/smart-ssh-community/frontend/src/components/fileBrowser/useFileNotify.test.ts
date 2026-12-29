// Spec 0054, part 4: a failed file action names the reason in the app's
// language; the backend's refusal codes are translated, not shown raw.
import { renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { showToast } from "../../buses/toastBus";
import { testI18n } from "../../testI18n";
import { useFileNotify } from "./useFileNotify";

vi.mock("../../api/api", async () => (await import("../../test/apiMock")).createApiMock({}));
vi.mock("../../buses/toastBus", () => ({ showToast: vi.fn() }));
vi.mock("react-i18next", async (importOriginal) => ({
  ...(await importOriginal<typeof import("react-i18next")>()),
  useTranslation: () => ({ t: testI18n.getFixedT("en") }),
}));

describe("useFileNotify", () => {
  beforeEach(() => vi.mocked(showToast).mockClear());

  it("translates the error code of a failed action into the reason", () => {
    const { result } = renderHook(() => useFileNotify("s1", false, null, () => {}));
    result.current.notifyFailed("fileToasts.openLocallyFailed", "a.conf", {
      code: "EDIT_COPY_PROGRAM_REFUSED",
      message: "backend text",
    });
    const toast = vi.mocked(showToast).mock.calls[0][0];
    expect(toast.message).toContain("Settings → Files");
    expect(toast.message).not.toContain("backend text");
  });

  it("shows the no-program message with the hint to Settings → Files, not the launcher text", () => {
    const { result } = renderHook(() => useFileNotify("s1", false, null, () => {}));
    result.current.notifyFailed("fileToasts.openLocallyFailed", ".env.local", {
      code: "EDIT_COPY_NO_PROGRAM",
      message: "Launcher /usr/bin/open failed with ExitStatus(256)",
    });
    const toast = vi.mocked(showToast).mock.calls[0][0];
    expect(toast.message).toContain("No program on this computer opens this file type");
    expect(toast.message).toContain("Settings → Files");
    expect(toast.message).not.toContain("Launcher");
    expect(toast.message).not.toContain("ExitStatus");
  });

  it("falls back to the backend message for a code without a text", () => {
    const { result } = renderHook(() => useFileNotify("s1", false, null, () => {}));
    result.current.notifyFailed("fileToasts.openLocallyFailed", "a.conf", {
      code: "SOME_UNKNOWN_CODE",
      message: "backend text",
    });
    expect(vi.mocked(showToast).mock.calls[0][0].message).toContain("backend text");
  });
});
