// Issue #1855: the confirmation card names the text a transform will send
// ("Will run as") while it waits for the answer and on an automatic run (#2123).
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { captureScreen } from "../support/screenshots";
import { openSession, redCommandProposal } from "../support/session";

test.describe("outgoing preview on the confirmation card", () => {
  test("screenshot of the preview next to the command", async ({ app }) => {
    await app.launch(populated());
    const sessionId = await openSession(app, "db-primary");
    await app.emit("chat-action-proposed", {
      ...redCommandProposal(sessionId, "cat PLACEHOLDER"),
      outgoingPreview: "cat /etc/shadow",
    });
    await expect(app.page.getByTestId("outgoing-preview")).toBeVisible();
    await captureScreen(app.page, "outgoing-preview");
  });

  test("screenshot of an edited command with its own preview", async ({ app }) => {
    await app.launch({
      ...populated(),
      commands: {
        explain_confirmation: {
          result: { segments: [], suggestions: [], outgoingPreview: "cat /etc/shadow2", outgoingPreviewToken: "tok" },
        },
      },
    });
    const sessionId = await openSession(app, "db-primary");
    await app.emit("chat-action-proposed", redCommandProposal(sessionId, "cat PLACEHOLDER"));
    await app.page.getByRole("textbox", { name: "Command — editable" }).fill("cat NEW");
    await expect(app.page.getByTestId("edited-outgoing-preview")).toBeVisible();
    await expect(app.page.getByRole("button", { name: "Execute" })).toBeEnabled();
    await captureScreen(app.page, "outgoing-preview-edited");
  });
});
