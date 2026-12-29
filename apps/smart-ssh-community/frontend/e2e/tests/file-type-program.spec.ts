// Issue #2111: the program for a file type is chosen only through the
// backend's picker; the settings screen has no text field for a path.
import { readFileSync } from "node:fs";
import { expect, test } from "../support/app";
import { populated } from "../support/data";

const en = JSON.parse(readFileSync(new URL("../../src/locales/en/common.json", import.meta.url), "utf8"));

async function openFileTypes(page: import("@playwright/test").Page) {
  await page.getByRole("button", { name: en.settings.title, exact: true }).click();
  await page.getByRole("button", { name: en.settings.categories.fileTypes, exact: true }).click();
  await page.getByRole("button", { name: en.fileTypes.addRow, exact: true }).click();
  await page.getByRole("textbox", { name: en.fileTypes.extensionLabel }).fill("LOG");
}

test.describe("file type program picker", () => {
  test("a chosen program is shown, stored by the backend and has no text field", async ({ app }) => {
    const { page } = app;
    await app.launch(populated());
    await openFileTypes(page);
    // The only text field is the extension.
    await expect(page.getByRole("textbox")).toHaveCount(1);

    await page.getByRole("button", { name: en.fileTypes.chooseProgram, exact: true }).click();

    await expect(page.getByTestId("file-type-program")).toHaveText("/usr/bin/gedit");
    await expect(page.getByTestId("file-type-extension")).toHaveText(".log");
    expect(await app.calls("pick_file_type_program")).toEqual([
      { cmd: "pick_file_type_program", args: { extension: ".log", title: en.fileTypes.pickAppTitle } },
    ]);
    // The webview wrote nothing itself.
    expect(await app.calls("set_ui_preference")).toHaveLength(0);
  });

  test("cancelling the picker changes nothing", async ({ app }) => {
    const { page } = app;
    await app.launch(populated());
    await app.setCommand("pick_file_type_program", { result: null });
    await openFileTypes(page);

    await page.getByRole("button", { name: en.fileTypes.chooseProgram, exact: true }).click();

    await expect.poll(async () => (await app.calls("pick_file_type_program")).length).toBe(1);
    await expect(page.getByTestId("file-type-program")).toHaveText("");
    await expect(page.getByRole("alert")).toHaveCount(0);
  });

  test("a refused program is reported and not shown as chosen", async ({ app }) => {
    const { page } = app;
    await app.launch(populated());
    await app.setCommand("pick_file_type_program", {
      error: { message: "refused", code: "EDIT_COPY_PROGRAM_REFUSED" },
    });
    await openFileTypes(page);

    await page.getByRole("button", { name: en.fileTypes.chooseProgram, exact: true }).click();

    await expect(page.getByRole("alert")).toContainText(en.errors.EDIT_COPY_PROGRAM_REFUSED);
    await expect(page.getByTestId("file-type-program")).toHaveText("");
  });
});
