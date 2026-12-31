// Spec 0053, Teil 2 ("Testbarkeit"): "Bereichs-Splitter ziehen -> Aufteilung
// ändert sich, Mindestgrößen greifen, Wert überlebt Neustart" und "Kleines
// Fenster -> Layout bleibt bedienbar (Mindestgrößen)."
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { loadAiSshSplitWidthPx, saveAiSshSplitWidthPx } from "../settings/layoutSettings";
import { testI18n } from "../testI18n";
import { registerSessionHeaderItem, resetRegistryForTests } from "../extensions/registry";
import { SessionView } from "./SessionView";

vi.mock("./ChatPanel", () => ({
  ChatPanel: ({ readOnlyHint }: { readOnlyHint?: string }) => (
    <div data-testid="chat-panel-stub">{readOnlyHint ?? "chat-panel-stub"}</div>
  ),
}));
vi.mock("./TerminalView", () => ({ TerminalView: () => <div>terminal-stub</div> }));
vi.mock("./FileBrowserPanel", () => ({ FileBrowserPanel: () => <div>file-browser-stub</div> }));

vi.mock("../api/events", () => ({
  onConnectionStatusChanged: vi.fn(() => Promise.resolve(() => {})),
  onAutoReconnectChanged: vi.fn(() => Promise.resolve(() => {})),
  onSessionCapabilitiesChanged: vi.fn(() => Promise.resolve(() => {})),
  onElevationAutoDisabled: vi.fn(() => Promise.resolve(() => {})),
  onElevationRevokedByProfile: vi.fn(() => Promise.resolve(() => {})),
}));

const apiMocks = vi.hoisted(() => ({
  getServer: vi.fn(),
  listGroups: vi.fn(),
  reconnectSession: vi.fn(() => Promise.resolve()),
  stopAutoReconnect: vi.fn(() => Promise.resolve()),
}));
vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    getServer: (...a: unknown[]) => apiMocks.getServer(...a) as never,
    listGroups: () => apiMocks.listGroups() as never,
    reconnectSession: (...a: unknown[]) => apiMocks.reconnectSession(...(a as [])) as never,
    stopAutoReconnect: (...a: unknown[]) => apiMocks.stopAutoReconnect(...(a as [])) as never,
  }),
);

vi.mock("../settings/layoutSettings", () => ({
  loadAiSshSplitWidthPx: vi.fn(() => Promise.resolve(null)),
  saveAiSshSplitWidthPx: vi.fn(() => Promise.resolve()),
}));

// jsdom implementiert Pointer-Capture nicht — s. identischer Kommentar in
// FileBrowserPanel.test.tsx.
if (!Element.prototype.setPointerCapture) {
  Element.prototype.setPointerCapture = () => {};
  Element.prototype.releasePointerCapture = () => {};
}

// jsdom implementiert `ResizeObserver` nicht. Dieser Ersatz ruft `callback`
// nie von sich aus auf (das würde beim `observe()`-Aufruf ohnehin nur das
// standardmäßige `clientWidth: 0` von jsdom liefern) — Tests, die die
// Container-Breite kontrollieren wollen, tun das explizit über
// `triggerResize`.
let lastResizeCallback: ResizeObserverCallback | null = null;
let lastResizeTarget: Element | null = null;
class ResizeObserverMock implements ResizeObserver {
  constructor(callback: ResizeObserverCallback) {
    lastResizeCallback = callback;
  }
  observe(target: Element) {
    lastResizeTarget = target;
  }
  unobserve() {}
  disconnect() {}
}
vi.stubGlobal("ResizeObserver", ResizeObserverMock);

function triggerResize(width: number) {
  if (!lastResizeCallback || !lastResizeTarget) {
    throw new Error("kein ResizeObserver registriert");
  }
  // Kein `new ResizeObserverMock(...)` als zweites Argument: dessen
  // Konstruktor überschreibt `lastResizeCallback` als Seiteneffekt (s.
  // oben) — ein zweiter `triggerResize`-Aufruf in demselben Test hätte
  // damit den echten, registrierten Callback stillschweigend durch einen
  // No-op ersetzt und wäre wirkungslos verpufft. Ein reiner Objekt-Cast
  // reicht als zweites Argument, es wird von der Komponente ohnehin nicht
  // ausgewertet.
  lastResizeCallback(
    [{ target: lastResizeTarget, contentRect: { width } } as ResizeObserverEntry],
    {} as ResizeObserver,
  );
}

function renderSessionView() {
  return render(
    <SessionView
      sessionId="session-1"
      serverName="srv1"
      serverId="server-1"
      onRequestClose={vi.fn()}
      onActionSettled={vi.fn()}
      isActiveTab={true}
    />,
  );
}

