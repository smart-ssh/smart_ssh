// Issue #2238, Spec 0017 §4a / Spec 0113 §4: a session without AI shows only
// terminal and files. The real `TerminalView` runs (xterm replaced), so
// `open_terminal` counts the actual mounts.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionCapabilitiesDto } from "../api/types";
import type { TranslationKey } from "../i18nTypes";
import { saveAiSshSplitWidthPx, loadAiSshSplitWidthPx } from "../settings/layoutSettings";
import { setNarrow, setWide } from "../test/matchMedia";
import { testI18n } from "../testI18n";
import { SessionView } from "./SessionView";

vi.stubGlobal(
  "ResizeObserver",
  class {
    observe() {}
    unobserve() {}
    disconnect() {}
  },
);
vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    options = {};
    cols = 80;
    rows = 24;
    loadAddon() {}
    open() {}
    onData() {
      return { dispose() {} };
    }
    writeln() {}
    write() {}
    focus() {}
    dispose() {}
  },
}));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));
vi.mock("../lib/startDirectory", () => ({ notifyMissingStartDirectory: () => {} }));
vi.mock("./ChatPanel", () => ({
  ChatPanel: ({ readOnlyHint, provider }: { readOnlyHint?: string; provider?: { model: string } | null }) => (
    <div data-testid="chat-panel-stub">{readOnlyHint ?? `chat-panel-stub ${provider?.model ?? "no model"}`}</div>
  ),
}));
vi.mock("./FileBrowserPanel", () => ({ FileBrowserPanel: () => <div>file-browser-stub</div> }));
vi.mock("../api/events", () => ({
  base64ToBytes: () => new Uint8Array(),
  onTerminalOutput: () => Promise.resolve(() => {}),
  onConnectionStatusChanged: () => Promise.resolve(() => {}),
  onAutoReconnectChanged: () => Promise.resolve(() => {}),
  onSessionCapabilitiesChanged: () => Promise.resolve(() => {}),
  onElevationAutoDisabled: () => Promise.resolve(() => {}),
  onElevationRevokedByProfile: () => Promise.resolve(() => {}),
}));

const api = vi.hoisted(() => ({
  getSessionAiProvider: vi.fn(),
  sessionCapabilities: vi.fn(),
  openTerminal: vi.fn(),
}));
vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    getServer: () => Promise.reject(new Error("no server")) as never,
    listGroups: () => Promise.resolve([]) as never,
    getSessionAiProvider: (...a: unknown[]) => api.getSessionAiProvider(...a) as never,
    sessionCapabilities: (...a: unknown[]) => api.sessionCapabilities(...a) as never,
    openTerminal: (...a: unknown[]) => api.openTerminal(...a) as never,
    terminalInput: () => Promise.resolve(),
    terminalResize: () => Promise.resolve(),
  }),
);
vi.mock("../settings/layoutSettings", () => ({
  loadAiSshSplitWidthPx: vi.fn(),
  saveAiSshSplitWidthPx: vi.fn(() => Promise.resolve()),
}));

const t = (key: TranslationKey) => testI18n.t(key);
const caps = (over: Partial<SessionCapabilitiesDto> = {}): SessionCapabilitiesDto => ({
  shell: "unknown",
  exec: true,
  sftp: true,
  sftpViaExec: false,
  fileTransferOnly: false,
  ...over,
});

function renderView(mcp: { clientName: string } | null = null) {
  return render(
    <I18nextProvider i18n={testI18n}>
      <SessionView
        sessionId="s1"
        serverName="srv"
        serverId="srv-1"
        onRequestClose={vi.fn()}
        onActionSettled={vi.fn()}
        isActiveTab={true}
        mcp={mcp}
      />
    </I18nextProvider>,
  );
}

const paneSwitch = () => screen.findByRole("group", { name: t("session.paneSwitch") });
const terminalPane = () => rightPanel().children[0] as HTMLElement;
const rightPanel = () => screen.getByText("file-browser-stub").parentElement!.parentElement as HTMLElement;
const tabNames = () => screen.getAllByRole("tab").map((x) => x.textContent);
const selected = (name: string) =>
  expect(screen.getByRole("tab", { name })).toHaveAttribute("aria-selected", "true");

beforeEach(() => {
  vi.clearAllMocks();
  api.getSessionAiProvider.mockResolvedValue(null);
  api.sessionCapabilities.mockResolvedValue(caps());
  api.openTerminal.mockResolvedValue(null);
  vi.mocked(loadAiSshSplitWidthPx).mockResolvedValue(500);
});
afterEach(() => {
  setWide();
});

