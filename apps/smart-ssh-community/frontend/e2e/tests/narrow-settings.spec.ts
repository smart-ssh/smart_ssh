// Issue #586, Spec 0113 §5d: Settings and the filter rules view at phone width.
// Tagged `@phone`: runs in the phone projects only (390×844).
import { expect, openSettings, test } from "../support/app";
import { expectNoSeriousA11yViolations } from "../support/axe";
import { aiProvider, populated, server } from "../support/data";
import { expectNoHorizontalPageScroll, expectUsable } from "../support/layout";
import { captureScreen } from "../support/screenshots";

const LONG = "a-very-long-name-without-any-break-".repeat(4);

const RULES = [
  { id: "r1", patternType: "glob", patternValue: "ls *", action: "Allow", scope: "Global", priority: 10, patternError: null },
  { id: "r2", patternType: "regex", patternValue: `rm -rf ${LONG}`, action: "Deny", scope: "Global", priority: 20, patternError: null },
  { id: "r3", patternType: "exact", patternValue: "reboot", action: "Confirm", scope: { Server: "s-db" }, priority: 5, patternError: null },
];

const content = () => ({
  ...populated(),
  aiProviders: [
    aiProvider({ id: "p1", displayName: LONG, model: LONG }),
    aiProvider({ id: "p2", displayName: "Second", isActive: false, providerType: "generic_openai_compatible", baseUrl: "http://x" }),
  ],
  servers: [server({ id: "s-db", name: LONG }), server({ id: "s-2", name: "web-1" })],
  commands: {
    list_rules: { result: RULES },
    set_active_ai_provider: { result: null },
    create_rule: { result: RULES[0] },
    update_rule: { result: RULES[0] },
    delete_rule: { result: null },
    evaluate_explained: {
      result: {
        decision: { Deny: { reason: `matched ${LONG}`, code: "RULE_DENY" } },
        matchedRule: "r2",
        matchedHardBlacklistEntry: null,
        subCommandTraces: [],
        kind: "Segment",
        segmentIndex: 0,
        checks: [],
      },
    },
    list_hard_blacklist: { result: [{ kind: "regex", value: LONG }] },
    get_mcp_server_settings: {
      result: { enabled: true, running: true, startError: null, endpoint: `http://127.0.0.1:7777/${LONG}`, token: LONG, allowedServerIds: ["s-2"], confirmTimeoutSecs: 120 },
    },
  },
});

