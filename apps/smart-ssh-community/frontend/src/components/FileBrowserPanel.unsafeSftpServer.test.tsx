// Spec 0067, A3: the confirmation before an unsafe sftp-server starts the
// elevated mode, wired through the panel (Cancel/Escape start nothing).
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { sftpElevationAllowed, sftpElevationEnable, sftpList, sftpStartDirectory } from "../api/api";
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

const fileEntry: RemoteEntryDto = {
  name: "a.txt",
  path: "a.txt",
  isDir: false,
  size: 3,
  permissions: "rw-r--r--",
  modified: null,
  permissionsOctal: 0o644,
  uid: 1000,
  gid: 1000,
  owner: null,
  group: null, isSymlink: false, linkTarget: null, linkKind: null,
};

const renderPanel = () =>
  render(
    <I18nextProvider i18n={testI18n}>
      <FileBrowserPanel sessionId="session-1" isVisible={true} />
    </I18nextProvider>,
  );

describe("FileBrowserPanel unsafe sftp-server confirmation (Spec 0067, A3)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(sftpStartDirectory).mockResolvedValue({ path: ".", missingDirectory: null });
    vi.mocked(sftpList).mockResolvedValue([fileEntry]);
    vi.mocked(sftpElevationAllowed).mockResolvedValue(true);
  });

    const unsafeResult = {
      warning: null, runningOperations: [], serverLogging: false, sudoAuth: null,
      active: false, targetUser: "root", sftpServerPath: "/usr/lib/openssh/sftp-server", failure: null,
      unsafeSftpServerConfirmation: "/usr/lib/openssh", unsafeSftpServerAuth: "password", unsafeSftpServerKind: "checkFailed",
    };
    const openPrompt = async () => {
      vi.mocked(sftpElevationEnable).mockResolvedValue(unsafeResult);
      renderPanel();
      await screen.findByText(/a\.txt/);
      fireEvent.click(await screen.findByRole("button", { name: /Erhöhte Rechte/ }));
      return screen.findByRole("alertdialog");
    };

    it("names the sudo mode and marks a changed mode on the next dialog", async () => {
      const dialog = await openPrompt();
      expect(within(dialog).getByTestId("unsafe-sftp-server-auth")).toHaveTextContent(/gespeicherten sudo-Passwort/);
      expect(within(dialog).queryByTestId("unsafe-sftp-server-auth-changed")).not.toBeInTheDocument();
      vi.mocked(sftpElevationEnable).mockResolvedValue({ ...unsafeResult, unsafeSftpServerAuth: "nopasswd" });
      fireEvent.click(within(dialog).getByRole("button", { name: "Trotzdem starten" }));
      await waitFor(() => expect(sftpElevationEnable).toHaveBeenCalledTimes(2));
      const second = await screen.findByTestId("unsafe-sftp-server-auth-changed");
      expect(second).toHaveTextContent(/gespeicherten sudo-Passwort/);
      expect(screen.getByTestId("unsafe-sftp-server-auth")).toHaveTextContent(/ohne Passwort/);
    });

    it("Cancel and Escape start nothing", { timeout: 15000 }, async () => {
      const dialog = await openPrompt();
      expect(sftpElevationEnable).toHaveBeenCalledTimes(1);
      fireEvent.click(within(dialog).getByRole("button", { name: "Abbrechen" }));
      await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
      expect(sftpElevationEnable).toHaveBeenCalledTimes(1);
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();

      fireEvent.click(await screen.findByRole("button", { name: /Erhöhte Rechte/ }));
      const second = await screen.findByRole("alertdialog");
      // The dialog's Escape listener is attached in an effect; its initial focus
      // lands in the same effect pass, so wait for it before pressing Escape.
      const cancel = within(second).getByRole("button", { name: "Abbrechen" });
      await waitFor(() => expect(cancel).toHaveFocus());
      fireEvent.keyDown(cancel, { key: "Escape" });
      await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
      expect(sftpElevationEnable).toHaveBeenCalledTimes(2);
      expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    });

    it("'Trotzdem starten' repeats the call exactly once with the shown path and auth mode", async () => {
      const dialog = await openPrompt();
      vi.mocked(sftpElevationEnable).mockResolvedValue({ ...unsafeResult, active: true, unsafeSftpServerConfirmation: null, unsafeSftpServerAuth: null });
      const start = within(dialog).getByRole("button", { name: "Trotzdem starten" });
      act(() => {
        start.click();
        start.click();
      });
      await screen.findByRole("alert");
      expect(sftpElevationEnable).toHaveBeenCalledTimes(2);
      expect(sftpElevationEnable).toHaveBeenLastCalledWith("session-1", "root", false, {
        path: "/usr/lib/openssh",
        sudoAuth: "password",
        kind: "checkFailed",
      });
    });
});