describe("SessionView without AI, wide layout", () => {
  it("has no chat, split handle or AI segment, and the right panel has no fixed width", async () => {
    renderView();
    const group = await paneSwitch();
    await screen.findByText("file-browser-stub");
    expect(screen.queryByTestId("chat-panel-stub")).toBeNull();
    expect(screen.queryByRole("separator")).toBeNull();
    expect(within(group).queryByText(t("session.aiTab"))).toBeNull();
    expect(rightPanel().style.width).toBe("");
    expect(rightPanel()).toHaveClass("flex-1");
    expect(saveAiSshSplitWidthPx).not.toHaveBeenCalled();
  });

  it("keeps terminal and files mounted across switches and opens one shell", async () => {
    renderView();
    const group = await paneSwitch();
    const host = await screen.findByTestId("terminal-surface");
    fireEvent.click(within(group).getByRole("button", { name: t("session.filesTab") }));
    expect(terminalPane()).toHaveClass("hidden");
    expect(screen.getByTestId("terminal-surface")).toBe(host);
    fireEvent.click(within(group).getByRole("button", { name: t("session.terminalTab") }));
    expect(terminalPane()).not.toHaveClass("hidden");
    expect(screen.getByText("file-browser-stub")).toBeInTheDocument();
    expect(screen.getByTestId("terminal-surface")).toBe(host);
    expect(api.openTerminal).toHaveBeenCalledTimes(1);
  });

  it("shows the no-shell panel", async () => {
    api.sessionCapabilities.mockResolvedValue(caps({ shell: "unavailable" }));
    renderView();
    const panel = await screen.findByTestId("session-capability-noShell");
    expect(panel).toBeInTheDocument();
    expect(screen.queryByTestId("chat-panel-stub")).toBeNull();
    expect(api.openTerminal).not.toHaveBeenCalled();
  });

  it("shows the no-SFTP panel", async () => {
    api.sessionCapabilities.mockResolvedValue(caps({ sftp: false }));
    renderView();
    expect(await screen.findByTestId("session-capability-noSftp")).toBeInTheDocument();
    expect(screen.queryByText("file-browser-stub")).toBeNull();
    expect(screen.queryByTestId("chat-panel-stub")).toBeNull();
  });
});

describe("SessionView while the provider answer is pending", () => {
  it.each([
    ["wide", null],
    ["narrow", null],
    ["wide", { displayName: "Claude", model: "claude" }],
  ])("%s: renders no chat, then mounts the terminal once (answer %o)", async (layout, answer) => {
    if (layout === "narrow") setNarrow();
    let resolve!: (p: unknown) => void;
    api.getSessionAiProvider.mockImplementation(() => new Promise((r) => (resolve = r)));
    renderView();
    // Capabilities are in; only the provider answer is missing.
    await act(async () => {});
    expect(api.sessionCapabilities).toHaveBeenCalled();
    expect(screen.queryByTestId("chat-panel-stub")).toBeNull();
    expect(screen.queryByText(t("session.aiTab"))).toBeNull();
    expect(screen.queryByText(t("errors.AI_NO_ACTIVE_PROVIDER"))).toBeNull();
    expect(screen.queryByRole("separator")).toBeNull();
    expect(screen.queryByRole("group", { name: t("session.paneSwitch") })).toBeNull();
    expect(screen.queryAllByRole("tab")).toHaveLength(0);
    expect(screen.queryByTestId("terminal-surface")).toBeNull();
    expect(api.openTerminal).not.toHaveBeenCalled();
    await act(async () => resolve(answer));
    await screen.findByTestId("terminal-surface");
    expect(screen.queryByTestId("chat-panel-stub") !== null).toBe(answer !== null);
    expect(api.openTerminal).toHaveBeenCalledTimes(1);
  });
});

describe("SessionView with AI", () => {
  it("keeps chat, separator, AI segment and the stored split width", async () => {
    api.getSessionAiProvider.mockResolvedValue({ displayName: "Claude", model: "claude" });
    renderView();
    const group = await paneSwitch();
    await screen.findByText("file-browser-stub");
    expect(screen.getByTestId("chat-panel-stub")).toHaveTextContent("chat-panel-stub claude");
    expect(screen.getByRole("separator")).toBeInTheDocument();
    expect(within(group).getByText(t("session.aiTab"))).toBeInTheDocument();
    await waitFor(() => expect(rightPanel().style.width).toBe("500px"));
  });
});

describe("SessionView without AI, narrow layout", () => {
  beforeEach(() => setNarrow());

  it("has the tabs Terminal and Files and starts on Terminal", async () => {
    renderView();
    await screen.findByText("file-browser-stub");
    expect(tabNames()).toEqual([t("session.terminalTab"), t("session.filesTab")]);
    selected(t("session.terminalTab"));
    expect(screen.queryByTestId("chat-panel-stub")).toBeNull();
    expect(terminalPane()).not.toHaveClass("hidden");
    fireEvent.click(screen.getByRole("tab", { name: t("session.filesTab") }));
    selected(t("session.filesTab"));
    expect(terminalPane()).toHaveClass("hidden");
    expect(api.openTerminal).toHaveBeenCalledTimes(1);
  });

  it("starts on Files without a shell", async () => {
    api.sessionCapabilities.mockResolvedValue(caps({ shell: "unavailable" }));
    renderView();
    await screen.findByText("file-browser-stub");
    await waitFor(() => selected(t("session.filesTab")));
    expect(tabNames()).toEqual([t("session.terminalTab"), t("session.filesTab")]);
  });

  it("follows the wide Terminal/Files choice until a tab is picked", async () => {
    setWide();
    renderView();
    const group = await paneSwitch();
    fireEvent.click(within(group).getByRole("button", { name: t("session.filesTab") }));
    act(() => setNarrow());
    selected(t("session.filesTab"));
  });
});

describe("SessionView MCP session without an active provider", () => {
  it("shows the read-only chat as before and never asks for the provider", async () => {
    renderView({ clientName: "client" });
    expect(screen.getByTestId("chat-panel-stub")).toHaveTextContent(t("sessionTabs.mcp.readOnlyHint"));
    expect(screen.queryByRole("group", { name: t("session.paneSwitch") })).toBeNull();
    await act(async () => {});
    expect(api.getSessionAiProvider).not.toHaveBeenCalled();
  });
});
