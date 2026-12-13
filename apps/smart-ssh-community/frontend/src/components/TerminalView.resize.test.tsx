// Issue #2020: hiding the terminal (inactive tab, minimized window) must not
// send a window-change; only a real cols/rows change does.
import { act, render, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";

const h = vi.hoisted(() => ({
  observers: [] as (() => void)[],
  next: { cols: 80, rows: 24 },
  disposed: 0,
}));
vi.stubGlobal(
  "ResizeObserver",
  class {
    constructor(cb: () => void) {
      h.observers.push(cb);
    }
    observe() {}
    disconnect() {}
  },
);
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    options = { theme: undefined };
    cols = 80;
    rows = 24;
    loadAddon(addon: { term?: unknown }) {
      addon.term = this;
    }
    open() {}
    onData() {
      return { dispose() {} };
    }
    writeln() {}
    write() {}
    dispose() {
      h.disposed++;
    }
  },
}));
vi.mock("@xterm/addon-fit", () => ({
  FitAddon: class {
    term?: { cols: number; rows: number };
    fit() {
      if (this.term) Object.assign(this.term, h.next);
    }
  },
}));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));
vi.mock("../api/events", () => ({
  base64ToBytes: () => new Uint8Array(),
  onTerminalOutput: () => Promise.resolve(() => {}),
}));
const openTerminal = vi.fn(() => Promise.resolve(null));
const terminalResize = vi.fn((..._a: unknown[]) => Promise.resolve());
vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    openTerminal: (...a: unknown[]) => openTerminal(...(a as [])) as never,
    terminalInput: () => Promise.resolve(),
    terminalResize: (...a: unknown[]) => terminalResize(...a) as never,
  }),
);
vi.mock("../lib/startDirectory", () => ({
  notifyMissingStartDirectory: () => {},
}));

import { TerminalView } from "./TerminalView";

function setSize(el: Element, w: number, hgt: number) {
  Object.defineProperty(el, "clientWidth", { configurable: true, value: w });
  Object.defineProperty(el, "clientHeight", { configurable: true, value: hgt });
}

async function mount() {
  const view = render(
    <I18nextProvider i18n={testI18n}>
      <TerminalView sessionId="s1" />
    </I18nextProvider>,
  );
  const container = view.container.querySelector("div div div") as HTMLElement;
  const host = Array.from(view.container.querySelectorAll("div")).find(
    (d) => d.clientWidth === 0 && d.children.length === 0,
  ) as HTMLElement;
  const el = host ?? container;
  setSize(el, 800, 480);
  // Initial size report after open_terminal.
  await waitFor(() => expect(terminalResize).toHaveBeenCalledTimes(1));
  terminalResize.mockClear();
  const fire = () => act(() => h.observers[h.observers.length - 1]());
  return { view, el, fire };
}

describe("TerminalView resize reporting (#2020)", () => {
  beforeEach(() => {
    terminalResize.mockClear();
    openTerminal.mockClear();
    h.observers.length = 0;
    h.next = { cols: 80, rows: 24 };
    h.disposed = 0;
  });

  it("hide and show with unchanged size sends nothing", async () => {
    const { el, fire } = await mount();
    setSize(el, 0, 0);
    h.next = { cols: 2, rows: 1 }; // what a fit on a hidden box would yield
    fire();
    setSize(el, 800, 480);
    h.next = { cols: 80, rows: 24 };
    fire();
    expect(terminalResize).not.toHaveBeenCalled();
  });

  it("zero width or height sends nothing", async () => {
    const { el, fire } = await mount();
    h.next = { cols: 1, rows: 1 };
    setSize(el, 0, 480);
    fire();
    setSize(el, 800, 0);
    fire();
    expect(terminalResize).not.toHaveBeenCalled();
  });

  it("a real size change while visible sends exactly one resize", async () => {
    const { fire } = await mount();
    h.next = { cols: 100, rows: 30 };
    fire();
    fire();
    expect(terminalResize).toHaveBeenCalledTimes(1);
    expect(terminalResize).toHaveBeenCalledWith("s1", 100, 30);
  });

  it("visibilitychange does not re-open or dispose the terminal", async () => {
    const { fire } = await mount();
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    fire();
    expect(openTerminal).toHaveBeenCalledTimes(1);
    expect(h.disposed).toBe(0);
  });
});
