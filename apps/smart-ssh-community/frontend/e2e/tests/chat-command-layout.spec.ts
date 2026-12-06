// Issue #1663 (Spec 0118): chained commands one per line in the action card,
// with a formatted/original toggle that is remembered.
import { expect, test, type AppDriver } from "../support/app";
import { populated } from "../support/data";
import { expectNoSeriousA11yViolations } from "../support/axe";
import { captureScreen } from "../support/screenshots";
import { openSession, redCommandProposal } from "../support/session";

const CHAIN = "echo a; echo b && rm -f x";
const PIPE_CHAIN = "cat f | grep x; ls";

const CHAIN_LAYOUT = [
  { text: "echo a", operator: ";" },
  { text: "echo b", operator: "&&" },
  { text: "rm -f x", operator: null },
];
const PIPE_LAYOUT = [
  { text: "cat f | grep x", operator: ";" },
  { text: "ls", operator: null },
];

async function launch(app: AppDriver, layout: unknown) {
  // `undefined`: the fake backend's own layout (chains split, single commands not).
  await app.launch({
    ...populated(),
    commands: layout === undefined ? {} : { command_display_layout: { result: layout } },
  });
  return openSession(app, "db-primary");
}

test("formatted view, toggle, persistence and axe", async ({ app }) => {
  const sessionId = await launch(app, CHAIN_LAYOUT);
  await app.emit("chat-action-proposed", redCommandProposal(sessionId, CHAIN));
  await expect(app.page.getByText("echo a;", { exact: true })).toBeVisible();
  await expect(app.page.getByText("echo b &&", { exact: true })).toBeVisible();
  await expect(app.page.getByText("rm -f x", { exact: true })).toBeVisible();
  await captureScreen(app.page, "command-formatted");
  await expectNoSeriousA11yViolations(app.page, "chat command formatted");

  await app.emit("chat-action-proposed", redCommandProposal(sessionId, CHAIN, "action-2"));
  await expect(app.page.getByText("echo a;", { exact: true })).toHaveCount(2);

  await app.page.getByRole("button", { name: "Show original" }).first().click();
  await expect(app.page.getByText("echo a;", { exact: true })).toHaveCount(0);
  // The choice is global: the second card follows it.
  await expect(app.page.locator("code", { hasText: CHAIN })).toHaveCount(2);
  await captureScreen(app.page, "command-original");
  await expectNoSeriousA11yViolations(app.page, "chat command original");

  // Remembered across restarts: the choice is written to the settings store.
  await expect.poll(() => app.calls("set_ui_preference")).toHaveLength(1);
  expect((await app.calls("set_ui_preference"))[0]!.args).toEqual({ key: "commandFormatted", value: false });
  await app.page.getByRole("button", { name: "Show formatted" }).first().click();
  await expect(app.page.getByText("echo a;", { exact: true })).toHaveCount(2);
});

test("a pipeline stays intact on its line", async ({ app }) => {
  const sessionId = await launch(app, PIPE_LAYOUT);
  await app.emit("chat-action-proposed", redCommandProposal(sessionId, PIPE_CHAIN));
  await expect(app.page.getByText("cat f | grep x;", { exact: true })).toBeVisible();
  await expect(app.page.getByText("ls", { exact: true })).toBeVisible();
});

test("a command without a layout has no toggle", async ({ app }) => {
  const sessionId = await launch(app, null);
  await app.emit("chat-action-proposed", redCommandProposal(sessionId, "uptime"));
  await expect(app.page.getByText("uptime", { exact: true })).toBeVisible();
  await expect(app.page.getByRole("button", { name: /Show (original|formatted)/ })).toHaveCount(0);
});

