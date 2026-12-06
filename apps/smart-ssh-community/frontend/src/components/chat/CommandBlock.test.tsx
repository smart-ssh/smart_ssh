// Issue #1663 (Spec 0118): the action card's command block.
import { act, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../../testI18n";
import { commandDisplayLayout } from "../../api/api";
import { COMMAND_FORMATTED_KEY } from "../../lib/commandLayoutPreference";
import { clearCommandLayoutCache } from "../../lib/commandLayoutCache";
import { CommandBlock } from "./CommandBlock";

vi.mock("../../api/api", async () => (await import("../../test/apiMock")).createApiMock());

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

beforeEach(() => {
  clearCommandLayoutCache();
  window.localStorage.clear();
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
    expect(window.localStorage.getItem(COMMAND_FORMATTED_KEY)).toBe("false");
    first.unmount();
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
});
