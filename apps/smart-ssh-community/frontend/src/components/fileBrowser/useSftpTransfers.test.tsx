import { act, render, renderHook, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { sftpExists, sftpReadText, readLocalTextPreview, sftpUpload } from "../../api/api";
import {
  onSftpTransferFinished,
  onSftpTransferProgress,
  onSftpTransferStarted,
} from "../../api/events";
import { testI18n } from "../../testI18n";
import type {
  SftpTransferFinishedEvent,
  SftpTransferProgressEvent,
  SftpTransferStartedEvent,
} from "../../api/types";
import { TransferList } from "./TransferList";
import { useSftpTransfers } from "./useSftpTransfers";

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({ onDragDropEvent: vi.fn(() => Promise.resolve(() => {})) }),
}));
vi.mock("../../api/api", async () =>
  (await import("../../test/apiMock")).createApiMock({
    claimDroppedPaths: vi.fn(),
    pickUploadFiles: vi.fn(),
    pickUploadFolder: vi.fn(),
    readLocalTextPreview: vi.fn(),
    sftpExists: vi.fn(),
    sftpLocalPathsAreFolders: vi.fn(),
    sftpReadText: vi.fn(),
    sftpUpload: vi.fn(),
    sftpOverwritePreview: vi.fn(),
    sftpUploadFolder: vi.fn(),
    sftpUploadFolderPreview: vi.fn(),
  }),
);
vi.mock("../../api/events", () => ({
  onSftpTransferStarted: vi.fn(),
  onSftpTransferProgress: vi.fn(),
  onSftpTransferFinished: vi.fn(),
}));
vi.mock("../../buses/toastBus", () => ({ showToast: vi.fn() }));

type Handler<T> = (event: T) => void;
let started: Handler<SftpTransferStartedEvent>;
let progress: Handler<SftpTransferProgressEvent>;
let finished: Handler<SftpTransferFinishedEvent>;
const unlisten = vi.fn();

const wrapper = ({ children }: { children: ReactNode }) => (
  <I18nextProvider i18n={testI18n}>{children}</I18nextProvider>
);

const load = vi.fn();
const notifyOk = vi.fn();
const notifyFailed = vi.fn();

function setup(channelUser: string | null = null) {
  return renderHook(() => useTransfers(channelUser), { wrapper });
}

const stablePathRef = { current: "/home/u" };

function useTransfers(channelUser: string | null) {
  return useSftpTransfers("s1", {
    isVisible: false,
    panelRef: { current: null },
    channelUser,
    path: "/home/u",
    pathRef: stablePathRef,
    load,
    entries: [],
    notifyOk,
    notifyFailed,
    modeSuffix: "",
  });
}

const start = (sessionId: string, transferId: string) =>
  act(() =>
    started({ sessionId, transferId, kind: "upload", fileName: `${transferId}.txt`, totalBytes: 100 }),
  );