// A real copy (Ctrl/Cmd+C) of a selection that crosses the block boundary.
async function realCopy(app: AppDriver, from: string, to: string) {
  await app.page.evaluate(() => {
    (window as unknown as { __copied: string | null }).__copied = null;
    document.addEventListener("copy", (e) => {
      (window as unknown as { __copied: string | null }).__copied = e.clipboardData?.getData("text/plain") ?? null;
    });
  });
  await app.page.evaluate(
    ([a, b]) => {
      const code = document.querySelector("[data-command-block] code")!;
      const lines = code.querySelectorAll("[data-line]");
      const r = document.createRange();
      if (a === "before") r.setStart(code.closest("[data-command-block]")!.parentElement!, 0);
      else r.setStart(lines[1]!.firstChild!, 5);
      if (b === "after") r.setEndAfter(code.closest("[data-command-block]")!.parentElement!);
      else r.setEnd(lines[1]!.firstChild!, 4);
      const sel = window.getSelection()!;
      sel.removeAllRanges();
      sel.addRange(r);
    },
    [from, to],
  );
  await app.page.keyboard.press("ControlOrMeta+C");
  await expect.poll(() => app.page.evaluate(() => (window as unknown as { __copied: string | null }).__copied)).not.toBeNull();
  return app.page.evaluate(() => (window as unknown as { __copied: string | null }).__copied);
}

test("copy across the block boundary keeps the original command text", async ({ app }) => {
  const sessionId = await launch(app, CHAIN_LAYOUT);
  await app.emit("chat-action-proposed", redCommandProposal(sessionId, CHAIN));
  await expect(app.page.getByText("echo a;", { exact: true })).toBeVisible();
  // Selection starting before the block: the command part comes from the original.
  const fromBefore = await realCopy(app, "before", "inside");
  expect(fromBefore).toMatch(/\necho a; echo$/);
  // The part inside the block is one line of the original, not the reformatted lines.
  expect(fromBefore).not.toContain("echo a;\n");
  // Selection ending after the block: the original tail, not the reformatted lines.
  const toAfter = await realCopy(app, "inside", "after");
  expect(toAfter).toMatch(/^b && rm -f x\n/);
  expect(toAfter).not.toContain("b &&\n");
});

test("copy across two cards gives each command as original, the text between as rendered", async ({ app }) => {
  const sessionId = await launch(app, CHAIN_LAYOUT);
  await app.emit("chat-action-proposed", redCommandProposal(sessionId, CHAIN));
  await app.emit("chat-action-proposed", redCommandProposal(sessionId, CHAIN, "action-2"));
  await expect(app.page.getByText("echo a;", { exact: true })).toHaveCount(2);
  await app.page.evaluate(() => {
    (window as unknown as { __copied: string | null }).__copied = null;
    document.addEventListener("copy", (e) => {
      (window as unknown as { __copied: string | null }).__copied = e.clipboardData?.getData("text/plain") ?? null;
    });
    const codes = document.querySelectorAll("[data-command-block] code");
    const first = codes[0]!.querySelectorAll("[data-line]")[0]!.firstChild!;
    const lastLines = codes[1]!.querySelectorAll("[data-line]");
    const last = lastLines[lastLines.length - 1]!.firstChild!;
    const r = document.createRange();
    r.setStart(first, 0);
    r.setEnd(last, last.textContent!.length);
    const sel = window.getSelection()!;
    sel.removeAllRanges();
    sel.addRange(r);
  });
  await app.page.keyboard.press("ControlOrMeta+C");
  await expect.poll(() => app.page.evaluate(() => (window as unknown as { __copied: string | null }).__copied)).not.toBeNull();
  const copied = (await app.page.evaluate(() => (window as unknown as { __copied: string | null }).__copied))!;
  expect(copied.startsWith(CHAIN + "\n")).toBe(true);
  expect(copied.endsWith("\n" + CHAIN)).toBe(true);
  // Both commands are the original; no reformatted line pair is left.
  expect(copied).not.toContain("echo a;\n");
  // The header text between the cards keeps its line breaks.
  expect(copied).toMatch(/Command needs confirmation\nCommand — editable\n/);
  // Text hidden in a tooltip is not copied.
  expect(copied).not.toContain("Deletes files recursively");
});

