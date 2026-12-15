// Issue #1663 (Spec 0118): the action card's command block.
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../../testI18n";
import { commandDisplayLayout } from "../../api/api";
import { setUiPreference, settingsStore } from "../../i18n";
import { COMMAND_FORMATTED_KEY, resetCommandFormattedForTests } from "../../settings/commandLayoutSettings";
import { clearCommandLayoutCache } from "../../lib/commandLayoutCache";
import { CommandBlock } from "./CommandBlock";

vi.mock("../../api/api", async () => (await import("../../test/apiMock")).createApiMock());

// The settings store: `setUiPreference` (backend write) lands in `stored`.
const stored = new Map<string, unknown>();
vi.mock("../../i18n", async (orig) => ({
  ...(await orig<typeof import("../../i18n")>()),
  settingsStore: vi.fn(async () => ({ get: async (key: string) => stored.get(key) })),
  setUiPreference: vi.fn(async (key: string, value: unknown) => {
    stored.set(key, value);
  }),
}));

const CHAIN = "echo a; echo b && rm -f x";
const CHAIN_LINES = [
  { text: "echo a", operator: ";" },
  { text: "echo b", operator: "&&" },
  { text: "rm -f x", operator: null },
];

function renderBlock(command = CHAIN, struck = false) {
  return render(
    <I18nextProvider i18n={testI18n}>
      <CommandBlock command={command} struck={struck} />
    </I18nextProvider>,
  );
}

/** Lets the lookup of the layout (mocked, resolved at once) reach the component. */
async function layoutSettled() {
  await act(async () => {
    await Promise.allSettled(vi.mocked(commandDisplayLayout).mock.results.map((r) => r.value));
    await Promise.resolve();
    await Promise.resolve();
  });
}

/** Lets the read of the stored display choice finish and reach the component. */
async function preferenceSettled() {
  await act(async () => {
    await Promise.allSettled(vi.mocked(settingsStore).mock.results.map((r) => r.value));
    for (let i = 0; i < 5; i++) await Promise.resolve();
  });
}

beforeEach(() => {
  clearCommandLayoutCache();
  stored.clear();
  vi.mocked(settingsStore).mockClear();
  vi.mocked(setUiPreference).mockClear();
  resetCommandFormattedForTests();
  vi.mocked(commandDisplayLayout).mockReset();
  vi.mocked(commandDisplayLayout).mockResolvedValue(null);
});