describe("useSftpTransfers", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(onSftpTransferStarted).mockImplementation((h) => {
      started = h;
      return Promise.resolve(unlisten);
    });
    vi.mocked(onSftpTransferProgress).mockImplementation((h) => {
      progress = h;
      return Promise.resolve(unlisten);
    });
    vi.mocked(onSftpTransferFinished).mockImplementation((h) => {
      finished = h;
      return Promise.resolve(unlisten);
    });
  });

  it("applies a progress event to the matching transfer only", () => {
    const { result } = setup();
    start("s1", "a");
    start("s1", "b");
    act(() => progress({ sessionId: "s1", transferId: "b", progress: { kind: "bytes", bytesDone: 40, totalBytes: 100, folder: null } }));
    const [a, b] = result.current.transfers;
    expect(a.bytesDone).toBeUndefined();
    expect(b.bytesDone).toBe(40);
  });

  it("ignores events of another session", () => {
    const { result } = setup();
    start("other", "x");
    start("s1", "a");
    act(() => progress({ sessionId: "other", transferId: "a", progress: { kind: "bytes", bytesDone: 9, totalBytes: 100, folder: null } }));
    expect(result.current.transfers.map((t) => t.id)).toEqual(["a"]);
    expect(result.current.transfers[0].bytesDone).toBeUndefined();
  });

  it("marks a cancelled transfer as stopped and keeps its row", () => {
    const { result } = setup();
    start("s1", "a");
    act(() => finished({ sessionId: "s1", transferId: "a", end: { state: "cancelled", incompleteRemotePath: null }, entriesDone: null }));
    expect(result.current.transfers[0].stopped).toBe("cancelled");
    expect(load).not.toHaveBeenCalled();
  });

  it("marks a stopped transfer as stopped and keeps its incomplete remote path", () => {
    const { result } = setup();
    start("s1", "a");
    act(() => finished({ sessionId: "s1", transferId: "a", end: { state: "stopped", incompleteRemotePath: "/t/x" }, entriesDone: null }));
    expect(result.current.transfers[0].stopped).toBe("stopped");
    expect(result.current.transfers[0].incompleteRemotePath).toBe("/t/x");
  });

  it("removes a finished transfer, reloads, and dismisses rows on request", () => {
    const { result } = setup();
    start("s1", "a");
    start("s1", "b");
    act(() => finished({ sessionId: "s1", transferId: "a", end: { state: "finished" }, entriesDone: null }));
    expect(result.current.transfers.map((t) => t.id)).toEqual(["b"]);
    expect(load).toHaveBeenCalledWith("/home/u");
    act(() => result.current.dismissTransfer("b"));
    expect(result.current.transfers).toEqual([]);
  });

  it("keeps a failed transfer with its error", () => {
    const { result } = setup();
    start("s1", "a");
    act(() => finished({ sessionId: "s1", transferId: "a", end: { state: "failed", error: "boom", errorCode: null, incompleteRemotePath: null }, entriesDone: null }));
    expect(result.current.transfers[0].error).toBe("boom");
  });

  it("keeps the incomplete remote path of a failed upload (issue #2270)", () => {
    const { result } = setup();
    start("s1", "a");
    act(() =>
      finished({
        sessionId: "s1",
        transferId: "a",
        end: { state: "failed", error: "boom", errorCode: null, incompleteRemotePath: "/t/a.txt" },
        entriesDone: null,
      }),
    );
    expect(result.current.transfers[0].incompleteRemotePath).toBe("/t/a.txt");
  });

  it.each(["", "   "])("shows a generic error for a failed transfer with the empty error text %j", (error) => {
    const { result } = setup();
    start("s1", "a");
    act(() => finished({ sessionId: "s1", transferId: "a", end: { state: "failed", error, errorCode: null, incompleteRemotePath: null }, entriesDone: null }));
    expect(result.current.transfers[0].error).toBe(testI18n.t("fileBrowser.transferFailed"));
  });

  it("keeps the event listeners across a language change (Issue #621)", async () => {
    setup();
    await waitFor(() => expect(onSftpTransferFinished).toHaveBeenCalledTimes(1));
    await act(() => testI18n.changeLanguage("en"));
    await act(() => testI18n.changeLanguage("de"));
    expect(onSftpTransferStarted).toHaveBeenCalledTimes(1);
    expect(onSftpTransferProgress).toHaveBeenCalledTimes(1);
    expect(onSftpTransferFinished).toHaveBeenCalledTimes(1);
    expect(unlisten).not.toHaveBeenCalled();
  });

  it("keeps the incomplete remote path of a cancelled transfer", () => {
    const { result } = setup();
    start("s1", "a");
    act(() => finished({ sessionId: "s1", transferId: "a", end: { state: "cancelled", incompleteRemotePath: "/t/x" }, entriesDone: null }));
    expect(result.current.transfers[0].stopped).toBe("cancelled");
    expect(result.current.transfers[0].incompleteRemotePath).toBe("/t/x");
  });

  it("unsubscribes the three events on unmount", async () => {
    const { unmount } = setup();
    unmount();
    await waitFor(() => expect(unlisten).toHaveBeenCalledTimes(3));
  });

  it("opens a conflict for an existing target and resolves it with an upload", async () => {
    vi.mocked(sftpExists).mockResolvedValue(true);
    vi.mocked(readLocalTextPreview).mockResolvedValue({} as never);
    vi.mocked(sftpReadText).mockResolvedValue("remote");
    vi.mocked(sftpUpload).mockResolvedValue(undefined as never);
    const { result } = setup();
    const { sftpLocalPathsAreFolders } = await import("../../api/api");
    vi.mocked(sftpLocalPathsAreFolders).mockResolvedValue([false]);
    await act(() => result.current.uploadMany(["/tmp/f.txt"]));
    expect(result.current.uploadConflict?.remotePath).toBe("/home/u/f.txt");
    expect(sftpUpload).not.toHaveBeenCalled();
    await act(async () => result.current.handleConfirmUpload());
    expect(result.current.uploadConflict).toBeNull();
    expect(sftpUpload).toHaveBeenCalledWith("s1", "/tmp/f.txt", "/home/u/f.txt", null, { linkTarget: null, inPlace: false });
  });

  it("uploads a folder with the overwrites as the preview reported them (issue #2275)", async () => {
    const overwrites = [
      { path: "/home/u/site/link", linkTarget: "/srv/real", inPlace: false },
      { path: "/home/u/site/locked", linkTarget: null, inPlace: true },
    ];
    const { pickUploadFolder, sftpUploadFolder, sftpUploadFolderPreview } = await import("../../api/api");
    vi.mocked(pickUploadFolder).mockResolvedValue("/tmp/site");
    vi.mocked(sftpUploadFolderPreview).mockResolvedValue({
      folderName: "site",
      fileCount: 2,
      folderCount: 0,
      overwrites,
      skipped: [],
    });
    vi.mocked(sftpUploadFolder).mockResolvedValue({
      folderName: "site",
      filesUploaded: 2,
      foldersCreated: 0,
      skipped: [],
      failed: [],
      notAttempted: 0,
    });
    const { result } = setup();
    await act(() => result.current.handleUploadFolderButton());
    await waitFor(() => expect(result.current.folderConfirm).not.toBeNull());
    await act(async () => result.current.handleConfirmFolderUpload());
    expect(sftpUploadFolder).toHaveBeenCalledWith("s1", "/tmp/site", "/home/u", overwrites, null);
  });

  it("cancelling the conflict does not upload", async () => {
    vi.mocked(sftpExists).mockResolvedValue(true);
    vi.mocked(readLocalTextPreview).mockResolvedValue({} as never);
    vi.mocked(sftpReadText).mockResolvedValue("remote");
    const { sftpLocalPathsAreFolders } = await import("../../api/api");
    vi.mocked(sftpLocalPathsAreFolders).mockResolvedValue([false]);
    const { result } = setup();
    await act(() => result.current.uploadMany(["/tmp/f.txt"]));
    act(() => result.current.setUploadConflict(null));
    expect(result.current.uploadConflict).toBeNull();
    expect(sftpUpload).not.toHaveBeenCalled();
  });

  it("a recursive action running on the server shows an activity indicator until it ends (spec 0054, part 3)", () => {
    function Rows() {
      const { transfers } = useTransfers(null);
      return <TransferList transfers={transfers} sessionId="s1" onDismiss={() => {}} />;
    }
    render(<Rows />, { wrapper });
    const begin = (id: string) =>
      act(() => started({ sessionId: "s1", transferId: id, kind: "delete", fileName: `/srv/${id}`, totalBytes: null }));
    const emit = (id: string, entries: { done: number; total: number | null; onServer: boolean }) =>
      act(() => progress({ sessionId: "s1", transferId: id, progress: { kind: "entries", ...entries } }));
    const end = (id: string, error: string | null) =>
      act(() =>
        finished({
          sessionId: "s1",
          transferId: id,
          end: error === null ? { state: "finished" } : { state: "failed", error, errorCode: null, incompleteRemotePath: null },
          entriesDone: null,
        }),
      );
    const indicator = () => screen.queryByRole("status");
    const cancel = () => screen.queryByRole("button", { name: "Übertragung abbrechen" });

    // Success: shown while running (no cancel, no bar), gone afterwards.
    begin("ok");
    emit("ok", { done: 0, total: null, onServer: true });
    expect(indicator()).toHaveTextContent("Läuft auf dem Server…");
    expect(cancel()).toBeNull();
    expect(screen.queryByRole("progressbar")).toBeNull();
    end("ok", null);
    expect(indicator()).toBeNull();

    // Error: gone, the error shows.
    begin("err");
    emit("err", { done: 0, total: null, onServer: true });
    expect(indicator()).toBeVisible();
    end("err", "kaputt");
    expect(indicator()).toBeNull();
    expect(screen.getByText(/\/srv\/err: kaputt/)).toBeVisible();

    // Fallback to the checked steps: counts and cancel come back.
    begin("fb");
    emit("fb", { done: 0, total: null, onServer: true });
    expect(indicator()).toBeVisible();
    emit("fb", { done: 3, total: 10, onServer: false });
    expect(indicator()).toBeNull();
    expect(screen.getByText("3 von 10 Einträgen")).toBeVisible();
    expect(cancel()).toBeVisible();
  });
  it("a fallback row stops saying it runs on the server at once, before any count exists (spec 0054, part 3)", () => {
    function Rows() {
      const { transfers } = useTransfers(null);
      return <TransferList transfers={transfers} sessionId="s1" onDismiss={() => {}} />;
    }
    render(<Rows />, { wrapper });
    act(() => started({ sessionId: "s1", transferId: "a", kind: "delete", fileName: "/srv/a", totalBytes: null }));
    const entries = (onServer: boolean) =>
      act(() =>
        progress({
          sessionId: "s1",
          transferId: "a",
          progress: { kind: "entries", done: 0, total: null, onServer },
        }),
      );
    entries(true);
    expect(screen.getByRole("status")).toHaveTextContent("Läuft auf dem Server…");
    entries(false);
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.getByRole("button", { name: "Übertragung abbrechen" })).toBeVisible();
  });

  it("a failed recursive action shows the error translated by its code and the count of changed entries (spec 0054, part 3)", () => {
    function Rows() {
      const { transfers } = useTransfers(null);
      return <TransferList transfers={transfers} sessionId="s1" onDismiss={() => {}} />;
    }
    render(<Rows />, { wrapper });
    act(() => started({ sessionId: "s1", transferId: "t", kind: "delete", fileName: "/srv/t", totalBytes: null }));
    act(() =>
      finished({
        sessionId: "s1",
        transferId: "t",
        end: {
          state: "failed",
          error: "/srv/t/x führt nicht mehr an dieselbe Stelle",
          errorCode: "SSH_SFTP_TREE_CHANGED",
          incompleteRemotePath: null,
        },
        entriesDone: 4,
      }),
    );
    const row = screen.getByText(/\/srv\/t: /);
    expect(row).toHaveTextContent(testI18n.t("errors.SSH_SFTP_TREE_CHANGED"));
    expect(row).not.toHaveTextContent("führt nicht mehr an dieselbe Stelle");
    expect(row).toHaveTextContent("Geänderte Einträge: 4");
    // The text carries the next step: it wraps instead of being cut off.
    expect(row).not.toHaveClass("truncate");
  });
});
