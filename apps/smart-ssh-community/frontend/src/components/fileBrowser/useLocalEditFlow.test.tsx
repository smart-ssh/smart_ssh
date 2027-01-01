// Issue #2275: what the edit-upload flow does with the overwrite preview.
import { act, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";

import {
  localFileMtime,
  readLocalTextPreview,
  sftpOpenForEditing,
  sftpOverwritePreview,
  sftpReadText,
  sftpStat,
  sftpUpload,
} from "../../api/api";
import { testI18n } from "../../testI18n";
import { useLocalEditFlow } from "./useLocalEditFlow";

vi.mock("../../api/api", async () =>
  (await import("../../test/apiMock")).createApiMock({
    commandErrorMessage: () => "raw",
    commandErrorCode: (err: unknown) => (err as { code?: string }).code ?? null,
    sftpOpenForEditing: vi.fn(),
    localFileMtime: vi.fn(),
    closeEditSession: vi.fn(() => Promise.resolve()),
    readLocalTextPreview: vi.fn(),
    sftpStat: vi.fn(),
    sftpReadText: vi.fn(),
    sftpUpload: vi.fn(),
    sftpOverwritePreview: vi.fn(),
  }),
);

vi.mock("../../settings/fileTypeSettings", () => ({
  loadFileTypeApps: vi.fn(() => Promise.resolve({})),
  appForFileName: () => null,
}));
vi.mock("../../buses/toastBus", () => ({ showToast: vi.fn() }));

const entry = {
  name: "nginx.conf",
  path: "/etc/nginx.conf",
  isDir: false,
  size: 100,
  permissions: "rw-r--r--",
  modified: null,
  permissionsOctal: 0o644,
  uid: null,
  gid: null,
  owner: null,
  group: null,
  isSymlink: false,
  linkTarget: null,
  linkKind: null,
};

/** The flow with the edit copy of `entry` already open. */
async function openedFlow() {
  const setError = vi.fn();
  const notifyOk = vi.fn();
  const view = renderHook(
    () =>
      useLocalEditFlow("session-1", {
        elevated: false,
        elevatedUser: null,
        channelUser: null,
        path: "/etc",
        load: vi.fn(),
        setError,
        notifyOk,
        notifyFailed: vi.fn(),
        closeMenu: vi.fn(),
        editUploadingNameRef: { current: null },
      }),
    {
      wrapper: ({ children }: { children: ReactNode }) => (
        <I18nextProvider i18n={testI18n}>{children}</I18nextProvider>
      ),
    },
  );
  act(() => view.result.current.handleOpenLocally(entry));
  await waitFor(() => expect(view.result.current.localEdit.session).not.toBeNull());
  return { ...view, setError };
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(sftpOpenForEditing).mockResolvedValue({
    localPath: "/tmp/edit/nginx.conf",
    remoteModified: null,
  });
  vi.mocked(localFileMtime).mockResolvedValue(null);
  vi.mocked(readLocalTextPreview).mockResolvedValue({ text: "neu", size: 3 });
  vi.mocked(sftpStat).mockResolvedValue(entry);
  vi.mocked(sftpReadText).mockResolvedValue("alt");
  vi.mocked(sftpUpload).mockResolvedValue(undefined);
});

describe("useLocalEditFlow overwrite preview", () => {
  it("offers what the preview said and confirms the upload with it", async () => {
    const overwrite = { linkTarget: "/x", inPlace: true };
    vi.mocked(sftpOverwritePreview).mockResolvedValue(overwrite);
    const { result } = await openedFlow();

    act(() => result.current.handleOfferEditUpload());
    await waitFor(() => expect(result.current.editUploadOffer?.overwrite).toEqual(overwrite));
    await act(async () => result.current.handleConfirmEditUpload());

    await waitFor(() =>
      expect(sftpUpload).toHaveBeenCalledWith(
        "session-1",
        "/tmp/edit/nginx.conf",
        "/etc/nginx.conf",
        null,
        overwrite,
      ),
    );
  });

  it("names a refused preview in the user's language and offers nothing", async () => {
    vi.mocked(sftpOverwritePreview).mockRejectedValue({ code: "SFTP_REPLACE_LINK_UNRESOLVED" });
    const { result, setError } = await openedFlow();

    act(() => result.current.handleOfferEditUpload());

    await waitFor(() =>
      expect(setError).toHaveBeenCalledWith(testI18n.t("errors.SFTP_REPLACE_LINK_UNRESOLVED")),
    );
    expect(result.current.editUploadOffer).toBeNull();
    expect(sftpUpload).not.toHaveBeenCalled();
  });
});
