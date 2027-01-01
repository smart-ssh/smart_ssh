// Case 4: the host key prompt of a first connection.
import { expect, test } from "../support/app";
import { ACKNOWLEDGED, server } from "../support/data";
import { expectReachableByTab, expectUsable } from "../support/layout";

const FINGERPRINT = "SHA256:Zm9vYmFyYmF6cXV4cXV1eGNvcmdlZ3JhdWx0Z2FycGx5";

test("host key prompt: shows the key, accepts nothing without a click, Reject leaves no connection", async ({ app }) => {
  await app.launch({
    settings: { ...ACKNOWLEDGED },
    servers: [server({ id: "s-new", name: "fresh-host", host: "fresh.example.test", port: 2222 })],
    hostKeys: { "s-new": { kind: "unknown", fingerprint: FINGERPRINT, keyType: "ssh-ed25519" } },
  });
  const page = app.page;

  const entry = page.getByRole("button", { name: /^fresh-host\b/ });
  await entry.click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  // Issue #548: the attempt runs in its own connecting tab.
  await expect(page.getByRole("heading", { name: "Connecting to fresh-host …" })).toBeVisible();
  await expect(dialog).toContainText("fresh.example.test:2222");
  await expect(dialog).toContainText(FINGERPRINT);
  await expect(dialog).toContainText("ssh-ed25519");
  // Unknown variant: plain "Offered" row, no danger band or ticks.
  await expect(dialog.getByRole("term").filter({ hasText: /^Offered$/ })).toHaveCount(1);
  await expect(dialog.getByTestId("host-key-header")).toHaveCount(0);

  // Nothing is decided while the dialog is open.
  expect(await app.calls("confirm_host_key")).toEqual([]);

  const reject = dialog.getByRole("button", { name: "Reject", exact: true });
  const trust = dialog.getByRole("button", { name: "Trust", exact: true });
  await expect(trust).toBeEnabled();
  await expectUsable(reject);
  await expectUsable(trust);
  // Both decisions are reachable by keyboard inside the dialog.
  await expectReachableByTab(page, trust, { maxPresses: 4 });
  await expectReachableByTab(page, reject, { maxPresses: 4 });

  await reject.click();
  await expect(dialog).toBeHidden();
  const decisions = await app.calls("confirm_host_key");
  expect(decisions).toHaveLength(1);
  expect(decisions[0].args.decision).toEqual({ decision: "reject" });
  // Issue #2364: the answer names the prompt it was given for.
  expect(typeof decisions[0].args.promptId).toBe("number");

  // The connection is not established: the tab shows the error, no session.
  await expect(page.getByText("Host key was rejected")).toBeVisible();
  await expect(page.getByRole("heading", { name: "Connection to fresh-host failed" })).toBeVisible();
  const snapshot = (await page.evaluate(() => window.__e2e!.snapshot())) as { sessions: unknown[] };
  expect(snapshot.sessions).toEqual([]);
  await expect(page.locator("form textarea")).toHaveCount(0);
});

test("host key prompt: a changed key shows both fingerprints, accepts nothing without a click, Cancel leaves no connection", async ({ app }) => {
  const KNOWN = "SHA256:a25vd25rZXlrbm93bmtleWtub3dua2V5a25vd25rZXk";
  await app.launch({
    settings: { ...ACKNOWLEDGED },
    servers: [server({ id: "s-old", name: "moved-host", host: "moved.example.test", port: 2200 })],
    hostKeys: { "s-old": { kind: "mismatch", fingerprint: FINGERPRINT, expectedFingerprint: KNOWN, keyType: "ssh-ed25519" } },
  });
  const page = app.page;

  await page.getByRole("button", { name: /^moved-host\b/ }).click();
  const dialog = page.getByRole("alertdialog");
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText("moved.example.test:2200");
  await expect(dialog).toContainText(KNOWN);
  await expect(dialog).toContainText(FINGERPRINT);
  await expect(dialog).toContainText("ssh-ed25519");
  // Mismatch variant: danger header band with warn icon, ticks, label/value rows.
  await expect(dialog.getByTestId("host-key-header")).toHaveClass(/bg-danger-subtle/);
  await expect(dialog.getByTestId("host-key-header").locator('[data-icon="warn"]')).toHaveCount(1);
  await expect(page.getByTestId("dialog-ticks")).toHaveCount(1);
  await expect(dialog.getByRole("term")).toHaveText(["Known", "Offered Now", "Key type"]);

  expect(await app.calls("confirm_host_key")).toEqual([]);

  const cancel = dialog.getByRole("button", { name: "Cancel Connection", exact: true });
  const trustAnyway = dialog.getByRole("button", { name: "Trust Anyway", exact: true });
  await expect(trustAnyway).toBeEnabled();
  await expectUsable(cancel);
  await expectUsable(trustAnyway);
  await expectReachableByTab(page, trustAnyway, { maxPresses: 4 });
  await expectReachableByTab(page, cancel, { maxPresses: 4 });

  await cancel.click();
  await expect(dialog).toBeHidden();
  const decisions = await app.calls("confirm_host_key");
  expect(decisions).toHaveLength(1);
  expect(decisions[0].args.decision).toEqual({ decision: "reject" });

  await expect(page.getByText("Host key was rejected")).toBeVisible();
  const snapshot = (await page.evaluate(() => window.__e2e!.snapshot())) as { sessions: unknown[] };
  expect(snapshot.sessions).toEqual([]);
  await expect(page.locator("form textarea")).toHaveCount(0);
});

// Issue #2557: Trust is enabled a moment after the dialog appears.
test("host key prompt: Trust works with the keyboard once it is enabled", async ({ app }) => {
  await app.launch({
    settings: { ...ACKNOWLEDGED },
    servers: [server({ id: "s-new", name: "fresh-host", host: "fresh.example.test" })],
    hostKeys: { "s-new": { kind: "unknown", fingerprint: FINGERPRINT, keyType: "ssh-ed25519" } },
  });
  const page = app.page;
  await page.getByRole("button", { name: /^fresh-host\b/ }).click();
  const dialog = page.getByRole("dialog");
  const trust = dialog.getByRole("button", { name: "Trust", exact: true });
  await expect(trust).toBeEnabled();
  await page.keyboard.press("Tab");
  await expect(trust).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(dialog).toBeHidden();
  const decisions = await app.calls("confirm_host_key");
  expect(decisions.map((d) => d.args.decision)).toEqual([{ decision: "trust" }]);
});
