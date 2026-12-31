import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { captureScreen } from "../support/screenshots";
import { openSession } from "../support/session";

// Issue #2241: a shell that ends closes only its terminal.
test.describe("terminal closed", () => {
  test("offers a new terminal and opens it with a new id", async ({ app }) => {
    // Two states, each with three resize-and-screenshot rounds: too long for the default under load.
    test.setTimeout(150_000);
    await app.launch(populated());
    const sessionId = await openSession(app, "web-1");
    const page = app.page;
    // A toggle button in the wide layouts, a tab in the narrow one, which starts
    // on "AI". One locator for both waits out the re-render after a resize.
    const showTerminal = () =>
      page
        .getByRole("button", { name: "Terminal", exact: true })
        .or(page.getByRole("tab", { name: "Terminal", exact: true }))
        .locator("visible=true")
        .click();
    await showTerminal();
    await expect.poll(async () => (await app.calls("open_terminal")).length).toBe(1);
    const opened = async () => (await app.calls("open_terminal")).map((c) => (c.args as { terminalId: string }).terminalId);
    const [terminalId] = await opened();

    await app.emit("terminal-output", {
      sessionId,
      terminalId,
      data: Buffer.from("$ exit\r\nlogout\r\n").toString("base64"),
    });
    await app.emit("terminal-ended", { sessionId, terminalId });
    const closed = page.getByText("Terminal closed", { exact: true }).locator("visible=true");
    const newTerminal = page.getByRole("button", { name: "New terminal", exact: true }).locator("visible=true");
    await expect(closed).toBeVisible();
    await expect(newTerminal).toBeVisible();
    await captureScreen(page, "session-terminal-closed", showTerminal);

    await showTerminal();
    // Keyboard only: xterm must not swallow Tab once the shell has ended.
    await page.locator(".xterm-helper-textarea").locator("visible=true").focus();
    await page.keyboard.press("Tab");
    await expect(newTerminal).toBeFocused();
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await opened()).length).toBe(2);
    expect((await opened())[1]).not.toBe(terminalId);
    await expect(closed).toBeHidden();
  
    // A refused shell: the error stands in the terminal, the button returns.
    await app.emit("terminal-ended", { sessionId, terminalId: (await opened())[1] });
    await app.setCommand("open_terminal", {
      error: { message: "The server refused the shell request", code: null },
    });
    await newTerminal.click();
    await expect.poll(async () => (await opened()).length).toBe(3);
    await expect(newTerminal).toBeVisible();
    await captureScreen(page, "session-terminal-refused", showTerminal);
  });
});
