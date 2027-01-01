// Issue #2031: the chat error of a file write that was refused because the
// app could not check whether the target exists.
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { captureScreen } from "../support/screenshots";
import { openSession } from "../support/session";

const PATH = "/etc/ssl/private/very-long-directory-name-for-a-service/configuration/server.key";

test("file write refused, existence unknown", async ({ app }) => {
  await app.launch(populated());
  const sessionId = await openSession(app, "db-primary");
  await app.emit("chat-error", {
    sessionId,
    message: `'${PATH}' was not written: stat denied`,
    code: "SSH_SFTP_EXISTENCE_UNKNOWN",
    path: PATH,
  });
  await expect(app.page.getByText(PATH)).toBeVisible();
  await captureScreen(app.page, "write-existence-unknown");
});
