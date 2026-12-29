// Issue #1668: "No shell available" and "File transfer not available" panels.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionCapabilitiesChangedPayload, SessionCapabilitiesDto } from "../api/types";
import { testI18n } from "../testI18n";
import { setNarrow, setWide } from "../test/matchMedia";
import { SessionView } from "./SessionView";

// The stubs stand in for the components that would call `open_terminal` /
// `sftp_list`; a stub that is not rendered is a call that is never made.
const terminalMounted = vi.hoisted(() => vi.fn());
const filesMounted = vi.hoisted(() => vi.fn());
vi.mock("./ChatPanel", () => ({ ChatPanel: () => <div>chat-stub</div> }));
vi.mock("./TerminalView", () => ({
  TerminalView: () => {
    terminalMounted();
    return <div>terminal-stub</div>;
  },
}));
vi.mock("./FileBrowserPanel", () => ({
  FileBrowserPanel: () => {
    filesMounted();
    return <div>file-browser-stub</div>;
  },
}));

const handlers = vi.hoisted(() => ({ capabilities: null as ((p: SessionCapabilitiesChangedPayload) => void) | null }));
vi.mock("../api/events", () => ({
  onConnectionStatusChanged: vi.fn(() => Promise.resolve(() => {})),
  onAutoReconnectChanged: vi.fn(() => Promise.resolve(() => {})),
  onElevationAutoDisabled: vi.fn(() => Promise.resolve(() => {})),
  onElevationRevokedByProfile: vi.fn(() => Promise.resolve(() => {})),
  onSessionCapabilitiesChanged: vi.fn((h: (p: SessionCapabilitiesChangedPayload) => void) => {
    handlers.capabilities = h;
    return Promise.resolve(() => {});
  }),
}));

const api = vi.hoisted(() => ({ sessionCapabilities: vi.fn(), openTerminal: vi.fn(), sftpList: vi.fn() }));
vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    getServer: () => Promise.reject(new Error("no server")) as never,
    listGroups: () => Promise.resolve([]) as never,
    sessionCapabilities: (...a: unknown[]) => api.sessionCapabilities(...a) as never,
    openTerminal: (...a: unknown[]) => api.openTerminal(...a) as never,
    sftpList: (...a: unknown[]) => api.sftpList(...a) as never,
  }),
);
vi.mock("../settings/layoutSettings", () => ({
  loadAiSshSplitWidthPx: vi.fn(() => Promise.resolve(null)),
  saveAiSshSplitWidthPx: vi.fn(() => Promise.resolve()),
}));
vi.stubGlobal(
  "ResizeObserver",
  class {
    observe() {}
    unobserve() {}
    disconnect() {}
  },
);

const caps = (over: Partial<SessionCapabilitiesDto>): SessionCapabilitiesDto => ({
  shell: "unknown",
  exec: true,
  sftp: true,
  sftpViaExec: false,
  fileTransferOnly: false,
  ...over,
});

function renderView() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <SessionView
        sessionId="s1"
        serverName="srv"
        serverId="srv-1"
        onRequestClose={vi.fn()}
        onActionSettled={vi.fn()}
        isActiveTab={true}
      />
    </I18nextProvider>,
  );
}

const NO_SHELL_TITLE = () => testI18n.t("session.noShell.title");
const NO_SFTP_TITLE = () => testI18n.t("session.noSftp.title");

/** Wide layout: the segment toggle of the header. */
function toggle(name: "Terminal" | "Dateien") {
  return within(screen.getByRole("group", { name: "Bereichsumschalter" })).getByRole("button", { name });
}

beforeEach(() => {
  setWide();
  terminalMounted.mockClear();
  filesMounted.mockClear();
  api.sessionCapabilities.mockReset();
  api.openTerminal.mockReset();
  api.sftpList.mockReset();
  handlers.capabilities = null;
});