describe("CommandBlock", () => {
  it("shows one line per command with the operator at the line end", async () => {
    vi.mocked(commandDisplayLayout).mockResolvedValue(CHAIN_LINES);
    renderBlock();
    expect(await screen.findByText("echo a;")).toBeTruthy();
    expect(screen.getByText("echo b &&")).toBeTruthy();
    expect(screen.getByText("rm -f x")).toBeTruthy();
    expect(screen.getAllByText("$", { exact: false })).toHaveLength(1);
  });

  it("asks the backend once per command text", async () => {
    vi.mocked(commandDisplayLayout).mockResolvedValue(CHAIN_LINES);
    const first = renderBlock();
    await screen.findByText("echo a;");
    first.unmount();
    renderBlock();
    await screen.findByText("echo a;");
    expect(commandDisplayLayout).toHaveBeenCalledTimes(1);
  });

  it("toggles to the original line and remembers the choice", async () => {
    vi.mocked(commandDisplayLayout).mockResolvedValue(CHAIN_LINES);
    const first = renderBlock();
    const toggle = await screen.findByRole("button", { name: "Original anzeigen" });
    expect(toggle.getAttribute("aria-pressed")).toBe("true");
    fireEvent.click(toggle);
    expect(await screen.findByText(CHAIN, { exact: false })).toBeTruthy();
    expect(screen.queryByText("echo a;")).toBeNull();
    expect(screen.getByRole("button", { name: "Formatiert anzeigen" }).getAttribute("aria-pressed")).toBe("false");
    expect(setUiPreference).toHaveBeenCalledWith(COMMAND_FORMATTED_KEY, false);
    expect(stored.get(COMMAND_FORMATTED_KEY)).toBe(false);
    first.unmount();
    // A fresh start: nothing in memory, the stored choice is read.
    resetCommandFormattedForTests();
    renderBlock();
    expect(await screen.findByRole("button", { name: "Formatiert anzeigen" })).toBeTruthy();
    expect(screen.queryByText("echo a;")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Formatiert anzeigen" }));
    expect(await screen.findByText("echo a;")).toBeTruthy();
  });

  it("shows the original line without a toggle when the layout is null", async () => {
    renderBlock("cat <<EOF\nx\nEOF");
    await layoutSettled();
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.getByText("cat <<EOF", { exact: false })).toBeTruthy();
  });

  it("shows the original line without a toggle for a single-line layout", async () => {
    vi.mocked(commandDisplayLayout).mockResolvedValue([{ text: "ls", operator: null }]);
    renderBlock("ls");
    await layoutSettled();
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("falls back to the original line when the IPC call fails", async () => {
    vi.mocked(commandDisplayLayout).mockRejectedValue(new Error("boom"));
    renderBlock();
    await layoutSettled();
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.getByText(CHAIN, { exact: false })).toBeTruthy();
  });

  it("strikes through the block when struck", async () => {
    vi.mocked(commandDisplayLayout).mockResolvedValue(CHAIN_LINES);
    renderBlock(CHAIN, true);
    const line = await screen.findByText("echo a;");
    expect(line.closest("code")?.className).toContain("line-through");
  });

  it("copies the original command from the formatted view", async () => {
    vi.mocked(commandDisplayLayout).mockResolvedValue(CHAIN_LINES);
    renderBlock();
    const line = await screen.findByText("echo a;");
    const range = document.createRange();
    range.selectNodeContents(line.closest("code")!);
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(range);
    const setData = vi.fn();
    await act(async () => {
      fireEvent.copy(line, { clipboardData: { setData } });
    });
    expect(setData).toHaveBeenCalledWith("text/plain", CHAIN);
  });

  it("handles a copy fired as soon as the lines are committed, before passive effects", async () => {
    vi.mocked(commandDisplayLayout).mockResolvedValue(CHAIN_LINES);
    const { container } = renderBlock();
    const setData = vi.fn();
    let fired = false;
    const observer = new MutationObserver(() => {
      const code = container.querySelector("code");
      if (fired || !code?.querySelector("[data-line]")) return;
      fired = true;
      const range = document.createRange();
      range.selectNodeContents(code);
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(range);
      fireEvent.copy(code, { clipboardData: { setData } });
    });
    observer.observe(container, { childList: true, subtree: true });
    // Outside `act`, so React commits on its own schedule and the passive
    // effects run after the observer, as in the browser.
    const env = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
    const wasActEnv = env.IS_REACT_ACT_ENVIRONMENT;
    env.IS_REACT_ACT_ENVIRONMENT = false;
    try {
      await vi.waitFor(() => expect(fired).toBe(true));
    } finally {
      env.IS_REACT_ACT_ENVIRONMENT = wasActEnv;
      observer.disconnect();
    }
    expect(fired).toBe(true);
    expect(setData).toHaveBeenCalledWith("text/plain", CHAIN);
  });

  it("leaves a copy to the browser when the card has no layout or shows the original", async () => {
    const copyAll = async (code: HTMLElement) => {
      const r = document.createRange();
      r.selectNodeContents(code);
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(r);
      const setData = vi.fn();
      let notPrevented = true;
      await act(async () => {
        notPrevented = fireEvent.copy(code, { clipboardData: { setData } });
      });
      return { notPrevented, setData };
    };
    vi.mocked(commandDisplayLayout).mockResolvedValue(null);
    const { unmount } = renderBlock("uptime -p");
    await layoutSettled();
    const plain = await copyAll(screen.getByText("uptime -p", { exact: false }).closest("code")!);
    expect(plain.notPrevented).toBe(true);
    expect(plain.setData).not.toHaveBeenCalled();
    unmount();

    vi.mocked(commandDisplayLayout).mockResolvedValue(CHAIN_LINES);
    renderBlock();
    fireEvent.click(await screen.findByRole("button", { name: /original/i }));
    const original = await copyAll(screen.getByText(CHAIN, { exact: false }).closest("code")!);
    expect(original.notPrevented).toBe(true);
    expect(original.setData).not.toHaveBeenCalled();
  });

  it("does not put the prompt on the clipboard", async () => {
    const setData = await copyWith((code) => {
      const r = document.createRange();
      r.selectNodeContents(code);
      return r;
    });
    expect(setData).toHaveBeenCalledWith("text/plain", CHAIN);
  });

  async function copyWith(select: (code: HTMLElement) => Range) {
    vi.mocked(commandDisplayLayout).mockResolvedValue(CHAIN_LINES);
    renderBlock();
    await screen.findByText("echo a;");
    // The stored display choice is read after the first render. Let it settle
    // before selecting, so a late switch of the view cannot replace the nodes
    // the range points into (ADR 0122).
    await preferenceSettled();
    const code = screen.getByText("echo a;").closest("code")!;
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(select(code));
    const setData = vi.fn();
    await act(async () => {
      fireEvent.copy(code, { clipboardData: { setData } });
    });
    return setData;
  }
  const textOf = (code: HTMLElement, i: number) => code.querySelectorAll("[data-line]")[i]!.firstChild!;

  it("copies only the selected part of one line", async () => {
    const setData = await copyWith((code) => {
      const r = document.createRange();
      r.setStart(textOf(code, 0), 0);
      r.setEnd(textOf(code, 0), 4);
      return r;
    });
    expect(setData).toHaveBeenCalledWith("text/plain", "echo");
  });

  it("copies the selected lines from the original, including the operator between", async () => {
    const setData = await copyWith((code) => {
      const r = document.createRange();
      r.setStart(textOf(code, 0), 5);
      r.setEnd(textOf(code, 1), "echo b &&".length);
      return r;
    });
    expect(setData).toHaveBeenCalledWith("text/plain", "a; echo b &&");
  });

  it("does not add later commands when only the first line is selected", async () => {
    const setData = await copyWith((code) => {
      const r = document.createRange();
      r.selectNodeContents(textOf(code, 0));
      return r;
    });
    expect(setData).toHaveBeenCalledWith("text/plain", "echo a;");
  });

  it("copies the lines from a selection that starts before the block", async () => {
    const setData = await copyWith((code) => {
      const r = document.createRange();
      r.setStartBefore(code);
      r.setEnd(textOf(code, 1), 4);
      return r;
    });
    expect(setData).toHaveBeenCalledWith("text/plain", "echo a; echo");
  });

  it("keeps the text outside the block when the selection crosses its boundary", async () => {
    vi.mocked(commandDisplayLayout).mockResolvedValue(CHAIN_LINES);
    const { container } = render(
      <div>
        <p id="head">Header text</p>
        <CommandBlock command={CHAIN} struck={false} />
        <p id="foot">Footer text</p>
      </div>,
    );
    const code = (await screen.findByText("echo a;")).closest("code")!;
    const head = container.querySelector("#head")!.firstChild!;
    const foot = container.querySelector("#foot")!.firstChild!;
    const copyRange = async (r: Range) => {
      window.getSelection()!.removeAllRanges();
      window.getSelection()!.addRange(r);
      const setData = vi.fn();
      await act(async () => {
        fireEvent.copy(code, { clipboardData: { setData } });
      });
      return setData;
    };
    const fromHeader = document.createRange();
    fromHeader.setStart(head, 7);
    fromHeader.setEnd(textOf(code, 1), 4);
    expect(await copyRange(fromHeader)).toHaveBeenCalledWith("text/plain", "text\necho a; echo");
    const toFooter = document.createRange();
    toFooter.setStart(textOf(code, 1), 5);
    toFooter.setEnd(foot, 6);
    expect(await copyRange(toFooter)).toHaveBeenCalledWith("text/plain", "b && rm -f x\nFooter");
  });

  it("copies the original of every block in a selection across two blocks, outside text as rendered", async () => {
    vi.mocked(commandDisplayLayout).mockResolvedValue(CHAIN_LINES);
    const { container } = render(
      <div>
        <p id="head">
          Header <span hidden>Hidden reason</span>text
        </p>
        <CommandBlock command={CHAIN} struck={false} />
        <p id="mid">Middle</p>
        <CommandBlock command={CHAIN} struck={false} />
        <p id="foot">Footer</p>
      </div>,
    );
    await waitFor(() => expect(screen.getAllByText("echo a;")).toHaveLength(2));
    const codes = Array.from(container.querySelectorAll("code"));
    const setData = vi.fn();
    const range = document.createRange();
    range.setStart(container.querySelector("#head")!.firstChild!, 0);
    range.setEnd(container.querySelector("#foot")!.firstChild!, 6);
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(range);
    await act(async () => {
      fireEvent.copy(codes[0]!, { clipboardData: { setData } });
    });
    expect(setData).toHaveBeenCalledWith(
      "text/plain",
      `Header text\n${CHAIN}\nMiddle\n${CHAIN}\nFooter`,
    );
  });
  it.each([
    ["formatted card first", true],
    ["card without a layout first", false],
  ])("copies the original and the plain command without a prompt across mixed cards (%s)", async (_name, formattedFirst) => {
    vi.mocked(commandDisplayLayout).mockImplementation(async (c: string) => (c === CHAIN ? CHAIN_LINES : null));
    // jsdom has no Tailwind: give `select-none` its rule so the prompt is unselectable.
    const style = document.createElement("style");
    style.textContent = ".select-none { user-select: none; -webkit-user-select: none; }";
    document.head.appendChild(style);
    const cards = formattedFirst ? [CHAIN, "uptime -p"] : ["uptime -p", CHAIN];
    const { container } = render(
      <div>
        {cards.map((c) => (
          <CommandBlock key={c} command={c} struck={false} />
        ))}
      </div>,
    );
    expect(await screen.findByText("echo a;")).toBeInTheDocument();
    const range = document.createRange();
    range.selectNodeContents(container.firstElementChild!);
    window.getSelection()!.removeAllRanges();
    window.getSelection()!.addRange(range);
    const setData = vi.fn();
    let notPrevented = true;
    await act(async () => {
      notPrevented = fireEvent.copy(container.querySelector("code")!, { clipboardData: { setData } });
    });
    expect(notPrevented).toBe(false);
    style.remove();
    expect(setData).toHaveBeenCalledWith("text/plain", `${cards[0]}\n${cards[1]}`);
  });
});
