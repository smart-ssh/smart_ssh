// Issue #2020: switching session tabs or returning from the background must
// neither re-open the terminal nor dispose the xterm instance. Real `App`,
// `useSessionTabs` and `TerminalView`; only xterm, the backend and the heavy
// session chrome are replaced.
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "./testI18n";

const h = vi.hoisted(() => ({ disposed: 0 }));
vi.stubGlobal(
  "ResizeObserver",
  class {
    observe() {}
    disconnect() {}
  },
);
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    options = { theme: undefined };
    cols = 80;
    rows = 24;
    loadAddon() {}
    attachCustomKeyEventHandler() {}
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
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));

vi.mock("./api/api", async () =>
  (await import("./test/apiMock")).createApiMock({
    listAiProviders: vi.fn(() => Promise.resolve([])),
    listServers: vi.fn(() => Promise.resolve([])),
    listUnusableServers: vi.fn(() => Promise.resolve([])),
    listGroups: vi.fn(() => Promise.resolve([])),
    listChatSessions: vi.fn(() => Promise.resolve([])),
    listSessions: vi.fn(() => Promise.resolve([])),
    openTerminal: vi.fn(() => Promise.resolve({ missingDirectory: null })),
    terminalInput: vi.fn(() => Promise.resolve()),
    terminalResize: vi.fn(() => Promise.resolve()),
  }),
);
vi.mock("./api/events", async () => {
  const actual = await vi.importActual<Record<string, unknown>>("./api/events");
  return Object.fromEntries(
    Object.keys(actual).map((name) => [
      name,
      name === "base64ToBytes" ? actual[name] : vi.fn(() => Promise.resolve(() => {})),
    ]),
  );
});
vi.mock("./lib/firstRunNotice", () => ({
  loadFirstRunNoticeAcknowledged: vi.fn(() => Promise.resolve(true)),
  saveFirstRunNoticeAcknowledged: vi.fn(() => Promise.resolve()),
}));
vi.mock("./lib/startDirectory", () => ({ notifyMissingStartDirectory: () => {} }));
vi.mock("./components/AppHeader", () => ({
  AppHeader: ({ children }: { children: React.ReactNode }) => <header>{children}</header>,
}));
vi.mock("./components/SessionView", async () => {
  const { TerminalView } = await import("./components/TerminalView");
  return {
    SessionView: ({ sessionId }: { sessionId: string }) => <TerminalView sessionId={sessionId} />,
  };
});
vi.mock("./components/SettingsScreen", () => ({ SettingsScreen: () => null }));
vi.mock("./components/NoteSuggestionToast", () => ({ NoteSuggestionToast: () => null }));
vi.mock("./components/NoteShrinkSuggestionToast", () => ({
  NoteShrinkSuggestionToast: () => null,
}));

import App from "./App";
import { listSessions, openTerminal } from "./api/api";

const A = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const B = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const summary = (sessionId: string, serverName: string, status = "connected") =>
  ({
    sessionId,
    serverId: serverName,
    serverName,
    status,
    hasPendingAction: false,
    mcp: null,
  }) as Awaited<ReturnType<typeof listSessions>>[number];

function renderApp() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <App />
    </I18nextProvider>,
  );
}

describe("terminal survives tab switches and background returns (#2020)", () => {
  beforeEach(() => {
    h.disposed = 0;
    vi.mocked(openTerminal).mockClear();
    vi.mocked(listSessions).mockReset();
  });

  it("switching to B and back to A opens each terminal once and never disposes", async () => {
    vi.mocked(listSessions).mockResolvedValue([summary(A, "alpha"), summary(B, "bravo")]);
    renderApp();
    await waitFor(() => expect(openTerminal).toHaveBeenCalledTimes(2));
    const tabB = await screen.findByRole("button", { name: /^bravo/ });
    const tabA = screen.getByRole("button", { name: /^alpha/ });
    fireEvent.click(tabB);
    await waitFor(() => expect(tabB).toHaveAttribute("aria-current", "page"));
    fireEvent.click(tabA);
    await waitFor(() => expect(tabA).toHaveAttribute("aria-current", "page"));
    expect(openTerminal).toHaveBeenCalledTimes(2);
    expect(vi.mocked(openTerminal).mock.calls.map((c) => c[0]).sort()).toEqual([A, B]);
    expect(h.disposed).toBe(0);
  });

  it("returning from the background with a changed status keeps the terminal", async () => {
    vi.mocked(listSessions).mockResolvedValue([summary(A, "alpha")]);
    renderApp();
    await waitFor(() => expect(openTerminal).toHaveBeenCalledTimes(1));
    vi.mocked(listSessions).mockClear();
    vi.mocked(listSessions).mockResolvedValue([summary(A, "alpha", "reconnecting")]);
    act(() => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await waitFor(() => expect(listSessions).toHaveBeenCalledTimes(1));
    await act(async () => {});
    expect(openTerminal).toHaveBeenCalledTimes(1);
    expect(h.disposed).toBe(0);
  });
});
