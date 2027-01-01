// Issue #565: the terminal opens exactly one new shell after any reconnect.
import { act, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";

vi.stubGlobal(
  "ResizeObserver",
  class {
    observe() {}
    disconnect() {}
  },
);
const writeln = vi.fn();
type EndedEvent = { sessionId: string; terminalId: string };
const ended = vi.hoisted(() => ({ listener: undefined as ((e: EndedEvent) => void) | undefined }));
const terms = vi.hoisted(
  () => [] as { themeWrites: unknown[]; keyHandler?: (e: { key: string }) => boolean }[],
);
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    themeWrites: unknown[] = [];
    options: { theme: unknown };
    constructor(opts: { theme?: unknown }) {
      const writes = this.themeWrites;
      let current = opts.theme;
      this.options = {
        get theme() {
          return current;
        },
        set theme(v: unknown) {
          current = v;
          writes.push(v);
        },
      };
      terms.push(this);
    }
    cols = 80;
    rows = 24;
    loadAddon() {}
    keyHandler?: (e: { key: string }) => boolean;
    attachCustomKeyEventHandler(handler: (e: { key: string }) => boolean) {
      this.keyHandler = handler;
    }
    open() {}
    onData() {
      return { dispose() {} };
    }
    writeln = writeln;
    write() {}
    reset() {}
    focus() {}
    dispose() {}
  },
}));
vi.mock("@xterm/addon-fit", () => ({
  FitAddon: class {
    fit() {}
  },
}));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));
vi.mock("../api/events", () => ({
  base64ToBytes: () => new Uint8Array(),
  onTerminalOutput: () => Promise.resolve(() => {}),
  onTerminalEnded: (cb: (e: EndedEvent) => void) => {
    ended.listener = cb;
    return Promise.resolve(() => {});
  },
}));
const openTerminal = vi.fn((..._a: unknown[]) => Promise.resolve(null));
const closeTerminal = vi.fn((..._a: unknown[]) => Promise.resolve());
const closeAllTerminals = vi.fn((..._a: unknown[]) => Promise.resolve());
vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    openTerminal: (...a: unknown[]) => openTerminal(...a) as never,
    closeTerminal: (...a: unknown[]) => closeTerminal(...a),
    closeAllTerminals: (...a: unknown[]) => closeAllTerminals(...a),
    terminalInput: () => Promise.resolve(),
    terminalResize: () => Promise.resolve(),
  }),
);
vi.mock("../lib/startDirectory", () => ({
  notifyMissingStartDirectory: () => {},
}));

import { TerminalView, type TerminalLink } from "./TerminalView";

const ui = (link: TerminalLink) => (
  <I18nextProvider i18n={testI18n}>
    <TerminalView sessionId="s1" link={link} />
  </I18nextProvider>
);

/** Lets the pending promises of the view run. */
const flush = () => act(() => new Promise<void>((r) => setTimeout(r, 0)));

async function run(links: TerminalLink[]) {
  const view = render(ui(links[0]));
  await flush();
  for (const l of links.slice(1)) {
    view.rerender(ui(l));
    await flush();
  }
  view.unmount();
}

const openedIds = () => openTerminal.mock.calls.map((c) => c[1] as string);

describe("TerminalView reconnect", () => {
  beforeEach(() => {
    writeln.mockClear();
    openTerminal.mockClear();
  });

  it("live → reconnecting → live starts one new shell", async () => {
    await run(["live", "reconnecting", "live"]);
    expect(openTerminal).toHaveBeenCalledTimes(2); // initial + new
    expect(new Set(openedIds()).size).toBe(2);
    expect(writeln).toHaveBeenCalledTimes(2); // loss notice + separator
  });

  it("live → lost → reconnecting → live starts one new shell", async () => {
    await run(["live", "lost", "reconnecting", "live"]);
    expect(openTerminal).toHaveBeenCalledTimes(2);
  });

  it("live → live starts none", async () => {
    await run(["live", "live"]);
    expect(openTerminal).toHaveBeenCalledTimes(1);
    expect(writeln).not.toHaveBeenCalled();
  });
});

