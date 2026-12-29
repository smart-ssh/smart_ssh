// Issue #1641 (Spec 0006 §5b): activity notices and questions of the AI
// provider in the chat — screenshots for the PR, the card's buttons by Tab
// with the reject option focused first, and an axe scan.
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { expectNoSeriousA11yViolations } from "../support/axe";
import { captureScreen } from "../support/screenshots";
import { openSession } from "../support/session";

const options = [
  { id: "once", label: "Allow once", kind: "allowOnce" },
  { id: "chat", label: "Allow for this chat", kind: "allowForChat" },
  { id: "no", label: "Reject", kind: "reject" },
];

test("provider activity: entries update in place, detail is collapsible", async ({ app }) => {
  await app.launch(populated());
  const sessionId = await openSession(app, "db-primary");
  const entry = (id: string, kind: string, title: string, status: string, detail: string | null = null) =>
    app.emit("chat-provider-activity", { sessionId, activity: { id, kind, title, detail, status } });
  await entry("a1", "tool", "Reading config", "running", "path: /etc/app.conf");
  await entry("a2", "plan", "Plan updated", "completed");
  await entry("a3", "thought", "Considering options", "pending");
  await entry("a4", "notice", "Rate limit reached", "failed");
  await entry("a1", "tool", "Reading config", "completed", "path: /etc/app.conf");
  const rows = app.page.getByTestId("provider-activity");
  await expect(rows).toHaveCount(4);
  await expect(rows.first()).toHaveAttribute("data-status", "completed");
  await rows.first().getByRole("button", { name: "Show details" }).click();
  await expect(rows.first().getByText("path: /etc/app.conf")).toBeVisible();
  await captureScreen(app.page, "chat-provider-activity");
  await expectNoSeriousA11yViolations(app.page, "chat provider activity");
});

test("provider confirmation: reject focused first, Tab reaches every button, card locks after the answer", async ({ app }) => {
  await app.launch(populated());
  const sessionId = await openSession(app, "db-primary");
  await app.emit("chat-provider-confirmation", {
    sessionId,
    key: "r1",
    title: "Allow the tool to read /etc?",
    detail: "The provider wants to read configuration files.",
    options,
  });
  const card = app.page.getByTestId("provider-confirmation");
  await expect(card).toBeVisible();
  await expect(card.getByRole("button", { name: "Reject" })).toBeFocused();
  await expect(card.getByText("Nothing is run on the server by this answer.")).toBeVisible();
  await captureScreen(app.page, "chat-provider-confirmation");
  await expectNoSeriousA11yViolations(app.page, "chat provider confirmation");
  await app.page.keyboard.press("Shift+Tab");
  await expect(card.getByRole("button", { name: "Allow for this chat" })).toBeFocused();
  await app.page.keyboard.press("Shift+Tab");
  await expect(card.getByRole("button", { name: "Allow once" })).toBeFocused();
  await card.getByRole("button", { name: "Allow once" }).focus();
  await app.page.keyboard.press("Enter");
  const answers = await app.calls("answer_provider_confirmation");
  expect(answers.map((c) => c.args)).toEqual([{ sessionId, key: "r1", optionId: "once" }]);
  await expect(card.getByRole("button")).toHaveCount(0);
  await expect(card).toContainText("You chose: Allow once");
  await expect(app.page.getByLabel("Message", { exact: true }).locator("visible=true")).toBeFocused();
  await expect(card).not.toContainText("Nothing is run on the server");
  await captureScreen(app.page, "chat-provider-confirmation-answered");
});

test("provider confirmation: a cancelled request shows 'Cancelled'", async ({ app }) => {
  await app.launch(populated());
  const sessionId = await openSession(app, "db-primary");
  await app.emit("chat-provider-confirmation", { sessionId, key: "r2", title: "Allow?", detail: null, options });
  await app.emit("chat-provider-confirmation-settled", { sessionId, key: "r2", chosenOptionId: null });
  const card = app.page.getByTestId("provider-confirmation");
  await expect(card).toContainText("Cancelled");
  await expect(card.getByRole("button")).toHaveCount(0);
  await captureScreen(app.page, "chat-provider-confirmation-cancelled");
});
