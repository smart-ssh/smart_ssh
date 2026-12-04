// Issue #1628: screenshots of the "All tabs" dropdown (open menu, current size only).
import { test } from "../support/app";
import { populated } from "../support/data";
import { captureCurrent } from "../support/screenshots";
import { openSession } from "../support/session";

test("screenshot: all tabs dropdown", async ({ app }) => {
  test.skip(test.info().project.name.includes("phone"), "wide layout");
  await app.launch(populated());
  const page = app.page;
  await openSession(app, "db-primary");
  await page.getByRole("button", { name: "Connect", exact: true }).click();
  await openSession(app, "web-1");
  await page.getByRole("button", { name: "All tabs", exact: true }).click();
  await page.getByRole("menu", { name: "All tabs" }).waitFor();
  await captureCurrent(page, "all-tabs-menu");
});