/** Finds the right (SSH/SFTP) pane via the terminal stub: its wrapper div,
 * then the container with the width set by `style`. */
function getRightPanel(): HTMLElement {
  return screen.getByText("terminal-stub").closest("div")!.parentElement!.parentElement as HTMLElement;
}

const SERVER = {
  id: "server-1",
  name: "srv1",
  host: "10.0.4.21",
  port: 22,
  username: "deploy",
  groupId: null as string | null,
  isLocal: false,
};

describe("SessionView header (Issue #1366)", () => {
  beforeEach(() => {
    apiMocks.getServer.mockReset();
    apiMocks.listGroups.mockReset();
    apiMocks.listGroups.mockResolvedValue([{ id: "g1", name: "Production" }]);
  });

  it("shows user@host:port and the group badge", async () => {
    apiMocks.getServer.mockResolvedValue({ ...SERVER, groupId: "g1" });
    renderSessionView();
    expect(await screen.findByText("deploy@10.0.4.21:22")).toBeTruthy();
    expect(await screen.findByText("Production")).toBeTruthy();
  });

  it("shows no badge for a server without a group", async () => {
    apiMocks.getServer.mockResolvedValue(SERVER);
    renderSessionView();
    expect(await screen.findByText("deploy@10.0.4.21:22")).toBeTruthy();
    expect(apiMocks.listGroups).not.toHaveBeenCalled();
    expect(screen.queryByText("Production")).toBeNull();
  });

  it("shows the user and 'this device' for the local pseudo-server", async () => {
    apiMocks.getServer.mockResolvedValue({ ...SERVER, host: "localhost", isLocal: true });
    renderSessionView();
    expect(await screen.findByText("deploy · dieses Gerät")).toBeTruthy();
    expect(document.querySelector('[data-status-square="local"]')).toBeTruthy();
  });

  it("keeps the header working when the server cannot be loaded", async () => {
    apiMocks.getServer.mockRejectedValue(new Error("boom"));
    renderSessionView();
    expect(await screen.findByRole("button", { name: "Weitere Aktionen" })).toBeTruthy();
    await waitFor(() => expect(apiMocks.getServer).toHaveBeenCalled());
    await act(async () => {
      await Promise.resolve();
    });
    expect(screen.queryByText(/@/)).toBeNull();
  });

  it("switches Terminal/Files from the header segments; the AI chat stays visible", async () => {
    apiMocks.getServer.mockResolvedValue(SERVER);
    renderSessionView();
    const group = await screen.findByRole("group", { name: "Bereichsumschalter" });
    const terminal = within(group).getByRole("button", { name: "Terminal" });
    const files = within(group).getByRole("button", { name: "Dateien" });
    expect(terminal.getAttribute("aria-pressed")).toBe("true");
    fireEvent.click(files);
    expect(files.getAttribute("aria-pressed")).toBe("true");
    expect(terminal.getAttribute("aria-pressed")).toBe("false");
    expect(screen.getByTestId("chat-panel-stub")).toBeTruthy();
    await screen.findByText("deploy@10.0.4.21:22");
  });

  it("offers Reconnect in the More actions menu after a disconnect on wide screens", async () => {
    apiMocks.getServer.mockResolvedValue(SERVER);
    const events = await import("../api/events");
    renderSessionView();
    await screen.findByText("deploy@10.0.4.21:22");
    const handler = vi.mocked(events.onConnectionStatusChanged).mock.calls.at(-1)![0];
    act(() => handler({ sessionId: "session-1", status: "disconnected", reason: "network down" } as never));
    fireEvent.click(await screen.findByRole("button", { name: "Weitere Aktionen" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Neu verbinden" }));
    await waitFor(() => expect(apiMocks.reconnectSession).toHaveBeenCalledWith("session-1"));
  });

  it("has Disconnect but no Reconnect entry while connected", async () => {
    apiMocks.getServer.mockResolvedValue(SERVER);
    renderSessionView();
    fireEvent.click(screen.getByRole("button", { name: "Weitere Aktionen" }));
    await screen.findByRole("menu");
    expect(screen.getByRole("menuitem", { name: "Trennen" })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: "Neu verbinden" })).toBeNull();
  });
});

describe("SessionView AI/SSH split (Spec 0053, Teil 2)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    apiMocks.getServer.mockResolvedValue(SERVER);
    apiMocks.listGroups.mockResolvedValue([{ id: "g1", name: "Production" }]);
  });

  it("uses the default width when nothing is persisted", async () => {
    // Spec-Reviewer-Fund (Spec 0053, Review dieses Schritts): der
    // Ausgangs-State ist bereits 420px, ohne die `toHaveBeenCalled`-
    // Prüfung würde dieser Test auch dann noch grün sein, wenn
    // `loadAiSshSplitWidthPx` nie aufgerufen würde.
    vi.mocked(loadAiSshSplitWidthPx).mockResolvedValue(null);

    renderSessionView();

    await waitFor(() => expect(loadAiSshSplitWidthPx).toHaveBeenCalled());
    // The terminal stub is gated on the session capabilities (useSessionCapabilities),
    // which arrive asynchronously, so wait for it instead of reading it synchronously.
    expect((await screen.findByText("terminal-stub")).isConnected).toBe(true);
    expect(getRightPanel().style.width).toBe("420px");
  });

  it("loads a persisted split width on mount", async () => {
    vi.mocked(loadAiSshSplitWidthPx).mockResolvedValue(500);

    renderSessionView();

    await waitFor(() => expect(getRightPanel().style.width).toBe("500px"));
  });

  it("dragging the divider left grows the right panel and persists only on drag end", async () => {
    vi.mocked(loadAiSshSplitWidthPx).mockResolvedValue(null);

    renderSessionView();
    await waitFor(() => expect(getRightPanel().style.width).toBe("420px"));

    const handle = screen.getByLabelText("Bereichsaufteilung");
    Object.defineProperty(handle.parentElement, "clientWidth", {
      value: 1400,
      configurable: true,
    });

    fireEvent.pointerDown(handle, { clientX: 500 });
    fireEvent.pointerMove(handle, { clientX: 450, buttons: 1 }); // 50px nach links -> +50 rechte Breite
    expect(saveAiSshSplitWidthPx).not.toHaveBeenCalled();
    fireEvent.pointerUp(handle, { clientX: 450 });

    await waitFor(() => expect(getRightPanel().style.width).toBe("470px"));
    expect(saveAiSshSplitWidthPx).toHaveBeenCalledWith(470);
  });

  it("does not let the right panel shrink below its minimum width", async () => {
    vi.mocked(loadAiSshSplitWidthPx).mockResolvedValue(null);

    renderSessionView();
    await waitFor(() => expect(getRightPanel().style.width).toBe("420px"));

    const handle = screen.getByLabelText("Bereichsaufteilung");
    Object.defineProperty(handle.parentElement, "clientWidth", {
      value: 1400,
      configurable: true,
    });

    fireEvent.pointerDown(handle, { clientX: 500 });
    fireEvent.pointerMove(handle, { clientX: 1200, buttons: 1 }); // weit nach rechts
    fireEvent.pointerUp(handle, { clientX: 1200 });

    await waitFor(() => expect(getRightPanel().style.width).toBe("300px"));
  });

  it("falls back to a split that fits the window on a window too small for both minimums", async () => {
    vi.mocked(loadAiSshSplitWidthPx).mockResolvedValue(900);

    renderSessionView();
    await waitFor(() => expect(getRightPanel().style.width).toBe("900px"));

    triggerResize(500); // < LEFT_MIN (360) + RIGHT_MIN (300) + HANDLE (6)

    await waitFor(() => expect(getRightPanel().style.width).toBe("247px"));
  });

  it("does not lose the stored preference when dragging in a too-small window", async () => {
    // Spec-Reviewer-Fund (Spec 0053, Review dieses Schritts): vorher wurde
    // im "zu klein"-Regime `preferredRightWidth` selbst (nicht nur die
    // Anzeige) auf den Default gesetzt UND persistiert — ein einziges
    // Ruckeln am Divider in einem schmalen Fenster löschte damit eine
    // gespeicherte Präferenz dauerhaft.
    vi.mocked(loadAiSshSplitWidthPx).mockResolvedValue(900);

    renderSessionView();
    await waitFor(() => expect(getRightPanel().style.width).toBe("900px"));
    triggerResize(500); // < LEFT_MIN (360) + RIGHT_MIN (300) + HANDLE (6)
    await waitFor(() => expect(getRightPanel().style.width).toBe("247px"));

    const handle = screen.getByLabelText("Bereichsaufteilung");
    Object.defineProperty(handle.parentElement, "clientWidth", {
      value: 500,
      configurable: true,
    });
    fireEvent.pointerDown(handle, { clientX: 500 });
    fireEvent.pointerMove(handle, { clientX: 480, buttons: 1 });
    fireEvent.pointerUp(handle, { clientX: 480 });

    // Die Geste selbst bewegte den Zeiger, `onDragEnd` feuert also (s.
    // `useDragResize`s `movedRef`) — entscheidend ist, dass ein dabei
    // ausgelöster Speichervorgang trotzdem die unveränderte 900px-
    // Präferenz schreibt, nie einen im zu-kleinen-Regime verfälschten Wert.
    if (vi.mocked(saveAiSshSplitWidthPx).mock.calls.length > 0) {
      expect(saveAiSshSplitWidthPx).toHaveBeenCalledWith(900);
    }

    // Fenster wieder vergrößern -> die ursprüngliche 900px-Präferenz muss
    // zurückkommen, nicht ein durch das Ruckeln veränderter Wert.
    triggerResize(1400);
    await waitFor(() => expect(getRightPanel().style.width).toBe("900px"));
  });

  it("existing panel switcher (Terminal/Dateien) still works", async () => {
    vi.mocked(loadAiSshSplitWidthPx).mockResolvedValue(null);
    renderSessionView();

    expect(await screen.findByText("terminal-stub")).toBeVisible();
    fireEvent.click(screen.getByText("Dateien"));

    expect(await screen.findByText("file-browser-stub")).toBeVisible();
  });

  // Issue #116: Kopfzeile und Bereichsumschalter folgen der UI-Sprache.
  it("shows the header and panel switcher in English with an English UI", async () => {
    vi.mocked(loadAiSshSplitWidthPx).mockResolvedValue(null);
    render(
      <I18nextProvider i18n={testI18n.cloneInstance({ lng: "en" })}>
        <SessionView
          sessionId="session-1"
          serverName="srv1"
          serverId="server-1"
          onRequestClose={vi.fn()}
          onActionSettled={vi.fn()}
          isActiveTab={true}
        />
      </I18nextProvider>,
    );

    expect(screen.getByRole("button", { name: "Disconnect" })).toBeInTheDocument();
    expect(await screen.findByLabelText("Panel divider")).toBeInTheDocument();
    fireEvent.click(screen.getByText("Files"));
    expect(await screen.findByText("file-browser-stub")).toBeVisible();
  });
});