// Selects the whole command `code` of the first block and presses Ctrl/Cmd+C;
// returns whether the app took the copy over, and what it put on the clipboard.
async function copyWholeBlock(app: AppDriver) {
  await app.page.evaluate(() => {
    const w = window as unknown as { __copy: { prevented: boolean; text: string } | null };
    w.__copy = null;
    // Registered after the app's listener, so `defaultPrevented` shows its decision.
    document.addEventListener("copy", (e) => {
      w.__copy = { prevented: e.defaultPrevented, text: e.clipboardData?.getData("text/plain") ?? "" };
    });
    const r = document.createRange();
    r.selectNodeContents(document.querySelector("[data-command-block] code")!);
    const sel = window.getSelection()!;
    sel.removeAllRanges();
    sel.addRange(r);
  });
  await app.page.keyboard.press("ControlOrMeta+C");
  await expect.poll(() => app.page.evaluate(() => (window as unknown as { __copy: unknown }).__copy)).not.toBeNull();
  return app.page.evaluate(() => (window as unknown as { __copy: { prevented: boolean; text: string } }).__copy);
}

test("a copy of the whole formatted command is the original without the prompt", async ({ app }) => {
  const sessionId = await launch(app, CHAIN_LAYOUT);
  await app.emit("chat-action-proposed", redCommandProposal(sessionId, CHAIN));
  await expect(app.page.getByText("echo a;", { exact: true })).toBeVisible();
  expect(await copyWholeBlock(app)).toEqual({ prevented: true, text: CHAIN });
});

test("a copy of a card without a layout is left to the browser", async ({ app }) => {
  const sessionId = await launch(app, null);
  await app.emit("chat-action-proposed", redCommandProposal(sessionId, "uptime -p"));
  await expect(app.page.getByText("uptime -p", { exact: true })).toBeVisible();
  const copy = await copyWholeBlock(app);
  expect(copy!.prevented).toBe(false);
});

test("a copy in the original view is left to the browser", async ({ app }) => {
  const sessionId = await launch(app, CHAIN_LAYOUT);
  await app.emit("chat-action-proposed", redCommandProposal(sessionId, CHAIN));
  await app.page.getByRole("button", { name: "Show original" }).click();
  await expect(app.page.getByRole("button", { name: "Show formatted" })).toBeVisible();
  const copy = await copyWholeBlock(app);
  expect(copy!.prevented).toBe(false);
});

for (const formattedFirst of [true, false]) {
  test(`a copy across a formatted card and a card without a layout has no prompt (${formattedFirst ? "formatted" : "plain"} first)`, async ({ app }) => {
    const sessionId = await launch(app, undefined);
    const first = formattedFirst ? CHAIN : "uptime -p";
    const second = formattedFirst ? "uptime -p" : CHAIN;
    await app.emit("chat-action-proposed", redCommandProposal(sessionId, first));
    await app.emit("chat-action-proposed", redCommandProposal(sessionId, second, "action-2"));
    await expect(app.page.getByText("echo a;", { exact: true })).toBeVisible();
    await expect(app.page.getByText("uptime -p", { exact: true })).toBeVisible();
    await app.page.evaluate(() => {
      const w = window as unknown as { __copy: { prevented: boolean; text: string } | null };
      w.__copy = null;
      document.addEventListener("copy", (e) => {
        w.__copy = { prevented: e.defaultPrevented, text: e.clipboardData?.getData("text/plain") ?? "" };
      });
      const codes = document.querySelectorAll("[data-command-block] code");
      const r = document.createRange();
      r.setStart(codes[0]!, 0);
      r.setEnd(codes[1]!, codes[1]!.childNodes.length);
      const sel = window.getSelection()!;
      sel.removeAllRanges();
      sel.addRange(r);
    });
    await app.page.keyboard.press("ControlOrMeta+C");
    await expect.poll(() => app.page.evaluate(() => (window as unknown as { __copy: unknown }).__copy)).not.toBeNull();
    const copy = await app.page.evaluate(() => (window as unknown as { __copy: { prevented: boolean; text: string } }).__copy);
    // The text between the cards is copied as rendered; what matters is the
    // two commands (the original, not the lines) and no prompt of either card.
    expect(copy!.prevented).toBe(true);
    expect(copy!.text.startsWith(`${first}\n`)).toBe(true);
    expect(copy!.text.endsWith(`\n${second}`)).toBe(true);
    expect(copy!.text).not.toContain("$ ");
  });
}
