// Issue #1628: the "All tabs" chevron at the end of the session tab strip.
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { openSession } from "../support/session";

const chevron = (page: import("@playwright/test").Page) => page.getByRole("button", { name: "All tabs", exact: true });

test.beforeEach(() => {
  test.skip(test.info().project.name.includes("phone"), "the narrow layout uses the burger menu");
});

test("the chevron is there with 0, 1 and many sessions and the menu lists views then sessions", async ({ app }) => {
  await app.launch(populated());
  const page = app.page;
  await expect(chevron(page)).toBeVisible();
  await chevron(page).click();
  const menu = page.getByRole("menu", { name: "All tabs" });
  await expect(menu.getByRole("menuitem")).toHaveText(["Connect", "Manage", "Filter Rules", "Settings"]);
  await expect(menu.getByRole("menuitem", { name: "Connect" })).toHaveAttribute("aria-current", "page");
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(chevron(page)).toBeFocused();

  await openSession(app, "db-primary");
  await expect(chevron(page)).toBeVisible();
  await page.getByRole("button", { name: "Connect", exact: true }).click();
  await openSession(app, "web-1");
  await chevron(page).click();
  await expect(menu.getByRole("menuitem")).toHaveText(["Connect", "Manage", "Filter Rules", "Settings", /db-primary/, /web-1/]);
  await expect(menu.getByRole("menuitem", { name: /web-1/ })).toHaveAttribute("aria-current", "page");
});

test("choosing a session, a view and settings switches to it and closes the menu", async ({ app }) => {
  await app.launch(populated());
  const page = app.page;
  await openSession(app, "db-primary");
  await page.getByRole("button", { name: "Connect", exact: true }).click();
  await openSession(app, "web-1");
  const menu = page.getByRole("menu", { name: "All tabs" });

  await chevron(page).click();
  await menu.getByRole("menuitem", { name: /db-primary/ }).click();
  await expect(menu).toHaveCount(0);
  const dbTab = page.getByRole("toolbar").getByRole("button", { name: /db-primary/ }).first();
  await expect(dbTab).toHaveAttribute("aria-current", "page");

  await chevron(page).click();
  await menu.getByRole("menuitem", { name: "Settings" }).click();
  await expect(page.getByRole("region", { name: "Settings" })).toBeVisible();
  await expect(menu).toHaveCount(0);

  await chevron(page).click();
  await expect(menu.getByRole("menuitem", { name: "Settings" })).toHaveAttribute("aria-current", "page");
  await menu.getByRole("menuitem", { name: "Manage" }).click();
  await expect(page.getByRole("region", { name: "Settings" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Manage", exact: true })).toHaveAttribute("aria-current", "page");
});

test("keyboard: arrows and Enter choose, Escape returns focus to the chevron, an outside click closes", async ({ app }) => {
  await app.launch(populated());
  const page = app.page;
  await openSession(app, "db-primary");
  const menu = page.getByRole("menu", { name: "All tabs" });

  await chevron(page).focus();
  await page.keyboard.press("Enter");
  await expect(menu.getByRole("menuitem", { name: "Connect" })).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByRole("menuitem", { name: "Manage" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(menu).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Manage", exact: true })).toHaveAttribute("aria-current", "page");

  await chevron(page).click();
  await expect(menu).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(chevron(page)).toBeFocused();

  await chevron(page).click();
  await expect(menu).toBeVisible();
  await page.mouse.click(300, 400);
  await expect(menu).toHaveCount(0);
});

test("choosing the already active session scrolls its wheel-scrolled-out tab back into the strip", async ({ app }) => {
  await app.launch(populated());
  const page = app.page;
  await openSession(app, "db-primary");
  for (let i = 1; i <= 6; i++) {
    await app.emit("mcp-action-tab-requested", { sessionId: `mcp-session-${i}`, serverId: "s-lab", clientName: `Client ${i}` });
  }
  const strip = page.getByRole("toolbar").first();
  await expect.poll(() => strip.evaluate((el) => el.scrollWidth > el.clientWidth)).toBe(true);
  const dbTab = strip.getByRole("button", { name: /db-primary/ }).first();
  await expect(dbTab).toHaveAttribute("aria-current", "page");
  await strip.evaluate((el) => (el.scrollLeft = el.scrollWidth));
  await expect(dbTab).not.toBeInViewport();

  await chevron(page).click();
  await page.getByRole("menu", { name: "All tabs" }).getByRole("menuitem", { name: /db-primary/ }).click();
  await expect(dbTab).toBeInViewport();
});
