// Issue #603: the add-provider form is a dialog over the Settings modal.
// Title and actions stay usable, only the body scrolls, focus returns.
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { expectNoSeriousA11yViolations } from "../support/axe";
import { expectOnlyContentScrolls, expectTabOrderFollowsVisualOrder, expectUsable, scrollContainerWithin } from "../support/layout";

test("add provider dialog: title and actions usable, body scrolls, focus returns", async ({ app }) => {
  await app.launch(populated());
  const page = app.page;
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "AI Provider", exact: true }).click();
  const addButton = page.getByRole("button", { name: "Add Provider", exact: true });
  await addButton.click();

  const dialog = page.getByRole("dialog", { name: "Add Provider" });
  await expect(dialog).toBeVisible();
  // Grow the body so it overflows in every viewport.
  await dialog.getByRole("button", { name: "Advanced" }).click();
  for (let i = 0; i < 8; i++) {
    await dialog.getByRole("button", { name: "+ Header", exact: true }).click();
  }

  const title = dialog.getByRole("heading", { name: "Add Provider" });
  const cancel = dialog.getByRole("button", { name: "Cancel", exact: true });
  const add = dialog.getByRole("button", { name: "Add", exact: true });
  await expectUsable(title);
  await expectUsable(cancel);
  await expectUsable(add);
  await expectOnlyContentScrolls(await scrollContainerWithin(dialog, dialog.getByLabel("Name", { exact: true })), [title, cancel, add]);
  await expectUsable(add);

  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(page.getByRole("button", { name: "AI Provider", exact: true })).toBeVisible();
  await expect(addButton).toBeFocused();
});

// Issue #1377: the add action sits in the section header and the dialog fields use `Field`.
test("add provider: header button is reachable, dialog fields have accessible names", async ({ app }) => {
  await app.launch(populated());
  const page = app.page;
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "AI Provider", exact: true }).click();
  const addButton = page.getByRole("button", { name: "Add Provider", exact: true });
  await expect(addButton).toHaveCount(1);
  await addButton.focus();
  await expect(addButton).toBeFocused();
  await page.keyboard.press("Enter");

  const dialog = page.getByRole("dialog", { name: "Add Provider" });
  await expect(dialog).toBeVisible();
  for (const name of ["Name", "API Key"]) {
    await expect(dialog.getByLabel(name, { exact: false }).first()).toBeVisible();
  }
  await expect(dialog.getByRole("combobox").first()).toBeVisible();
  await dialog.getByRole("button", { name: /Advanced/ }).click();
  await expect(dialog.getByLabel(/Max. response length/).first()).toBeVisible();
});

// Issue #1640: a kind contributed by the embedding application gets its own form.
test("add provider with a registered kind: accessible, Tab order follows the visual order", async ({ app }) => {
  await app.launch(populated());
  const page = app.page;
  await page.evaluate(() => {
    (window as unknown as { __e2eExtensions: { registerTestAiProviderKind: (id: string, label: string, needsCredential?: boolean) => void } }).__e2eExtensions.registerTestAiProviderKind("acme", "Acme AI");
  });
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "AI Provider", exact: true }).click();
  await page.getByRole("button", { name: "Add Provider", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Add Provider" });
  await dialog.getByRole("combobox", { name: "Type" }).selectOption({ label: "Acme AI" });
  await expect(dialog.getByLabel("Region")).toHaveValue("eu");
  await expect(dialog.getByLabel("Base URL")).toHaveCount(0);
  await expect(dialog.getByRole("button", { name: "Test credentials" })).toBeVisible();
  await expectNoSeriousA11yViolations(page, "add provider: registered kind");
  await expectTabOrderFollowsVisualOrder(page, dialog);
});

// Issue #1640: a contributed kind that declares a credential also shows the key field.
test("add provider with a registered kind needing a credential: accessible, Tab order kind form -> key field", async ({ app }) => {
  await app.launch(populated());
  const page = app.page;
  await page.evaluate(() => {
    (window as unknown as { __e2eExtensions: { registerTestAiProviderKind: (id: string, label: string, needsCredential?: boolean) => void } }).__e2eExtensions.registerTestAiProviderKind("acme", "Acme AI", true);
  });
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "AI Provider", exact: true }).click();
  await page.getByRole("button", { name: "Add Provider", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Add Provider" });
  await dialog.getByRole("combobox", { name: "Type" }).selectOption({ label: "Acme AI" });
  await expect(dialog.getByLabel("Region")).toHaveValue("eu");
  await expect(dialog.getByLabel("API Key")).toBeVisible();
  await expectNoSeriousA11yViolations(page, "add provider: registered kind with credential");
  await expectTabOrderFollowsVisualOrder(page, dialog);
});
