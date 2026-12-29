import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { captureScreen } from "../support/screenshots";
import { openSession } from "../support/session";

// Issue #1668: a server that only offers SFTP shows a panel instead of the terminal.
test.describe("session without a shell", () => {
  test("shows the panel, lists files and never opens a terminal", async ({ app }) => {
    await app.launch({
      ...populated(),
      commands: {
        session_capabilities: { result: { shell: "unavailable", exec: false, sftp: true, sftpViaExec: false, fileTransferOnly: false } },
      },
    });
    await openSession(app, "web-1");
    const page = app.page;
    // The narrow layout shows tabs instead of the toggle: it starts on "AI".
    const files = page.getByRole("button", { name: "Files", exact: true }).or(page.getByRole("tab", { name: "Files", exact: true }));
    const terminal = page.getByRole("button", { name: "Terminal", exact: true }).or(page.getByRole("tab", { name: "Terminal", exact: true }));
    await expect(files.locator("visible=true")).toBeVisible();
    if ((await page.getByRole("tab", { name: "Files", exact: true }).count()) > 0) await files.click();
    await expect.poll(async () => (await app.calls("sftp_list")).length).toBeGreaterThan(0);
    // Only meaningful once the answer is in: before it nothing is rendered at all.
    await expect(page.getByTestId("session-capability-noShell")).toBeHidden();
    expect(await app.calls("open_terminal")).toHaveLength(0);
    await terminal.click();
    await expect(page.getByTestId("session-capability-noShell").locator("visible=true")).toContainText("No shell available");
    await captureScreen(page, "session-no-shell", async () => {
      // The narrow layout starts on the AI tab; show the pane under test.
      const tab = page.getByRole("tab", { name: "Terminal", exact: true });
      if ((await tab.count()) > 0) await tab.click();
    });
  });

  test("a server without SFTP shows the file transfer notice and sends no listing", async ({ app }) => {
    await app.launch({
      ...populated(),
      commands: {
        session_capabilities: { result: { shell: "available", exec: true, sftp: false, sftpViaExec: false, fileTransferOnly: false } },
      },
    });
    await openSession(app, "web-1");
    const page = app.page;
    await page.getByRole("button", { name: "Files", exact: true }).or(page.getByRole("tab", { name: "Files", exact: true })).click();
    await expect(page.getByTestId("session-capability-noSftp").locator("visible=true")).toContainText(
      "File transfer not available",
    );
    await captureScreen(page, "session-no-sftp", async () => {
      const tab = page.getByRole("tab", { name: "Files", exact: true });
      if ((await tab.count()) > 0) await tab.click();
    });
    expect(await app.calls("sftp_list")).toHaveLength(0);
  });
});
