// Issue #1974: the path of a file action card shows hidden characters as
// escapes, in normal case and monospace, in its own element. Issue #2317: marks
// are highlighted, relative paths are flagged and stacked marks are clipped.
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
  // `toHaveText` reads the DOM text, so the letter case needs its own check.
  await expect(paths.nth(0)).toHaveCSS("text-transform", "none");
  await captureScreen(app.page, "file-action-path");
  await expectNoSeriousA11yViolations(app.page, "chat file action path");
});

test("marks, relative flag and stacked combining marks", async ({ app }) => {
  await app.launch(populated());
  const sessionId = await openSession(app, "db-primary");
  const base = redCommandProposal(sessionId, "x");
  const propose = (actionId: string, path: string) =>
    app.emit("chat-action-proposed", { ...base, actionId, action: { ReadRemoteFile: { path } } });
  await propose("a1", "/srv/a\\rb and a\rb\tc\nd ");
  await propose("a2", `logs/z${"\u0351".repeat(60)}.txt`);
  const paths = app.page.getByTestId("action-path");
  await expect(paths).toHaveCount(2);
  await expect(paths.nth(0).locator("[data-control-char]")).toHaveText(["\\r", "\\t", "\\n", "␣"]);
  await expect(app.page.getByTestId("action-path-relative")).toHaveCount(1);
  await expect(paths.nth(1)).toHaveCSS("overflow", "hidden");
  await captureScreen(app.page, "file-action-path-marks");
  await expectNoSeriousA11yViolations(app.page, "chat file action path marks");
});
