// Case 6: the server tree in "Manage".
import type { Locator, Page } from "@playwright/test";
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { captureCurrent, captureScreen } from "../support/screenshots";

/** The block of a folder in the tree: its row plus everything inside it. */
function folderBlock(page: Page, folderRow: Locator): Locator {
  return page.locator("[data-drop-target]").filter({ has: folderRow }).last();
}

test.describe("server tree", () => {
  test.beforeEach(async ({ app }) => {
    await app.launch(populated());
    await app.page.getByRole("button", { name: "Manage", exact: true }).click();
  });

  test("dragging a server onto a folder moves it there", async ({ app }) => {
    const page = app.page;
    if (process.env.SCREENSHOT_SCHEME === "dark") await page.emulateMedia({ colorScheme: "dark" });
    const serverRow = page.getByRole("treeitem", { name: "standalone", exact: true });
    const labRow = page.getByRole("treeitem", { name: "Lab", exact: true });
    await expect(folderBlock(page, labRow)).not.toContainText("standalone");

    // Hold the pointer over the folder: the ghost shows the mono name and the drop hint.
    const from = await serverRow.boundingBox();
    const to = await labRow.boundingBox();
    expect(from && to, "drag source and target need a layout box").toBeTruthy();
    await page.mouse.move(from!.x + from!.width / 2, from!.y + from!.height / 2);
    await page.mouse.down();
    await page.mouse.move(to!.x + to!.width / 2, to!.y + to!.height / 2, { steps: 12 });
    const ghost = page.locator("div[aria-hidden='true'].pointer-events-none").filter({ hasText: "→ move into this group" });
    await expect(ghost).toBeVisible();
    await expect(ghost.locator("span.font-mono")).toHaveText("standalone");
    await expect(ghost.locator('svg[data-icon="move"]')).toBeVisible();
    await captureCurrent(page, `manage-drag-${process.env.SCREENSHOT_SCHEME ?? "light"}`);
    await page.mouse.up();

    await expect.poll(() => app.calls("move_server_to_group")).toEqual([
      { cmd: "move_server_to_group", args: { id: "s-loose", groupId: "g-lab" } },
    ]);
    // The tree reloads and shows the server inside the folder.
    await expect(folderBlock(page, labRow).getByRole("treeitem", { name: "standalone", exact: true })).toBeVisible();
  });

  test("Duplicate from the server form and the right-click menu adds the copies and opens them", async ({ app }) => {
    const page = app.page;
    await page.getByRole("treeitem", { name: "standalone", exact: true }).click();
    await expect(page.getByTestId("server-form")).toBeVisible();
    await page.getByTestId("server-duplicate").click();
    await expect(page.getByRole("treeitem", { name: "standalone (copy)", exact: true })).toHaveAttribute("aria-selected", "true");
    await expect(page.getByRole("heading", { name: /standalone \(copy\)/i })).toBeVisible();

    await page.getByRole("treeitem", { name: "standalone", exact: true }).click({ button: "right" });
    await page.getByRole("menuitem", { name: "Duplicate", exact: true }).click();
    await expect(page.getByRole("treeitem", { name: "standalone (copy 2)", exact: true })).toHaveAttribute("aria-selected", "true");
    await expect.poll(() => app.calls("duplicate_server").then((c) => c.map((x) => x.args))).toEqual([
      { sourceId: "s-loose", name: "standalone (copy)" },
      { sourceId: "s-loose", name: "standalone (copy 2)" },
    ]);
  });

  test("a new server created from a group's + menu starts in that folder", async ({ app }) => {
    const page = app.page;
    await page.getByRole("button", { name: "Add to Lab", exact: true }).click();
    await page.getByRole("menuitem", { name: "New server", exact: true }).click();
    // The form's "Group" field, found through its label.
    const groupField = page.getByLabel("Group", { exact: true });
    await expect(groupField).toHaveValue("g-lab");
  });

  test("a group's + button is hidden when idle and shows on hover, selection and focus", async ({ app }) => {
    const page = app.page;
    const plus = page.getByRole("button", { name: "Add to Lab", exact: true });
    const labRow = page.getByRole("treeitem", { name: "Lab", exact: true });
    const other = page.getByRole("treeitem", { name: "standalone", exact: true });
    await expect(plus).toHaveCSS("opacity", "0");
    await labRow.hover();
    await expect(plus).toHaveCSS("opacity", "1");
    await other.hover();
    await expect(plus).toHaveCSS("opacity", "0");
    await labRow.click();
    // Drop keyboard focus and the pointer so only the selection can keep the button visible.
    await labRow.evaluate((el) => (el as HTMLElement).blur());
    await page.mouse.move(0, 0);
    await expect(labRow).toHaveAttribute("aria-selected", "true");
    await expect(plus).toHaveCSS("opacity", "1");
    await other.click();
    await page.mouse.move(0, 0);
    await expect(plus).toHaveCSS("opacity", "0");
    await plus.focus();
    await expect(plus).toHaveCSS("opacity", "1");
  });

  test("a folder collapses and expands by chevron and by Left/Right, and its tree stays a tree", async ({ app }) => {
    const page = app.page;
    const lab = page.getByRole("treeitem", { name: "Lab", exact: true });
    await expect(lab).toHaveAttribute("aria-expanded", "true");
    const inside = folderBlock(page, lab).getByRole("treeitem").nth(1);
    await expect(inside).toBeVisible();

    await lab.getByTestId("group-chevron").click();
    await expect(lab).toHaveAttribute("aria-expanded", "false");
    await expect(inside).toBeHidden();

    await lab.focus();
    await page.keyboard.press("ArrowRight");
    await expect(lab).toHaveAttribute("aria-expanded", "true");
    await expect(inside).toBeVisible();
    await page.keyboard.press("ArrowLeft");
    await expect(lab).toHaveAttribute("aria-expanded", "false");
    await expect(lab).toBeFocused();
  });

  // Review screenshots (SCREENSHOT_LABEL=before|after, SCREENSHOT_SCHEME=dark).
  test("review screenshots of the Manage sidebar", async ({ app }) => {
    if (process.env.SCREENSHOT_SCHEME === "dark") await app.page.emulateMedia({ colorScheme: "dark" });
    await app.page.getByRole("treeitem", { name: "standalone", exact: true }).click();
    await captureScreen(app.page, `manage-sidebar-${process.env.SCREENSHOT_SCHEME ?? "light"}`);
  });
});
