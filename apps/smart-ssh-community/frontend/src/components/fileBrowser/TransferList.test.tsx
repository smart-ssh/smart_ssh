import { fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../../testI18n";
import type { Transfer } from "./shared";

const sftpCancelTransfer = vi.fn();

vi.mock("../../api/api", async () =>
  (await import("../../test/apiMock")).createApiMock({
    sftpCancelTransfer: (sessionId: string, id: string) => sftpCancelTransfer(sessionId, id),
  }),
);

const { TransferList } = await import("./TransferList");

const L = (key: string, opts?: Record<string, unknown>) => String(testI18n.t(key as never, (opts ?? {}) as never));

function transfer(over: Partial<Transfer>): Transfer {
  return { id: "t1", kind: "upload", fileName: "a.txt", totalBytes: 100, error: null, ...over };
}

function renderList(transfers: Transfer[], onDismiss = vi.fn()) {
  render(
    <I18nextProvider i18n={testI18n}>
      <TransferList transfers={transfers} sessionId="s1" onDismiss={onDismiss} />
    </I18nextProvider>,
  );
  return onDismiss;
}

beforeEach(() => {
  sftpCancelTransfer.mockReset().mockResolvedValue(undefined);
});

describe("TransferList rows", () => {
  it("shows a done transfer whose elevated mode ended, with a close button", () => {
    const onDismiss = renderList([transfer({ doneElevationEnded: true })]);
    expect(screen.getByText(L("fileBrowser.transferDone", { name: "a.txt" }), { exact: false })).toBeInTheDocument();
    expect(screen.getByText(L("fileBrowser.transferElevationEnded"), { exact: false })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: L("common.close") }));
    expect(onDismiss).toHaveBeenCalledWith("t1");
  });

  it("shows a cancelled and a stopped transfer with the entries changed", () => {
    renderList([
      transfer({ id: "c", stopped: "cancelled", entriesDone: 3 }),
      transfer({ id: "s", fileName: "b.txt", stopped: "stopped", incompleteRemotePath: "/tmp/b.txt" }),
    ]);
    expect(screen.getByText(L("fileBrowser.transferCancelled", { name: "a.txt" }), { exact: false })).toBeInTheDocument();
    expect(screen.getByText(L("fileBrowser.entriesChanged", { count: 3 }), { exact: false })).toBeInTheDocument();
    expect(screen.getByText(L("fileBrowser.transferStopped", { name: "b.txt" }), { exact: false })).toBeInTheDocument();
    expect(screen.getByText(/\/tmp\/b\.txt/)).toBeInTheDocument();
  });

  it("shows the error of a failed transfer and dismisses it", () => {
    const onDismiss = renderList([transfer({ error: "disk full" })]);
    expect(screen.getByText(/a\.txt: disk full/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: L("common.close") }));
    expect(onDismiss).toHaveBeenCalledWith("t1");
  });

  it("names the incomplete remote file of a failed upload (issue #2270)", () => {
    renderList([transfer({ error: "disk full", incompleteRemotePath: "/tmp/a.txt" })]);
    expect(screen.getByText(/a\.txt: disk full/)).toBeInTheDocument();
    expect(screen.getByText(L("fileBrowser.transferIncomplete", { path: "/tmp/a.txt" }), { exact: false })).toBeInTheDocument();
  });

  it("names the temporary file once, with the error, after a failed rename (issue #2275)", () => {
    const code = "SFTP_REPLACE_RENAME_FAILED";
    renderList([transfer({ error: "raw", errorCode: code, incompleteRemotePath: "/srv/.tmp\u200b" })]);
    const row = screen.getByText(L(`errors.${code}`), { exact: false });
    expect(row.textContent?.split("/srv/.tmp\\u200b")).toHaveLength(2);
    expect(row).not.toHaveTextContent(L("fileBrowser.transferIncomplete", { path: "" }).trim());
  });

  it("lets the path of a kept partial file wrap in a stopped row (issue #2270)", () => {
    renderList([
      transfer({ stopped: "cancelled", incompleteRemotePath: "/srv/a/long/path/a.txt" }),
      transfer({ id: "n", fileName: "b.txt", stopped: "cancelled" }),
    ]);
    const kept = screen.getByText(/\/srv\/a\/long\/path\/a\.txt/).parentElement;
    expect(kept).toHaveClass("break-words");
    expect(kept).not.toHaveClass("truncate");
    expect(screen.getByText(L("fileBrowser.transferCancelled", { name: "b.txt" }), { exact: false })).toHaveClass("truncate");
  });

  it("shows progress of a running transfer and cancels it", () => {
    renderList([transfer({ bytesDone: 50 })]);
    expect(screen.getByText(L("fileBrowser.transferUpload", { name: "a.txt" }), { exact: false })).toBeInTheDocument();
    expect(screen.getByRole("progressbar", { name: "a.txt" })).toHaveAttribute("aria-valuenow", "50");
    fireEvent.click(screen.getByRole("button", { name: L("fileBrowser.transferCancel") }));
    expect(sftpCancelTransfer).toHaveBeenCalledWith("s1", "t1");
  });

  it("shows a count-kind running row with a progress bar from entries", () => {
    renderList([transfer({ kind: "delete", totalBytes: null, entries: { done: 2, total: 8 } })]);
    const bar = screen.getByRole("progressbar", { name: "a.txt" });
    expect(bar).toHaveAttribute("aria-valuenow", "2");
    expect(bar).toHaveAttribute("aria-valuemax", "8");
    expect(screen.getByText(L("fileBrowser.entriesProgress", { done: 2, total: 8 }))).toBeInTheDocument();
  });

  it("shows no bar for a count-kind row with unknown total", () => {
    renderList([transfer({ kind: "chmod", totalBytes: null, entries: { done: 4, total: null } })]);
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    expect(screen.getByText("4")).toBeInTheDocument();
  });

  it("shows the entries-changed suffix on a failed transfer", () => {
    renderList([transfer({ kind: "chown", error: "denied", entriesDone: 5 })]);
    expect(screen.getByText(`a.txt: denied — ${L("fileBrowser.entriesChanged", { count: 5 })}`)).toBeInTheDocument();
  });
});
