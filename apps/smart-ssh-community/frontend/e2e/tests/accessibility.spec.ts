// Case 10: axe scans of the main screen, the settings and the command
// confirmation. Known violations that this issue does not fix are listed,
// with a reason, in `support/axe.ts`.
import { expect, test, type AppDriver } from "../support/app";
import { expectNoSeriousA11yViolations } from "../support/axe";
import { ACKNOWLEDGED, populated, server } from "../support/data";
import { NOTE_COMMANDS, openNotes } from "../support/notes";
import { openChatWithConfirmation, openChatWithMessages } from "../support/chatScreens";
import { emitProgress, snapshotStep } from "../support/connecting";
import { openSession, redCommandProposal } from "../support/session";

// New screens: add one line here. `open` brings the app into the state
// to scan; the key is the screen name used in the axe allowlist.
const UNLOCK = {
  screen: "unlock",
  mode: "password",
  offersStartOver: true,
  failedUnlockAttempts: 3,
  language: "en",
};

const SCREENS: Record<string, (app: AppDriver) => Promise<void>> = {
  unlock: async (app) => {
    await app.launch({ commands: { get_startup_state: { result: UNLOCK } } });
    await expect(app.page.getByLabel("Master password")).toBeVisible();
  },
  "startup question": async (app) => {
    await app.launch({ commands: { get_startup_state: { result: UNLOCK } } });
    await app.emit("startup:prompt", { kind: "confirmStartOver", title: "Start over?", message: "All data is lost." });
    await expect(app.page.getByRole("dialog")).toBeVisible();
  },
  "new master password": async (app) => {
    await app.launch({ commands: { get_startup_state: { result: UNLOCK } } });
    await app.emit("startup:prompt", { kind: "newMasterPassword", title: "Set a master password", message: "Choose one." });
    await expect(app.page.getByRole("dialog")).toBeVisible();
    await app.page.getByLabel("Repeat").fill("x");
  },
  "first-run notice": async (app) => {
    await app.launch({ servers: [server({ id: "s-1", name: "alpha" })] });
    await app.page.getByRole("button", { name: /^alpha\b/ }).click();
    await expect(app.page.getByRole("dialog")).toBeVisible();
  },
  "host key unknown": async (app) => {
    await app.launch({
      settings: { ...ACKNOWLEDGED },
      servers: [server({ id: "s-1", name: "alpha" })],
      hostKeys: { "s-1": { kind: "unknown", fingerprint: "SHA256:abc", keyType: "ssh-ed25519" } },
    });
    await app.page.getByRole("button", { name: /^alpha\b/ }).click();
    await expect(app.page.getByRole("dialog")).toBeVisible();
  },
  "host key changed": async (app) => {
    await app.launch({
      settings: { ...ACKNOWLEDGED },
      servers: [server({ id: "s-1", name: "alpha" })],
      hostKeys: { "s-1": { kind: "mismatch", fingerprint: "SHA256:new", expectedFingerprint: "SHA256:old", keyType: "ssh-ed25519" } },
    });
    await app.page.getByRole("button", { name: /^alpha\b/ }).click();
    await expect(app.page.getByRole("alertdialog")).toBeVisible();
  },
  "auth prompt": async (app) => {
    await app.launch({ settings: { ...ACKNOWLEDGED }, servers: [server({ id: "s-1", name: "alpha" })] });
    await app.emit("auth-prompt-needed", {
      promptId: "p1",
      connectId: "c1",
      hop: "root@alpha:22",
      kind: "keyboard_interactive",
      name: "Two factor",
      instructions: "Enter your token",
      prompts: [{ text: "Verification code:", echo: true }],
    });
    await expect(app.page.getByRole("dialog", { name: /root@alpha/ })).toBeVisible();
  },
  "feature locked dialog": async (app) => {
    await app.launch({
      settings: { ...ACKNOWLEDGED },
      servers: [server({ id: "s-1", name: "alpha" })],
      commands: { connect: { error: { message: "Locked", code: null, feature_locked: { feature: "document_export", tier: "free" } } } },
    });
    await app.page.getByRole("button", { name: /^alpha\b/ }).click();
    await expect(app.page.getByRole("dialog")).toBeVisible();
  },
  "connecting tab": async (app) => {
    await app.launch({
      settings: { ...ACKNOWLEDGED },
      servers: [server({ id: "s-1", name: "alpha" })],
      commands: { connect: { hold: true } },
    });
    await app.page.getByRole("button", { name: /^alpha\b/ }).click();
    await emitProgress(app, [snapshotStep("tcpConnect", "ok"), snapshotStep("handshake", "running", { code: "waitingForResponse" })]);
    await expect(app.page.getByTestId("connect-progress-list")).toBeVisible();
  },
  "failed connect tab": async (app) => {
    await app.launch({
      settings: { ...ACKNOWLEDGED },
      servers: [server({ id: "s-1", name: "alpha" })],
      commands: { connect: { hold: true } },
    });
    await app.page.getByRole("button", { name: /^alpha\b/ }).click();
    await emitProgress(app, [snapshotStep("authentication", "failed", { code: "authMethod", method: "password" }, "SSH_AUTH_FAILED")]);
    await app.release("connect", { error: { message: "Authentication failed", code: "SSH_AUTH_FAILED" } });
    await expect(app.page.getByRole("button", { name: "Retry", exact: true })).toBeVisible();
  },
  main: async (app) => {
    await app.launch(populated());
    await expect(app.page.getByText("db-primary")).toBeVisible();
  },
  "settings: third-party licenses dialog": async (app) => {
    await app.launch(populated());
    await app.page.getByRole("button", { name: "Settings", exact: true }).click();
    await app.page.getByRole("button", { name: "About", exact: true }).click();
    await app.page.getByRole("button", { name: "Third-party licenses", exact: true }).click();
    await expect(app.page.getByRole("heading", { name: "Third-party licenses" })).toBeVisible();
  },
  "settings: add AI provider dialog": async (app) => {
    await app.launch(populated());
    await app.page.getByRole("button", { name: "Settings", exact: true }).click();
    await app.page.getByRole("button", { name: "AI Provider", exact: true }).click();
    await app.page.getByRole("button", { name: "Add Provider", exact: true }).click();
    await expect(app.page.getByRole("dialog", { name: "Add Provider" })).toBeVisible();
  },
  "notes panel": async (app) => {
    await app.launch({ ...populated(), commands: NOTE_COMMANDS });
    await openNotes(app);
    await app.page.getByRole("button", { name: "Show history", exact: true }).click();
    await expect(app.page.getByRole("button", { name: "Restore" }).first()).toBeVisible();
  },
  "filter rules": async (app) => {
    await app.launch({
      ...populated(),
      commands: {
        list_rules: {
          result: [
            { id: "r1", patternType: "glob", patternValue: "ls *", action: "Allow", scope: "Global", priority: 10, patternError: null },
            { id: "r2", patternType: "glob", patternValue: "rm *", action: "Deny", scope: "Global", priority: 20, patternError: null },
            { id: "r3", patternType: "exact", patternValue: "reboot", action: "Confirm", scope: "Global", priority: 5, patternError: null },
          ],
        },
        list_hard_blacklist: { result: [{ kind: "regex", value: "rm -rf /" }] },
      },
    });
    await app.page.getByRole("button", { name: "Filter Rules", exact: true }).click();
    await expect(app.page.getByText("ls *")).toBeVisible();
    await expect(app.page.getByRole("region", { name: "Test Rules" })).toBeVisible();
    await expect(app.page.getByText("3 rules")).toBeVisible();
  },
  "session view": async (app) => {
    await app.launch(populated());
    await openSession(app, "db-primary");
    await app.page.getByRole("button", { name: "Connect", exact: true }).click();
    await openSession(app, "web-1");
  },
  "tab overview menu": async (app) => {
    test.skip(test.info().project.name.includes("phone"), "the chevron is wide-layout only");
    await app.launch(populated());
    await openSession(app, "db-primary");
    await app.page.getByRole("button", { name: "All tabs", exact: true }).click();
    await expect(app.page.getByRole("menu", { name: "All tabs" })).toBeVisible();
  },
  "mcp session view": async (app) => {
    await app.launch(populated());
    await app.emit("mcp-action-tab-requested", { sessionId: "mcp-session-1", serverId: "s-lab", clientName: "Claude Desktop" });
    await app.page.getByRole("button", { name: /Claude Desktop @/ }).first().click();
    await expect(app.page.getByText(/This session belongs to an external tool/)).toBeVisible();
  },
  "command confirmation": async (app) => {
    await app.launch(populated());
    const sessionId = await openSession(app, "db-primary");
    await app.emit("chat-action-proposed", redCommandProposal(sessionId, "rm -rf /var/lib/app/cache"));
    await expect(app.page.getByRole("button", { name: "Execute", exact: true })).toBeVisible();
  },
  "chat messages": async (app) => {
    await openChatWithMessages(app);
  },
  "chat confirmation, long command": async (app) => {
    await openChatWithConfirmation(app);
  },
  "chat rule row expanded": async (app) => {
    await openChatWithConfirmation(app);
    await app.page.getByRole("button", { name: /^Rule suggestions for rm -rf/ }).click();
    await expect(app.page.getByText(/rm -rf \/var\/lib\/app\/\*/)).toBeVisible();
  },
};

test.describe("accessibility", () => {
  for (const [name, open] of Object.entries(SCREENS)) {
    test(name, async ({ app }) => {
      await open(app);
      await expectNoSeriousA11yViolations(app.page, name);
    });
  }

  test("settings, every category", async ({ app }) => {
    test.setTimeout(90_000);
    await app.launch(populated());
    const page = app.page;
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const categories = page.locator("nav ul button");
    const count = await categories.count();
    expect(count).toBeGreaterThan(3);
    for (let i = 0; i < count; i++) {
      const category = categories.nth(i);
      await category.click();
      await expect(category).toHaveAttribute("aria-current", "page");
      await expectNoSeriousA11yViolations(page, `settings: ${await category.innerText()}`);
    }
  });
});