test.describe("narrow settings @phone", () => {
  test("full-screen section list; every section opens, fits and returns via Back", async ({ app }, info) => {
    test.setTimeout(120_000);
    await app.launch(content());
    const page = app.page;
    await page.evaluate(() => {
      (window as unknown as { __e2eExtensions: { registerTestSettingsSection: (id: string, label: string) => void } }).__e2eExtensions.registerTestSettingsSection("ext-test", "Extension section");
    });
    const dialog = await openSettings(page);
    const box = await dialog.boundingBox();
    expect(box!.width).toBeGreaterThanOrEqual(page.viewportSize()!.width - 1);
    await expect(dialog.getByRole("button", { name: "Close", exact: true })).toHaveCount(0);
    await expect(page.getByTestId("narrow-title")).toHaveText("Settings");
    const list = dialog.locator("nav ul button");
    const count = await list.count();
    expect(count).toBeGreaterThan(5);
    await expect(dialog.getByRole("button", { name: "Extension section", exact: true })).toBeVisible();
    await expectNoHorizontalPageScroll(page, dialog);
    await expectNoSeriousA11yViolations(page, "settings: narrow list");
    await captureScreen(page, `narrow-settings-list-${info.project.name}`);

    for (let i = 0; i < count; i++) {
      const item = dialog.locator("nav ul button").nth(i);
      const label = (await item.locator("span").last().innerText()).trim();
      await item.click();
      const back = dialog.getByRole("button", { name: /Sections/ });
      await expectUsable(back);
      await expect(dialog.getByRole("heading", { level: 2, name: label })).toBeVisible();
      await expectNoHorizontalPageScroll(page, dialog);
      await expectNoSeriousA11yViolations(page, `settings: ${label}`);
      if (label === "Extension section") await expect(dialog.getByTestId("ext-section")).toBeVisible();
      if (i < 2) await captureScreen(page, `narrow-settings-${i}-${info.project.name}`);
      await back.click();
      await expect(dialog.locator("nav ul button").nth(i)).toBeFocused();
    }
  });

  test("AI provider settings: add and activate a provider", async ({ app }, info) => {
    test.setTimeout(90_000);
    await app.launch(content());
    const page = app.page;
    const dialog = await openSettings(page);
    await dialog.getByRole("button", { name: "AI Provider", exact: true }).click();
    await expectNoHorizontalPageScroll(page, dialog);
    await captureScreen(page, `narrow-settings-ai-${info.project.name}`);
    await dialog.getByRole("button", { name: "Add Provider", exact: true }).click();
    const add = page.getByRole("dialog", { name: "Add Provider" });
    await expect(add).toBeVisible();
    await expectNoHorizontalPageScroll(page, add);
    await add.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(add).toBeHidden();
    // The provider list's row actions are reachable: make the second provider active.
    const setActive = dialog.getByRole("button", { name: "Set Active", exact: true });
    await expectUsable(setActive);
    await expectUsable(dialog.getByRole("button", { name: "Delete", exact: true }).first());
    await setActive.click();
    await expect.poll(async () => (await app.calls("set_active_ai_provider")).length).toBe(1);
    await expectNoHorizontalPageScroll(page, dialog);
  });

  test("filter rules: cards, create, edit, delete and the test panel", async ({ app }, info) => {
    test.setTimeout(90_000);
    await app.launch(content());
    const page = app.page;
    await page.getByRole("button", { name: "Open navigation menu" }).click();
    await page.getByRole("dialog", { name: "Navigation menu" }).getByRole("button", { name: "Filter Rules", exact: true }).click();
    const heading = page.getByRole("heading", { name: "Rules", level: 2 });
    await expect(heading).toBeVisible();
    const view = page.locator("div.overflow-y-auto", { has: heading }).last();
    await expectUsable(page.getByRole("button", { name: "+ Rule", exact: true }));
    for (const name of ["Edit", "Delete", "Increase priority", "Decrease priority"]) {
      for (const b of await page.getByRole("button", { name, exact: true }).all()) {
        if (await b.isEnabled()) await expectUsable(b);
      }
    }
    await expectNoHorizontalPageScroll(page, view);
    // Issue #1375: the header button moves focus to the tester below the list.
    await page.getByRole("button", { name: "Test Rules", exact: true }).click();
    await expect(page.getByRole("region", { name: "Test Rules" })).toBeFocused();
    await expectNoSeriousA11yViolations(page, "filter rules");
    await captureScreen(page, `narrow-rules-${info.project.name}`);

    // Edit
    await page.getByRole("button", { name: "Edit", exact: true }).nth(1).click();
    await expect(page.getByRole("dialog", { name: "Edit rule" })).toBeVisible();
    await expectNoHorizontalPageScroll(page, view);
    await captureScreen(page, `narrow-rules-edit-${info.project.name}`);
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect.poll(async () => (await app.calls("update_rule")).length).toBe(1);

    // Create
    await page.getByRole("button", { name: "+ Rule", exact: true }).click();
    await expect(page.getByRole("dialog", { name: "Add rule" })).toBeVisible();
    await page.getByLabel("Pattern", { exact: true }).fill("systemctl status *");
    await page.getByRole("radio", { name: "Tag" }).check();
    await page.getByRole("combobox", { name: "Tag" }).fill("production");
    await expectNoHorizontalPageScroll(page, view);
    await expectUsable(page.getByRole("button", { name: "Create", exact: true }));
    await page.getByRole("button", { name: "Create", exact: true }).click();
    await expect.poll(async () => (await app.calls("create_rule")).length).toBe(1);

    // Delete
    await page.getByRole("button", { name: "Delete", exact: true }).first().click();
    await expect.poll(async () => (await app.calls("delete_rule")).length).toBe(1);

    // Explain / test a command
    await page.getByLabel("Example Command").fill(`rm -rf ${LONG}`);
    const test_ = page.getByRole("button", { name: "Test", exact: true });
    await test_.scrollIntoViewIfNeeded();
    await expectUsable(test_);
    await test_.click();
    await expect(page.getByText("Overall Decision")).toBeVisible();
    await expectNoHorizontalPageScroll(page, view);
    await expectNoSeriousA11yViolations(page, "filter rules: test panel");
    await captureScreen(page, `narrow-rules-test-${info.project.name}`);
  });

  test("the burger entry is current while shown and every other entry leaves the settings", async ({ app }) => {
    await app.launch(content());
    const page = app.page;
    await openSettings(page);
    await page.getByRole("button", { name: "Open navigation menu" }).click();
    const menu = page.getByRole("dialog", { name: "Navigation menu" });
    await expect(menu.getByRole("button", { name: "Settings", exact: true })).toHaveAttribute("aria-current", "page");
    await expect(menu.getByRole("button", { name: "Connect", exact: true })).not.toHaveAttribute("aria-current", "page");
    await menu.getByRole("button", { name: "Connect", exact: true }).click();
    await expect(page.getByRole("region", { name: "Settings" })).toHaveCount(0);
  });
});