describe("SessionView without a shell (issue #1668)", () => {
  it("shows the panel, starts no terminal and activates the file browser", async () => {
    api.sessionCapabilities.mockResolvedValue(caps({ shell: "unavailable" }));
    renderView();
    expect(await screen.findByText(NO_SHELL_TITLE())).toBeTruthy();
    expect(screen.getByText(testI18n.t("session.noShell.text"))).toBeTruthy();
    expect(screen.queryByText("terminal-stub")).toBeNull();
    expect(terminalMounted).not.toHaveBeenCalled();
    expect(api.openTerminal).not.toHaveBeenCalled();
    await waitFor(() => expect(toggle("Dateien").getAttribute("aria-pressed")).toBe("true"));
    // The toggle stays and shows the panel.
    fireEvent.click(toggle("Terminal"));
    expect(toggle("Terminal").getAttribute("aria-pressed")).toBe("true");
    expect(screen.getByText(NO_SHELL_TITLE())).toBeTruthy();
  });

  it("names the profile setting instead of the server when the session is file transfer only", async () => {
    api.sessionCapabilities.mockResolvedValue(caps({ shell: "unavailable", fileTransferOnly: true }));
    renderView();
    expect(await screen.findByText(testI18n.t("session.noShellByChoice.title"))).toBeTruthy();
    const label = testI18n.t("serverForm.fileTransferOnlyLabel");
    expect(screen.getByText(testI18n.t("session.noShellByChoice.text", { setting: label }))).toBeTruthy();
    expect(testI18n.t("session.noShellByChoice.text", { setting: label })).toContain(label);
    expect(screen.queryByText(NO_SHELL_TITLE())).toBeNull();
    expect(screen.queryByText(testI18n.t("session.noShell.text"))).toBeNull();
  });

  it("switches to the files view once when the event reports the missing shell", async () => {
    api.sessionCapabilities.mockResolvedValue(caps({}));
    renderView();
    expect(await screen.findByText("terminal-stub")).toBeTruthy();
    expect(toggle("Terminal").getAttribute("aria-pressed")).toBe("true");
    const mountsBefore = terminalMounted.mock.calls.length;

    act(() => handlers.capabilities?.({ sessionId: "s1", capabilities: caps({ shell: "unavailable" }) }));
    expect(await screen.findByText(NO_SHELL_TITLE())).toBeTruthy();
    await waitFor(() => expect(toggle("Dateien").getAttribute("aria-pressed")).toBe("true"));
    expect(screen.queryByText("terminal-stub")).toBeNull();

    // Once only: the user can go back to the panel and stays there.
    fireEvent.click(toggle("Terminal"));
    act(() => handlers.capabilities?.({ sessionId: "s1", capabilities: caps({ shell: "unavailable" }) }));
    expect(toggle("Terminal").getAttribute("aria-pressed")).toBe("true");
    expect(terminalMounted.mock.calls.length).toBe(mountsBefore);
    expect(api.openTerminal).not.toHaveBeenCalled();
  });

  it("switches to the files view again on a repeated transition into no shell", async () => {
    api.sessionCapabilities.mockResolvedValue(caps({}));
    renderView();
    await screen.findByText("terminal-stub");
    act(() => handlers.capabilities?.({ sessionId: "s1", capabilities: caps({ shell: "unavailable" }) }));
    await waitFor(() => expect(toggle("Dateien").getAttribute("aria-pressed")).toBe("true"));

    // A shell is back (e.g. after a reconnect) and the user opens the terminal.
    act(() => handlers.capabilities?.({ sessionId: "s1", capabilities: caps({}) }));
    expect(await screen.findByText("terminal-stub")).toBeTruthy();
    fireEvent.click(toggle("Terminal"));
    expect(toggle("Terminal").getAttribute("aria-pressed")).toBe("true");

    act(() => handlers.capabilities?.({ sessionId: "s1", capabilities: caps({ shell: "unavailable" }) }));
    await waitFor(() => expect(toggle("Dateien").getAttribute("aria-pressed")).toBe("true"));
  });

  it("ignores events of other sessions", async () => {
    api.sessionCapabilities.mockResolvedValue(caps({}));
    renderView();
    await screen.findByText("terminal-stub");
    act(() => handlers.capabilities?.({ sessionId: "other", capabilities: caps({ shell: "unavailable" }) }));
    expect(screen.getByText("terminal-stub")).toBeTruthy();
    expect(screen.queryByText(NO_SHELL_TITLE())).toBeNull();
  });
});

describe("SessionView without SFTP (issue #1668)", () => {
  it("replaces the file browser by the placeholder and lists nothing", async () => {
    api.sessionCapabilities.mockResolvedValue(caps({ sftp: false }));
    renderView();
    expect(await screen.findByText(NO_SFTP_TITLE())).toBeTruthy();
    expect(screen.getByText(testI18n.t("session.noSftp.text"))).toBeTruthy();
    expect(screen.queryByText("file-browser-stub")).toBeNull();
    expect(api.sftpList).not.toHaveBeenCalled();
    // The terminal is unaffected.
    expect(screen.getByText("terminal-stub")).toBeTruthy();
  });

  it("keeps the file browser when SFTP runs over exec", async () => {
    api.sessionCapabilities.mockResolvedValue(caps({ sftp: true, sftpViaExec: true }));
    renderView();
    expect(await screen.findByText("file-browser-stub")).toBeTruthy();
    expect(screen.queryByText(NO_SFTP_TITLE())).toBeNull();
  });
});

describe("SessionView placeholders in the narrow layout (issue #1668)", () => {
  it("shows both placeholders behind their tabs", async () => {
    setNarrow();
    api.sessionCapabilities.mockResolvedValue(caps({ shell: "unavailable", sftp: false }));
    renderView();
    expect(await screen.findByText(NO_SHELL_TITLE())).toBeTruthy();
    fireEvent.click(screen.getByRole("tab", { name: "Terminal" }));
    expect(screen.getByRole("tabpanel", { name: "Terminal" }).textContent).toContain(NO_SHELL_TITLE());
    fireEvent.click(screen.getByRole("tab", { name: "Dateien" }));
    expect(screen.getByRole("tabpanel", { name: "Dateien" }).textContent).toContain(NO_SFTP_TITLE());
  });
});

describe("SessionView narrow tab switch for a missing shell (issue #1668)", () => {
  it("moves from the Terminal tab to Files when the shell turns out to be unavailable", async () => {
    setNarrow();
    api.sessionCapabilities.mockResolvedValue(caps({}));
    renderView();
    fireEvent.click(await screen.findByRole("tab", { name: "Terminal" }));
    expect(screen.getByRole("tab", { name: "Terminal" }).getAttribute("aria-selected")).toBe("true");
    act(() => handlers.capabilities?.({ sessionId: "s1", capabilities: caps({ shell: "unavailable" }) }));
    await waitFor(() => expect(screen.getByRole("tab", { name: "Dateien" }).getAttribute("aria-selected")).toBe("true"));
  });

  it("leaves the AI tab alone", async () => {
    setNarrow();
    api.sessionCapabilities.mockResolvedValue(caps({}));
    renderView();
    await screen.findByRole("tab", { name: "KI" });
    act(() => handlers.capabilities?.({ sessionId: "s1", capabilities: caps({ shell: "unavailable" }) }));
    await waitFor(() => expect(screen.queryByText("terminal-stub")).toBeNull());
    expect(screen.getByRole("tab", { name: "KI" }).getAttribute("aria-selected")).toBe("true");
  });
});
