import { renderHook } from "@testing-library/react";
import type { ReactNode } from "react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { showToast } from "../../buses/toastBus";
import { testI18n } from "../../testI18n";
import { useFileNotify } from "./useFileNotify";

vi.mock("../../api/api", async () => (await import("../../test/apiMock")).createApiMock({ sftpElevationStatus: vi.fn(() => Promise.resolve("root")) }));
vi.mock("../../buses/toastBus", () => ({ showToast: vi.fn() }));

const wrapper = ({ children }: { children: ReactNode }) => (
  <I18nextProvider i18n={testI18n}>{children}</I18nextProvider>
);

describe("useFileNotify", () => {
  beforeEach(() => vi.mocked(showToast).mockClear());

  it("shows 'the tree changed' translated through its error code, other errors by their message (spec 0054, part 3)", () => {
    const { result } = renderHook(() => useFileNotify("s1", false, null, () => {}), { wrapper });
    const raw = "/srv/x führt nicht mehr an dieselbe Stelle im gewählten Ordner";

    result.current.notifyFailed("fileToasts.deleteFailed", "x", { code: "SSH_SFTP_TREE_CHANGED", message: raw });
    const treeToast = vi.mocked(showToast).mock.calls[0][0].message;
    expect(treeToast).toContain(testI18n.t("errors.SSH_SFTP_TREE_CHANGED"));
    expect(treeToast).not.toContain(raw);

    result.current.notifyFailed("fileToasts.deleteFailed", "x", { code: "SSH_CHANNEL_ERROR", message: "boom" });
    expect(vi.mocked(showToast).mock.calls[1][0].message).toContain("boom");
  });

  it("shows the translated text of a refused control character in a file name, with the name", () => {
    const { result } = renderHook(() => useFileNotify("s1", false, null, () => {}), { wrapper });
    const raw = "raw backend text: 'a\\x07b'";

    result.current.notifyFailed("fileToasts.copyFailed", "x", { code: "SFTP_FILE_NAME_CONTROL_CHAR", message: raw });
    const toast = vi.mocked(showToast).mock.calls[0][0].message;
    expect(toast).toContain(testI18n.t("errors.SFTP_FILE_NAME_CONTROL_CHAR"));
    expect(toast).toContain("a\\x07b");
    expect(toast).not.toContain("raw backend text");
  });

  it("shows the translated text of a refused file name, with the name (issue #2256)", () => {
    const { result } = renderHook(() => useFileNotify("s1", false, null, () => {}), { wrapper });
    const raw = "Unsafe file name from the server refused: 'a/b'";

    result.current.notifyFailed("fileToasts.downloadFailed", "x", { code: "SFTP_UNSAFE_FILE_NAME", message: raw });
    const toast = vi.mocked(showToast).mock.calls[0][0].message;
    expect(toast).toContain(testI18n.t("errors.SFTP_UNSAFE_FILE_NAME"));
    expect(toast).toContain("(a/b)");
    expect(toast).not.toContain("Unsafe file name from the server");
  });

  it("names a temporary file left on the server, escaped (issue #2275)", () => {
    const { result } = renderHook(() => useFileNotify("s1", false, null, () => {}), { wrapper });

    result.current.notifyFailed("fileToasts.uploadFailed", "x", {
      code: "SFTP_REPLACE_RENAME_FAILED",
      message: "raw",
      leftover_path: "/srv/.tmp\u200b",
    });

    expect(vi.mocked(showToast).mock.calls[0][0].message).toContain("/srv/.tmp\\u200b");
  });

  it("names no user on a refusal that advises uploading without elevated rights (issue #2275)", () => {
    const { result } = renderHook(() => useFileNotify("s1", true, "root", () => {}), { wrapper });
    const suffix = result.current.modeSuffix;
    expect(suffix).not.toBe("");

    result.current.notifyFailed("fileToasts.uploadFailed", "x", {
      code: "SFTP_REPLACE_ELEVATED_NOT_POSSIBLE",
      message: "raw",
    });

    expect(vi.mocked(showToast).mock.calls[0][0].message).not.toContain(suffix);
  });
});