// Spec 0104 / Issue #50: Eine MCP-Sitzung zeigt nur die Aktionskarten des
// externen Clients samt Ergebnis — ohne Chat-Eingabe, Terminal und
// Dateibrowser.
describe("SessionView MCP session (Spec 0104)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    apiMocks.getServer.mockResolvedValue(SERVER);
    apiMocks.listGroups.mockResolvedValue([{ id: "g1", name: "Production" }]);
  });

  function renderMcpView(clientName: string | null) {
    return render(
      <I18nextProvider i18n={testI18n}>
        <SessionView
          sessionId="session-1"
          serverName="web-01"
          serverId="server-1"
          onRequestClose={vi.fn()}
          onActionSettled={vi.fn()}
          isActiveTab={false}
          mcp={{ clientName }}
        />
      </I18nextProvider>,
    );
  }

  it("renders an MCP session read-only: action cards, no terminal, no file browser", () => {
    renderMcpView("Claude Code");

    expect(screen.getByText("Claude Code @ web-01")).toBeInTheDocument();
    expect(screen.getByTestId("chat-panel-stub")).toHaveTextContent(
      testI18n.t("sessionTabs.mcp.readOnlyHint"),
    );
    expect(screen.queryByText("terminal-stub")).toBeNull();
    expect(screen.queryByText("file-browser-stub")).toBeNull();
  });

  it("keeps the full layout with chat input for a user session", async () => {
    renderSessionView();

    expect(await screen.findByTestId("chat-panel-stub")).toHaveTextContent("chat-panel-stub");
    expect(await screen.findByText("terminal-stub")).toBeInTheDocument();
  });
});

describe("SessionView header items (Issue #611)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    apiMocks.getServer.mockResolvedValue(SERVER);
    apiMocks.listGroups.mockResolvedValue([{ id: "g1", name: "Production" }]);
  });

  it("renders a registered item in a normal session but not in an MCP session", () => {
    registerSessionHeaderItem({
      id: "probe",
      component: ({ runtimeSessionId }) => <span data-testid="hdr-item">{runtimeSessionId}</span>,
    });
    try {
      const { unmount } = renderSessionView();
      expect(screen.getByTestId("hdr-item")).toHaveTextContent("session-1");
      unmount();
      render(
        <SessionView
          sessionId="session-1"
          serverName="srv1"
          serverId="server-1"
          onRequestClose={vi.fn()}
          onActionSettled={vi.fn()}
          isActiveTab={true}
          mcp={{ clientName: "client" }}
        />,
      );
      expect(screen.queryByTestId("hdr-item")).toBeNull();
    } finally {
      resetRegistryForTests();
    }
  });
});