describe("TerminalView terminal ids (issue #2241)", () => {
  beforeEach(() => {
    openTerminal.mockClear();
    closeTerminal.mockClear();
    closeAllTerminals.mockClear();
  });

  const end = (terminalId: string) =>
    act(async () => ended.listener!({ sessionId: "s1", terminalId }));

  it("ends leftover shells before it opens its own, and closes it on unmount", async () => {
    let release!: () => void;
    closeAllTerminals.mockImplementationOnce(
      () => new Promise<void>((resolve) => (release = resolve)),
    );
    const view = render(ui("live"));
    await flush();
    expect(closeAllTerminals).toHaveBeenCalledWith("s1");
    expect(openTerminal).not.toHaveBeenCalled();
    await act(async () => release());
    await flush();
    expect(openTerminal).toHaveBeenCalledTimes(1);
    view.unmount();
    expect(closeTerminal).toHaveBeenCalledWith("s1", openedIds()[0]);
  });

  it("shows “Terminal closed”; “New terminal” opens one with a new id", async () => {
    const view = render(ui("live"));
    await flush();
    expect(view.queryByText("Terminal geschlossen")).toBeNull();

    await end("some-other-terminal");
    expect(view.queryByText("Terminal geschlossen")).toBeNull();
    await end(openedIds()[0]);
    expect(view.getByText("Terminal geschlossen")).toBeTruthy();

    fireEvent.click(view.getByRole("button", { name: "Neues Terminal" }));
    await flush();
    expect(view.queryByText("Terminal geschlossen")).toBeNull();
    expect(openedIds()).toHaveLength(2);
    expect(openedIds()[1]).not.toBe(openedIds()[0]);
    view.unmount();
  });

  it("offers “New terminal” again when the server refuses the shell", async () => {
    const view = render(ui("live"));
    await flush();
    await end(openedIds()[0]);
    openTerminal.mockImplementationOnce(() => Promise.reject(new Error("session limit")));

    fireEvent.click(view.getByRole("button", { name: "Neues Terminal" }));
    await flush();
    fireEvent.click(view.getByRole("button", { name: "Neues Terminal" }));
    await flush();

    expect(openedIds()).toHaveLength(3);
    expect(view.queryByText("Terminal geschlossen")).toBeNull();
    view.unmount();
  });

  it("lets Tab through only while the terminal is ended", async () => {
    const view = render(ui("live"));
    await flush();
    const handler = terms.at(-1)?.keyHandler;
    expect(handler?.({ key: "Tab" })).toBe(true);

    await act(async () => ended.listener?.({ sessionId: "s1", terminalId: openedIds()[0] }));

    expect(handler?.({ key: "Tab" })).toBe(false);
    expect(handler?.({ key: "a" })).toBe(true);
    view.unmount();
  });

  it("closes a shell that opens only after the view is gone", async () => {
    let release!: () => void;
    openTerminal.mockImplementationOnce(
      () => new Promise((resolve) => (release = () => resolve(null))),
    );
    const view = render(ui("live"));
    await flush();
    view.unmount();
    closeTerminal.mockClear();
    await act(async () => release());
    await flush();
    expect(closeTerminal).toHaveBeenCalledWith("s1", openedIds()[0]);
  });

  it("drops “Terminal closed” when the connection is lost, so R reconnects", async () => {
    const view = render(ui("live"));
    await flush();
    await end(openedIds()[0]);
    expect(view.getByText("Terminal geschlossen")).toBeTruthy();
    view.rerender(ui("lost"));
    expect(view.queryByText("Terminal geschlossen")).toBeNull();
    view.unmount();
  });

  it("keeps the lost-connection behaviour instead of “Terminal closed”", async () => {
    const view = render(ui("live"));
    await flush();
    view.rerender(ui("lost"));
    await end(openedIds()[0]);
    expect(view.queryByText("Terminal geschlossen")).toBeNull();
    view.unmount();
  });
});

describe("TerminalView live theme switching", () => {
  const style = document.createElement("style");
  style.textContent = `
    :root { --term-bg: #111111; }
    [data-theme="light"] { --term-bg: #fafafa; }
    [data-theme="dark"] { --term-bg: #111111; }`;

  beforeEach(() => {
    document.head.appendChild(style);
    document.documentElement.setAttribute("data-theme", "dark");
    terms.length = 0;
  });
  afterEach(() => {
    style.remove();
    document.documentElement.removeAttribute("data-theme");
  });

  const bg = (t: { themeWrites: unknown[] }) =>
    (t as unknown as { options: { theme: { background: string } } }).options
      .theme.background;

  function mount() {
    return render(
      <I18nextProvider i18n={testI18n}>
        <TerminalView sessionId="s1" />
      </I18nextProvider>,
    );
  }

  it("dark → light → dark updates the xterm theme each time", async () => {
    const view = mount();
    const term = terms[0];
    expect(bg(term)).toBe("#111111");
    document.documentElement.setAttribute("data-theme", "light");
    await waitFor(() => expect(bg(term)).toBe("#fafafa"));
    document.documentElement.setAttribute("data-theme", "dark");
    await waitFor(() => expect(bg(term)).toBe("#111111"));
    expect(term.themeWrites.length).toBeGreaterThanOrEqual(2);
    view.unmount();
  });

  it("stops observing after unmount", async () => {
    const view = mount();
    const term = terms[0];
    view.unmount();
    document.documentElement.setAttribute("data-theme", "light");
    // Flush pending mutation records: a live observer would have fired by now.
    await new Promise<void>((r) => queueMicrotask(r));
    await Promise.resolve();
    expect(term.themeWrites).toHaveLength(0);
  });
});
