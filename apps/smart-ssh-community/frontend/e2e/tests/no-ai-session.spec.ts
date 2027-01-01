import type { Page } from "@playwright/test";
import { expect, test, type AppDriver } from "../support/app";
import { expectNoSeriousA11yViolations } from "../support/axe";
import { populated } from "../support/data";
import { expectNoHorizontalPageScroll } from "../support/layout";
import { captureScreen } from "../support/screenshots";

// Issue #2238: connecting without an AI provider gives terminal and files only.
// The fixture has a saved chat for web-1: without a provider it is not offered.
const noProvider = () => ({
  ...populated(),
  aiProviders: [],
  chatSessions: {
    "s-web1": [
      { sessionId: "chat-1", title: "Old chat", startedAt: "2026-01-01T00:00:00Z", endedAt: null, messageCount: 2 },
    ],
  },
});

async function connectWeb1(app: AppDriver): Promise<Page> {
  await app.launch(noProvider());
  await app.page.getByRole("button", { name: /^web-1\b/ }).click();
  await expect(app.page.getByTestId("terminal-surface")).toBeVisible();
  return app.page;
}

async function expectNoChat(page: Page) {
  await expect(page.getByTestId("chat-header-title")).toHaveCount(0);
  await expect(page.locator("form textarea")).toHaveCount(0);
  await expect(page.getByRole("separator")).toHaveCount(0);
  await expect(page.getByText("Old chat")).toHaveCount(0);
}

test("without a provider the terminal and files fill the window", async ({ app }) => {
  const page = await connectWeb1(app);
  await expectNoChat(page);
  // The harness runs under StrictMode, so compare with the count after connect.
  const opened = (await app.calls("open_terminal")).length;
  const paneSwitch = page.getByRole("group", { name: "Pane switch" });
  await expect(paneSwitch.getByRole("button", { name: "Terminal", exact: true })).toHaveAttribute("aria-pressed", "true");
  await expect(paneSwitch).not.toContainText("AI");
  const width = page.viewportSize()!.width;
  await expect.poll(async () => (await page.getByTestId("terminal-surface").boundingBox())!.width).toBe(width);
  await expectNoSeriousA11yViolations(page, "session-no-ai");

  await paneSwitch.getByRole("button", { name: "Files", exact: true }).click();
  await expect(page.getByTestId("terminal-surface")).toBeHidden();
  await expect.poll(async () => (await app.calls("sftp_list")).length).toBeGreaterThan(0);
  await expectNoSeriousA11yViolations(page, "session-no-ai-files");
  await paneSwitch.getByRole("button", { name: "Terminal", exact: true }).click();
  await expect(page.getByTestId("terminal-surface")).toBeVisible();
  expect(await app.calls("open_terminal")).toHaveLength(opened);
});

test("narrow layout without a provider has the tabs Terminal and Files @phone", async ({ app }) => {
  const page = await connectWeb1(app);
  await expectNoChat(page);
  await expect(page.getByRole("tab")).toHaveText(["Terminal", "Files"]);
  await expect(page.getByRole("tab", { name: "Terminal", exact: true })).toHaveAttribute("aria-selected", "true");
  await expectNoHorizontalPageScroll(page);
  await expectNoSeriousA11yViolations(page, "session-no-ai-narrow");
  const opened = (await app.calls("open_terminal")).length;
  await page.getByRole("tab", { name: "Files", exact: true }).click();
  await expect.poll(async () => (await app.calls("sftp_list")).length).toBeGreaterThan(0);
  await expectNoSeriousA11yViolations(page, "session-no-ai-narrow-files");
  expect(await app.calls("open_terminal")).toHaveLength(opened);
});

test("screenshot: session without a provider", async ({ app }) => {
  // Without saved chats, so the click connects on every state of the app.
  await app.launch({ ...noProvider(), chatSessions: {} });
  const page = app.page;
  await page.getByRole("button", { name: /^web-1\b/ }).click();
  await expect(page.getByTestId("terminal-surface").locator("visible=true").or(page.getByRole("tab", { name: "AI" }))).toBeVisible();
  await captureScreen(page, "session-no-ai");
});
