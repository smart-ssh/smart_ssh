// Issue #2225: a file name with a control character is reported with the
// translated text, not the backend message.
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { sftpCopyContent, sftpList } from "../api/api";
import { loadFileManagerColumnWidths } from "../settings/layoutSettings";
import { showToast } from "../buses/toastBus";
import { testI18n } from "../testI18n";
import type { RemoteEntryDto } from "../api/types";
import { FileBrowserPanel } from "./FileBrowserPanel";

if (!Element.prototype.setPointerCapture) {
  Element.prototype.setPointerCapture = () => {};
  Element.prototype.releasePointerCapture = () => {};
}

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    sessionIsRoot: vi.fn(() => Promise.resolve(false)),
    sftpElevationDisable: vi.fn(() => Promise.resolve({ disabled: true, runningOperations: [] })),
    claimDroppedPaths: vi.fn(() => Promise.resolve([])),
    sftpElevationStatus: vi.fn(() => Promise.resolve(null)),
    clipboardHasFiles: vi.fn(() => Promise.resolve(false)),
  }),
);

vi.mock("../api/events", () => ({
  onConnectionStatusChanged: vi.fn(() => Promise.resolve(() => {})),
  onSftpTransferStarted: vi.fn(() => Promise.resolve(() => {})),
  onElevationAutoDisabled: vi.fn(() => Promise.resolve(() => {})),
  onElevationRevokedByProfile: vi.fn(() => Promise.resolve(() => {})),
  onSftpTransferFinished: vi.fn(() => Promise.resolve(() => {})),
  onSftpTransferProgress: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({ onDragDropEvent: vi.fn(() => Promise.resolve(() => {})) }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
vi.mock("@tauri-apps/plugin-opener", () => ({
  openPath: vi.fn(),
  revealItemInDir: vi.fn(() => Promise.resolve()),
}));
vi.mock("../buses/toastBus", () => ({ showToast: vi.fn() }));
vi.mock("../settings/fileTypeSettings", () => ({
  loadFileTypeApps: vi.fn(() => Promise.resolve({})),
  appForFileName: () => null,
}));
vi.mock("../settings/layoutSettings", () => ({
  loadFileManagerColumnWidths: vi.fn(() => Promise.resolve({})),
  saveFileManagerColumnWidths: vi.fn(() => Promise.resolve()),
  loadHiddenFileColumns: vi.fn(() => Promise.resolve([])),
  saveHiddenFileColumns: vi.fn(() => Promise.resolve()),
  loadFileManagerSort: vi.fn(() => Promise.resolve(null)),
  saveFileManagerSort: vi.fn(() => Promise.resolve()),
}));

const fileEntry: RemoteEntryDto = {
  name: "a.txt",
  path: "a.txt",
  isDir: false,
  size: 1,
  permissions: "rw-r--r--",
  modified: null,
  permissionsOctal: 0o644,
  uid: 1000,
  gid: 1000,
  owner: null,
  group: null,
  isSymlink: false,
  linkTarget: null,
  linkKind: null,
};

function renderPanel() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <FileBrowserPanel sessionId="session-1" isVisible={true} />
    </I18nextProvider>,
  );
}

describe("FileBrowserPanel content copy errors (#2225)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it("shows the translated text for a file name with a control character, not the backend text", async () => {
    vi.mocked(sftpList).mockResolvedValue([fileEntry]);
    vi.mocked(loadFileManagerColumnWidths).mockResolvedValue({});
    vi.mocked(sftpCopyContent).mockRejectedValue({
      code: "SFTP_FILE_NAME_CONTROL_CHAR",
      message: "raw backend text: 'a\\x07b'",
    });

    renderPanel();
    await screen.findByText(/a\.txt/);
    fireEvent.click(screen.getByRole("button", { name: /^(Aktionen|Actions): / }));
    fireEvent.click(screen.getByText("Dateiinhalt kopieren"));

    await waitFor(() =>
      expect(showToast).toHaveBeenCalledWith(
        expect.objectContaining({
          kind: "error",
          message: expect.stringContaining("a\\x07b"),
        }),
      ),
    );
    expect(vi.mocked(showToast).mock.calls.at(-1)?.[0].message).not.toContain("raw backend text");
  });
});
