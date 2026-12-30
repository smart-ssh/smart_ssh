// Issue #2261: an edited command that still holds a hidden character or its
// escape cannot be run; the reason sits beside Execute and names the escape.
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { captureScreen } from "../support/screenshots";
import { openSession, redCommandProposal } from "../support/session";

test("screenshot of an edited command that holds a hidden character", async ({ app }) => {
  await app.launch(populated());
  const sessionId = await openSession(app, "db-primary");
  await app.emit("chat-action-proposed", redCommandProposal(sessionId, "ls PLACEHOLDER"));
  await app.page.getByRole("textbox", { name: "Command — editable" }).fill("ls a​b");
  await expect(app.page.getByTestId("edited-command-escaped")).toBeVisible();
  await expect(app.page.getByRole("button", { name: "Execute" })).toBeDisabled();
  await expect(app.page.getByRole("alert").filter({ hasText: "\\u200b" })).toBeVisible();
  await captureScreen(app.page, "hidden-chars-edit-blocked");
});
