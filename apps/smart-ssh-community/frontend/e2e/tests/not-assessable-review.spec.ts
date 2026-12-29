// The confirmation of a command that could not be checked (review screenshots).
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { captureScreen } from "../support/screenshots";
import { openSession, redCommandProposal } from "../support/session";

test("@screenshot the confirmation names a command that could not be checked", async ({ app }) => {
  await app.launch(populated());
  const sessionId = await openSession(app, "db-primary");
  await app.emit("chat-action-proposed", {
    ...redCommandProposal(sessionId, "ls /usr/lib/openssh/sftp-server -la"),
    decision: {
      Confirm: { reason: "not assessable", code: "FILTER_COMMAND_NOT_ASSESSABLE_REQUIRES_CONFIRM" },
    },
  });
  const message = app.page.getByText(/to be checked – always requires confirmation/);
  await expect(message).toBeVisible();
  await captureScreen(app.page, "not-assessable-confirm", () => message.scrollIntoViewIfNeeded());
});
