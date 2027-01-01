// Issue #2270: uploads and renames in the file browser — the existence check
// and the exclusive create of the backend.
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";

import {
  pickUploadFiles,
  pickUploadFolder,
  readLocalTextPreview,
  sftpElevationEnable,
  sftpExists,
  sftpList,
  sftpOverwritePreview,
  sftpReadText,
  sftpRename,
  sftpUpload,
  sftpUploadFolder,
  sftpUploadFolderPreview,
} from "../api/api";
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
    commandErrorMessage: (err: unknown) =>
      typeof err === "object" && err !== null && "message" in err
        ? String((err as { message: unknown }).message)
        : String(err),
    commandErrorCode: (err: unknown) =>
      typeof err === "object" && err !== null && "code" in err
        ? String((err as { code: unknown }).code)
        : null,
    sftpElevationDisable: vi.fn(() =>
      Promise.resolve({ disabled: true, runningOperations: [] }),
    ),
    sftpElevationStatus: vi.fn(() => Promise.resolve(null)),
    claimDroppedPaths: vi.fn(() => Promise.resolve([])),
    clipboardHasFiles: vi.fn(() => Promise.resolve(false)),
    sftpLocalPathsAreFolders: vi.fn((_s: string, paths: string[]) =>
      Promise.resolve(paths.map(() => false)),
    ),
    sessionIsRoot: vi.fn(() => Promise.resolve(false)),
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
  getCurrentWebview: () => ({
    onDragDropEvent: vi.fn(() => Promise.resolve(() => {})),
  }),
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
  size: 1024,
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

