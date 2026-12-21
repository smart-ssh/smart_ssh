// Issue #1974: the path of a file action card shows hidden characters as
// escapes, in normal case and monospace, in its own element.
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { expectNoSeriousA11yViolations } from "../support/axe";
import { captureScreen } from "../support/screenshots";
import { openSession, redCommandProposal } from "../support/session";

test("read and write paths show escapes and keep letter case", async ({ app }) => {
  await app.launch(populated());
  const sessionId = await openSession(app, "db-primary");
  const base = redCommandProposal(sessionId, "x");
  await app.emit("chat-action-proposed", {
    ...base,
    actionId: "a1",
    action: { ReadRemoteFile: { path: "/etc/Conf\rA​b" } },
  });
  await app.emit("chat-action-proposed", {
    ...base,
    actionId: "a2",
    action: { WriteRemoteFile: { path: "/tmp/My File.txt", content: "x" } },
  });
  const paths = app.page.getByTestId("action-path");
  await expect(paths).toHaveCount(2);
  await expect(paths.nth(0)).toHaveText("/etc/Conf\\rA\\u200bb");
  await expect(paths.nth(1)).toHaveText("/tmp/My File.txt");
  await captureScreen(app.page, "file-action-path");
  await expectNoSeriousA11yViolations(app.page, "chat file action path");
});
