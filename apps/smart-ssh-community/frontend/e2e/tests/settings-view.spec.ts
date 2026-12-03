// Issue #1627: the settings are a top-level view next to Connect / Manage / Filter rules.
import { expect, openSettings, test } from "../support/app";
import { openSession } from "../support/session";
import { aiProvider, populated, server } from "../support/data";

test.describe("settings as a view", () => {
  test("one click on Connect, Manage, Filter rules or a session tab leaves the settings", async ({ app }) => {
    test.skip(test.info().project.name.includes("phone"), "wide layout");
    await app.launch(populated());
    const page = app.page;
    const settingsButton = page.getByRole("button", { name: "Settings", exact: true });
    await openSettings(page);
    await expect(settingsButton).toHaveAttribute("aria-current", "page");
    for (const name of ["Connect", "Manage", "Filter Rules"]) {
      for (const other of ["Connect", "Manage", "Filter Rules"]) {
        await expect(page.getByRole("button", { name: other, exact: true })).not.toHaveAttribute("aria-current", "page");
      }
      await page.getByRole("button", { name, exact: true }).click();
      await expect(page.getByRole("region", { name: "Settings" })).toHaveCount(0);
      await expect(page.getByRole("button", { name, exact: true })).toHaveAttribute("aria-current", "page");
      await expect(settingsButton).not.toHaveAttribute("aria-current", "page");
      await openSettings(page);
    }
  });

  test("a session tab switches away from the settings in one click", async ({ app }) => {
    test.skip(test.info().project.name.includes("phone"), "wide layout");
    await app.launch(populated());
    const page = app.page;
    await openSession(app, "db-primary");
    const tab = page.getByRole("toolbar").getByRole("button", { name: /db-primary/ }).first();
    await expect(tab).toHaveAttribute("aria-current", "page");
    await openSettings(page);
    await expect(tab).not.toHaveAttribute("aria-current", "page");
    await tab.click();
    await expect(page.getByRole("region", { name: "Settings" })).toHaveCount(0);
    await expect(tab).toHaveAttribute("aria-current", "page");
  });

  test("the chosen category is kept when switching away and back", async ({ app }) => {
    test.skip(test.info().project.name.includes("phone"), "wide layout");
    await app.launch({ ...populated(), servers: [server({ id: "s1", name: "alpha" })], aiProviders: [aiProvider({ id: "p1" })] });
    const page = app.page;
    await openSettings(page, "About");
    await page.getByRole("button", { name: "Connect", exact: true }).click();
    await openSettings(page);
    await expect(page.getByRole("region", { name: "Settings" }).getByRole("button", { name: "About", exact: true })).toHaveAttribute("aria-current", "page");
  });
});