describe("FileBrowserPanel upload and rename checks (issue #2270)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  // Issue #2270: the check said "free", but the name was taken before the
  // upload created the file: the backend refuses without changing anything
  // and the user gets the usual overwrite preview instead of an error.
  it("a name taken after the check shows the overwrite preview, not an error", async () => {
    vi.mocked(sftpList).mockResolvedValue([fileEntry]);
    vi.mocked(loadFileManagerColumnWidths).mockResolvedValue({});
    vi.mocked(sftpExists).mockResolvedValue(false);
    vi.mocked(sftpUpload).mockRejectedValueOnce({
      message: "roh",
      code: "SSH_SFTP_ALREADY_EXISTS",
    });
    vi.mocked(readLocalTextPreview).mockResolvedValue({ text: "neu", size: 3 });
    vi.mocked(sftpReadText).mockResolvedValue("alt");
    vi.mocked(pickUploadFiles).mockResolvedValue(["/local/a.txt"]);

    renderPanel();
    await screen.findByText(/a\.txt/);
    fireEvent.click(screen.getByText("Hochladen"));

    expect(await screen.findByText("Datei überschreiben?")).toBeVisible();
    expect(sftpUpload).toHaveBeenCalledTimes(1);
    expect(sftpUpload).toHaveBeenCalledWith(
      "session-1",
      "/local/a.txt",
      "a.txt",
      null,
    );
    expect(screen.queryByText(/fehlgeschlagen/)).not.toBeInTheDocument();

    vi.mocked(sftpUpload).mockResolvedValue(undefined);
    fireEvent.click(screen.getByText("Überschreiben"));
    await waitFor(() =>
      expect(sftpUpload).toHaveBeenLastCalledWith(
        "session-1",
        "/local/a.txt",
        "a.txt",
        null,
        { linkTarget: null, inPlace: false },
      ),
    );
  });

  // Issue #2275: what the dialog showed goes to the upload.
  it("shows the link target and the in-place write and confirms the upload with them", async () => {
    const overwrite = { linkTarget: "/x", inPlace: true };
    vi.mocked(sftpList).mockResolvedValue([fileEntry]);
    vi.mocked(loadFileManagerColumnWidths).mockResolvedValue({});
    vi.mocked(sftpExists).mockResolvedValue(true);
    vi.mocked(sftpOverwritePreview).mockResolvedValue(overwrite);
    vi.mocked(sftpUpload).mockResolvedValue(undefined);
    vi.mocked(readLocalTextPreview).mockResolvedValue({ text: "neu", size: 3 });
    vi.mocked(sftpReadText).mockResolvedValue("alt");
    vi.mocked(pickUploadFiles).mockResolvedValue(["/local/a.txt"]);

    renderPanel();
    await screen.findByText(/a\.txt/);
    fireEvent.click(screen.getByText("Hochladen"));

    expect(await screen.findByText(testI18n.t("fileBrowser.overwriteLink"))).toBeVisible();
    expect(screen.getByText("/x")).toBeVisible();
    expect(screen.getByText(testI18n.t("fileBrowser.overwriteInPlace"))).toBeVisible();
    fireEvent.click(screen.getByText("Überschreiben"));

    await waitFor(() =>
      expect(sftpUpload).toHaveBeenCalledWith(
        "session-1",
        "/local/a.txt",
        "a.txt",
        null,
        overwrite,
      ),
    );
  });

  // Issue #2275: the preview refuses what would not be uploaded.
  it("a refused overwrite preview opens no dialog and names the reason", async () => {
    vi.mocked(sftpList).mockResolvedValue([fileEntry]);
    vi.mocked(loadFileManagerColumnWidths).mockResolvedValue({});
    vi.mocked(sftpExists).mockResolvedValue(true);
    vi.mocked(sftpOverwritePreview).mockRejectedValue({
      message: "roh",
      code: "SFTP_REPLACE_LINK_UNRESOLVED",
    });
    vi.mocked(pickUploadFiles).mockResolvedValue(["/local/a.txt"]);

    renderPanel();
    await screen.findByText(/a\.txt/);
    fireEvent.click(screen.getByText("Hochladen"));

    await waitFor(() =>
      expect(showToast).toHaveBeenCalledWith(
        expect.objectContaining({
          kind: "error",
          message: expect.stringContaining(
            testI18n.t("errors.SFTP_REPLACE_LINK_UNRESOLVED"),
          ),
        }),
      ),
    );
    expect(sftpUpload).not.toHaveBeenCalled();
    expect(screen.queryByText("Datei überschreiben?")).not.toBeInTheDocument();
  });

  it("an existence check that fails uploads nothing and reports the failure", async () => {
    vi.mocked(sftpList).mockResolvedValue([fileEntry]);
    vi.mocked(loadFileManagerColumnWidths).mockResolvedValue({});
    vi.mocked(sftpExists).mockRejectedValue({
      message: "roh",
      code: "SSH_SFTP_PERMISSION_DENIED",
    });
    vi.mocked(pickUploadFiles).mockResolvedValue(["/local/new.txt"]);

    renderPanel();
    await screen.findByText(/a\.txt/);
    fireEvent.click(screen.getByText("Hochladen"));

    await waitFor(() =>
      expect(showToast).toHaveBeenCalledWith(
        expect.objectContaining({ kind: "error" }),
      ),
    );
    expect(sftpUpload).not.toHaveBeenCalled();
    expect(screen.queryByText("Datei überschreiben?")).not.toBeInTheDocument();
  });

  it("a rename whose existence check fails renames nothing and reports the failure", async () => {
    vi.mocked(sftpList).mockResolvedValue([fileEntry]);
    vi.mocked(loadFileManagerColumnWidths).mockResolvedValue({});
    vi.mocked(sftpExists).mockRejectedValue({
      message: "roh",
      code: "SSH_SFTP_PERMISSION_DENIED",
    });

    renderPanel();
    await screen.findByText(/a\.txt/);
    fireEvent.click(
      screen.getByRole("button", { name: /^(Aktionen|Actions): / }),
    );
    fireEvent.click(screen.getByText("Umbenennen"));
    fireEvent.change(screen.getByDisplayValue("a.txt"), {
      target: { value: "b.txt" },
    });
    fireEvent.click(screen.getByText("Übernehmen"));

    await waitFor(() =>
      expect(showToast).toHaveBeenCalledWith(
        expect.objectContaining({ kind: "error" }),
      ),
    );
    expect(sftpRename).not.toHaveBeenCalled();
    expect(
      screen.queryByText("Ziel existiert bereits"),
    ).not.toBeInTheDocument();
  });

  // Issue #2270: the refusal of an elevated folder upload is shown in the
  // user's language, not as the backend's English message.
  it("a refused elevated folder upload names the reason in the user's language", async () => {
    vi.mocked(sftpList).mockResolvedValue([fileEntry]);
    vi.mocked(loadFileManagerColumnWidths).mockResolvedValue({});
    vi.mocked(pickUploadFolder).mockResolvedValue("/local/site");
    vi.mocked(sftpUploadFolderPreview).mockRejectedValue({
      message: "roh",
      code: "SFTP_UPLOAD_FOLDER_NOT_PRIVATE",
    });

    renderPanel();
    await screen.findByText(/a\.txt/);
    fireEvent.click(screen.getByText("Ordner hochladen"));

    await waitFor(() =>
      expect(showToast).toHaveBeenCalledWith(
        expect.objectContaining({
          kind: "error",
          message: expect.stringContaining("wo kein anderer Benutzer schreiben kann"),
        }),
      ),
    );
  });

  // The refusal advises uploading without elevated rights: no "(as root)".
  it("the refusal in elevated mode carries no elevated-mode suffix", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValue({
      active: true,
      targetUser: "root",
      sftpServerPath: null,
      warning: null,
      runningOperations: [],
      serverLogging: false,
      sudoAuth: "nopasswd",
      failure: null,
      unsafeSftpServerConfirmation: null,
      unsafeSftpServerAuth: null,
      unsafeSftpServerKind: null,
    });
    vi.mocked(sftpList).mockResolvedValue([fileEntry]);
    vi.mocked(loadFileManagerColumnWidths).mockResolvedValue({});
    vi.mocked(pickUploadFolder).mockResolvedValue("/local/site");
    vi.mocked(sftpUploadFolderPreview).mockRejectedValue({
      message: "roh",
      code: "SFTP_UPLOAD_FOLDER_NOT_PRIVATE",
    });

    renderPanel();
    await screen.findByText(/a\.txt/);
    fireEvent.click(screen.getByRole("button", { name: /Erhöhte Rechte/ }));
    await screen.findByText(/als root/i);
    fireEvent.click(screen.getByText("Ordner hochladen"));

    await waitFor(() => expect(showToast).toHaveBeenCalled());
    const [{ message }] = vi.mocked(showToast).mock.calls[0];
    expect(message).toContain("wo kein anderer Benutzer schreiben kann");
    expect(message).not.toContain(testI18n.t("fileToasts.asElevated", { user: "root" }));
  });

  // A folder refused while the upload runs ends up in the summary dialog.
  it("a refused entry of a folder upload is translated in the summary", async () => {
    vi.mocked(sftpList).mockResolvedValue([fileEntry]);
    vi.mocked(loadFileManagerColumnWidths).mockResolvedValue({});
    vi.mocked(pickUploadFolder).mockResolvedValue("/local/site");
    vi.mocked(sftpUploadFolderPreview).mockResolvedValue({
      folderName: "site",
      fileCount: 1,
      folderCount: 1,
      overwrites: [],
      skipped: [],
    });
    vi.mocked(sftpUploadFolder).mockResolvedValue({
      folderName: "site",
      filesUploaded: 0,
      foldersCreated: 1,
      notAttempted: 0,
      skipped: [],
      failed: [
        { path: "sub/a.txt", error: "raw", errorCode: "SFTP_UPLOAD_FOLDER_NOT_PRIVATE" },
      ],
    });

    renderPanel();
    await screen.findByText(/a\.txt/);
    fireEvent.click(screen.getByText("Ordner hochladen"));

    expect(
      await screen.findByText(/Ein anderer Benutzer kann in den Ordner dieses Eintrags oder/),
    ).toBeVisible();
    expect(screen.queryByText(/raw/)).not.toBeInTheDocument();
  });
});
