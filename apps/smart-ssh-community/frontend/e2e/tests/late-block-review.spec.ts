// Issue #2554: a rule added while an automatic command waited for its turn
// blocks it; its card shows the block and offers no confirmation.
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { expectNoSeriousA11yViolations } from "../support/axe";
import { captureScreen } from "../support/screenshots";
import { openSession, redCommandProposal } from "../support/session";

test("an automatic command blocked before its start", async ({ app }) => {
  await app.launch(populated());
  const sessionId = await openSession(app, "db-primary");
  await app.emit("chat-action-proposed", {
    ...redCommandProposal(sessionId, "systemctl restart app"),
    decision: "AutoExec",
    riskAssessment: null,
  });
  await expect(app.page.getByText("systemctl restart app")).toBeVisible();
  await app.emit("action-decision-escalated", {
    sessionId,
    actionId: "action-1",
    reason: "Blocked by a deny rule",
    code: "FILTER_RULE_DENY",
    denied: true,
  });
  await expect(app.page.getByText("Blocked", { exact: false }).first()).toBeVisible();
  await expect(app.page.getByRole("button", { name: "Run", exact: true })).toHaveCount(0);
  await captureScreen(app.page, "late-block");
  await expectNoSeriousA11yViolations(app.page, "late block card");
});
