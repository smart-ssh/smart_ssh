// Spec 0054, part 3: a recursive action that ran on the server as one
// command has no count; a tree that changed during it is reported translated.
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { sftpChmod, sftpElevationAllowed, sftpList, sftpStartDirectory } from "../api/api";
import { showToast } from "../buses/toastBus";
import { testI18n } from "../testI18n";
import type { RemoteEntryDto } from "../api/types";
import { FileBrowserPanel } from "./FileBrowserPanel";

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    sftpList: vi.fn(),
    sftpStartDirectory: vi.fn(),
    sessionIsRoot: vi.fn(() => Promise.resolve(false)),
    sftpDelete: vi.fn(),
    sftpDeletePreview: vi.fn(),
    sftpDownload: vi.fn(),
    sftpDownloadDefault: vi.fn(),
    sftpDownloadDir: vi.fn(),
    sftpElevationDisable: vi.fn(() => Promise.resolve({ disabled: true, runningOperations: [] })),
    sftpCancelTransfer: vi.fn(() => Promise.resolve(true)),
    sftpElevationEnable: vi.fn(),
    sftpElevationStatus: vi.fn(() => Promise.resolve(null)),
    sftpMkdir: vi.fn(),
    sftpReadText: vi.fn(),
    sftpRename: vi.fn(),
    sftpUpload: vi.fn(),
    sftpExists: vi.fn(),
    sftpChmod: vi.fn(),
    sftpChown: vi.fn(),
    readLocalTextPreview: vi.fn(),
    sftpStat: vi.fn(),
    sftpOpenForEditing: vi.fn(),
    localFileMtime: vi.fn(),
    closeEditSession: vi.fn(),
    readEditCopyText: vi.fn(),
    writeEditCopyText: vi.fn(),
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

vi.mock("@tauri-apps/plugin-opener", () => ({
  openPath: vi.fn(),
  revealItemInDir: vi.fn(() => Promise.resolve()),
}));

vi.mock("../buses/toastBus", () => ({
  showToast: vi.fn(),
}));

vi.mock("../settings/fileTypeSettings", () => ({
  loadFileTypeApps: vi.fn(() => Promise.resolve({})),
  appForFileName: () => null,
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: vi.fn(() => Promise.resolve(() => {})),
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("../settings/layoutSettings", () => ({
  loadFileManagerColumnWidths: vi.fn(() => Promise.resolve({})),
  saveFileManagerColumnWidths: vi.fn(() => Promise.resolve()),
  loadHiddenFileColumns: vi.fn(() => Promise.resolve([])),
  saveHiddenFileColumns: vi.fn(() => Promise.resolve()),
  loadFileManagerSort: vi.fn(() => Promise.resolve(null)),
  saveFileManagerSort: vi.fn(() => Promise.resolve()),
}));

const dirEntry: RemoteEntryDto = {
  name: "logs",
  path: "logs",
  isDir: true,
  size: 0,
  permissions: "rwxr-xr-x",
  modified: null,
  permissionsOctal: 0o644,
  uid: 1000,
  gid: 1000,
  owner: null,
  group: null, isSymlink: false, linkTarget: null, linkKind: null,
};

const lastToast = () => vi.mocked(showToast).mock.calls.at(-1)?.[0];

async function chmodRecursively() {
  render(
    <I18nextProvider i18n={testI18n}>
      <FileBrowserPanel sessionId="session-1" isVisible={true} />
    </I18nextProvider>,
  );
  await screen.findByText(/logs/);
  fireEvent.click(screen.getByRole("button", { name: /^(Aktionen|Actions): / }));
  fireEvent.click(screen.getByText("Rechte bearbeiten…"));
  const recursiveLabel = await screen.findByText(/Rekursiv/);
  fireEvent.click(recursiveLabel.closest("label")!.querySelector("input")!);
  fireEvent.click(screen.getByText("Übernehmen"));
}

describe("FileBrowserPanel recursive actions on the server (spec 0054, part 3)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(sftpStartDirectory).mockResolvedValue({ path: ".", missingDirectory: null });
    vi.mocked(sftpElevationAllowed).mockResolvedValue(false);
    vi.mocked(sftpList).mockResolvedValue([dirEntry]);
  });

  it("a recursive chmod without a count reports the mode without a number", async () => {
    vi.mocked(sftpChmod).mockResolvedValue(0);
    await chmodRecursively();
    await waitFor(() =>
      expect(lastToast()).toMatchObject({ kind: "success", message: "Rechte von „logs“ auf 644 gesetzt" }),
    );
  });

  it("a recursive chmod with a count reports the number of entries", async () => {
    vi.mocked(sftpChmod).mockResolvedValue(2);
    await chmodRecursively();
    await waitFor(() =>
      expect(lastToast()).toMatchObject({
        kind: "success",
        message: "Rechte auf 644 gesetzt — 2 Einträge in „logs“",
      }),
    );
  });

  it("a tree that changed during the action is reported translated", async () => {
    vi.mocked(sftpChmod).mockRejectedValue({ message: "backend text", code: "SSH_SFTP_TREE_CHANGED" });
    await chmodRecursively();
    await waitFor(() =>
      expect(lastToast()).toMatchObject({
        kind: "error",
        message: expect.stringMatching(
          /^Rechte von „logs“ konnten nicht gesetzt werden: Der Ordner hat sich während der Aktion verändert/,
        ),
      }),
    );
  });
});
