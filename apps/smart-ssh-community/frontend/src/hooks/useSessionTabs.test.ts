// Spec 0092, A3.6/U2: der Tab-Zustand (Hinweis-Indikator, "Tab schließen =
// ablehnen") muss auch auf `action-decision-escalated` reagieren, nicht nur
// auf ein `Confirm` aus `chat-action-proposed` — bislang setzte nur Letzteres
// `hasPendingAction`/`pendingActionId` (s. `onChatActionProposed`-Handler in
// `useSessionTabs.ts`). Ohne den neuen Handler bliebe der Tab-Hinweis aus,
// wenn die KI-Zweitmeinung eine ursprünglich automatisch laufende Aktion erst
// NACH dem Vorschlag auf Rot hebt (A3.1) — und "Tab schließen" würde die
// wartende Bestätigung nicht ablehnen.
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { confirmNativeDialog, connect, disconnect, listServers, listSessions, respondToAction } from "../api/api";
import {
  onActionDecisionEscalated,
  onChatActionProposed,
  onChatActionResult,
  onChatSessionChanged,
  onConnectionStatusChanged,
  onMcpActionTabRequested,
  onPendingRequestActivated,
} from "../api/events";
// Registriert die Test-i18n-Instanz global für `useTranslation()` im Hook.
import "../testI18n";
import { getChatSessionId, resetChatSessionIdsForTests } from "../lib/chatSessionIds";
import type { ChatActionProposedEvent, McpActionTabRequestedEvent } from "../api/types";
import { answerConfirmDialog } from "../test/desktopConfirm";
import { sessionTabLabel, useSessionTabs } from "./useSessionTabs";

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    connect: vi.fn(),
    disconnect: vi.fn(() => Promise.resolve()),
    getServer: vi.fn(() => Promise.resolve({ id: "server-1", name: "prod-db" } as never)),
    listSessions: vi.fn(() => Promise.resolve([])),
    respondToAction: vi.fn(() => Promise.resolve()),
  }),
);

vi.mock("../api/events", () => ({
  onActionDecisionEscalated: vi.fn(() => Promise.resolve(() => {})),
  onChatActionProposed: vi.fn(() => Promise.resolve(() => {})),
  onChatActionResult: vi.fn(() => Promise.resolve(() => {})),
  onConnectProgress: vi.fn(() => Promise.resolve(() => {})),
  onConnectWarnings: vi.fn(() => Promise.resolve(() => {})),
  onConnectionStatusChanged: vi.fn(() => Promise.resolve(() => {})),
  onMcpActionTabRequested: vi.fn(() => Promise.resolve(() => {})),
  onChatSessionChanged: vi.fn(() => Promise.resolve(() => {})),
  onPendingRequestActivated: vi.fn(() => Promise.resolve(() => {})),
}));


// `requestCloseTab` fragt bei einer wartenden Aktion nach (Spec 0017,
// Abschnitt 6).
beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(listSessions).mockResolvedValue([
    { chatSessionId: null,
      sessionId: "session-1",
      serverId: "server-1",
      serverName: "prod-db",
      status: "connected",
      hasPendingAction: false,
      capabilities: { shell: "unknown", exec: true, sftp: true, sftpViaExec: false, fileTransferOnly: false },
      mcp: null,
    },
  ]);
  answerConfirmDialog(true);
});

/** Opens a connected user tab through the production path (`startConnect`). */
async function openTab(
  result: { current: ReturnType<typeof useSessionTabs> },
  sessionId: string,
  serverId: string,
  serverName: string,
) {
  vi.mocked(connect).mockResolvedValueOnce(sessionId);
  await act(async () => {
    result.current.startConnect({ id: serverId, name: serverName });
  });
  await waitFor(() =>
    expect(result.current.tabs.find((t) => t.sessionId === sessionId)?.phase).toBe("connected"),
  );
}

async function renderWithOneTab() {
  const view = renderHook(() => useSessionTabs());
  await act(async () => {
    await Promise.resolve();
  });
  return view;
}

describe("useSessionTabs / action-decision-escalated (Spec 0092, A3.6)", () => {
  it("marks the tab as having a pending action once the event fires", async () => {
    let handler: ((event: { sessionId: string; actionId: string; reason: string; code: string; denied: boolean }) => void) | null =
      null;
    vi.mocked(onActionDecisionEscalated).mockImplementation((h) => {
      handler = h;
      return Promise.resolve(() => {});
    });

    const { result } = await renderWithOneTab();
    expect(result.current.tabs[0].hasPendingAction).toBe(false);

    act(() => {
      handler!({ sessionId: "session-1", actionId: "action-1", reason: "rot", code: "FILTER_RED_RISK_REQUIRES_CONFIRM", denied: false });
    });

    expect(result.current.tabs[0].hasPendingAction).toBe(true);
    expect(result.current.tabs[0].pendingActionId).toBe("action-1");
  });

  it("marks nothing for a late block (issue #2554)", async () => {
    let handler: ((event: { sessionId: string; actionId: string; denied: boolean }) => void) | null = null;
    vi.mocked(onActionDecisionEscalated).mockImplementation((h) => {
      handler = h as typeof handler;
      return Promise.resolve(() => {});
    });

    const { result } = await renderWithOneTab();
    act(() => {
      handler!({ sessionId: "session-1", actionId: "action-1", denied: true });
    });

    expect(result.current.tabs[0].hasPendingAction).toBe(false);
  });

  it("rejects exactly that action when the tab is closed afterwards", async () => {
    let handler: ((event: { sessionId: string; actionId: string; reason: string; code: string; denied: boolean }) => void) | null =
      null;
    vi.mocked(onActionDecisionEscalated).mockImplementation((h) => {
      handler = h;
      return Promise.resolve(() => {});
    });

    const { result } = await renderWithOneTab();
    act(() => {
      handler!({ sessionId: "session-1", actionId: "action-1", reason: "rot", code: "FILTER_RED_RISK_REQUIRES_CONFIRM", denied: false });
    });

    await act(async () => {
      await result.current.requestCloseTab("session-1");
    });

    // Issue #116: Die Rückfrage kommt aus der i18n-Schicht (deutsche
    // Testsprache), mit dem Servernamen eingesetzt.
    expect(confirmNativeDialog).toHaveBeenCalledWith({
      title: "Tab „prod-db“ schließen",
      message:
        'Für "prod-db" wartet noch eine Bestätigung. Tab wirklich schließen? Die wartende Aktion gilt dann als abgelehnt.',
      okLabel: "OK",
      cancelLabel: "Abbrechen",
    });
    expect(respondToAction).toHaveBeenCalledTimes(1);
    expect(respondToAction).toHaveBeenCalledWith("session-1", "action-1", { decision: "deny" });
    expect(disconnect).toHaveBeenCalledWith("session-1");
  });

  it("keeps the tab and the waiting action when the user cancels the close", async () => {
    answerConfirmDialog(false);
    let handler: ((event: { sessionId: string; actionId: string; reason: string; code: string; denied: boolean }) => void) | null =
      null;
    vi.mocked(onActionDecisionEscalated).mockImplementation((h) => {
      handler = h;
      return Promise.resolve(() => {});
    });

    const { result } = await renderWithOneTab();
    act(() => {
      handler!({ sessionId: "session-1", actionId: "action-1", reason: "rot", code: "FILTER_RED_RISK_REQUIRES_CONFIRM", denied: false });
    });

    await act(async () => {
      await result.current.requestCloseTab("session-1");
    });

    expect(confirmNativeDialog).toHaveBeenCalledTimes(1);
    expect(respondToAction).not.toHaveBeenCalled();
    expect(disconnect).not.toHaveBeenCalled();
    expect(result.current.tabs.map((t) => t.sessionId)).toEqual(["session-1"]);
    expect(result.current.tabs[0].pendingActionId).toBe("action-1");
  });

  it("keeps the tab when the confirmation dialog cannot be shown", async () => {
    vi.mocked(confirmNativeDialog).mockRejectedValue(new Error("dialog unavailable"));
    const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
    let handler: ((event: { sessionId: string; actionId: string; reason: string; code: string; denied: boolean }) => void) | null =
      null;
    vi.mocked(onActionDecisionEscalated).mockImplementation((h) => {
      handler = h;
      return Promise.resolve(() => {});
    });

    try {
      const { result } = await renderWithOneTab();
      act(() => {
        handler!({ sessionId: "session-1", actionId: "action-1", reason: "rot", code: "FILTER_RED_RISK_REQUIRES_CONFIRM", denied: false });
      });

      await act(async () => {
        await result.current.requestCloseTab("session-1");
      });

      expect(respondToAction).not.toHaveBeenCalled();
      expect(disconnect).not.toHaveBeenCalled();
      expect(result.current.tabs.map((t) => t.sessionId)).toEqual(["session-1"]);
    } finally {
      consoleError.mockRestore();
    }
  });

  it("ignores the event for a different session (strict sessionId match)", async () => {
    let handler: ((event: { sessionId: string; actionId: string; reason: string; code: string; denied: boolean }) => void) | null =
      null;
    vi.mocked(onActionDecisionEscalated).mockImplementation((h) => {
      handler = h;
      return Promise.resolve(() => {});
    });

    const { result } = await renderWithOneTab();
    act(() => {
      handler!({
        sessionId: "some-other-session",
        actionId: "action-1",
        reason: "rot",
        code: "FILTER_RED_RISK_REQUIRES_CONFIRM",
        denied: false,
      });
    });

    expect(result.current.tabs[0].hasPendingAction).toBe(false);
    expect(result.current.tabs[0].pendingActionId).toBeNull();
  });
});

// Registriert, damit die Importe oben (Lint: no-unused-vars) tatsächlich
// gebraucht werden UND ein Grundgerüst-Listener-Test die Registrierung
// selbst absichert — unabhängig von A3.6 fällt sonst nicht auf, wenn
// `onConnectionStatusChanged`/`onChatActionResult` aus dem Effekt fallen.
describe("useSessionTabs baseline listeners", () => {
  it("registers connection-status and chat-action-result listeners on mount", async () => {
    await renderWithOneTab();
    expect(onConnectionStatusChanged).toHaveBeenCalled();
    expect(onChatActionResult).toHaveBeenCalled();
  });
});

// Spec 0104 / Issue #50: MCP-Arbeit läuft in einem eigenen Tab je Server und
// MCP-Client — der Tab erscheint, ohne den Fokus zu stehlen, signalisiert
// wartende Bestätigungen und ist nie der Tab des Nutzers für den Server.
describe("useSessionTabs / MCP tabs (Spec 0104)", () => {
  function captureMcpHandler() {
    let handler: ((event: McpActionTabRequestedEvent) => void) | null = null;
    vi.mocked(onMcpActionTabRequested).mockImplementation((h) => {
      handler = h;
      return Promise.resolve(() => {});
    });
    return () => handler!;
  }

  it("adds the MCP tab without switching away from the active user tab", async () => {
    const mcpHandler = captureMcpHandler();
    const { result } = await renderWithOneTab();
    expect(result.current.activeSessionId).toBe("session-1");

    act(() => {
      mcpHandler()({ sessionId: "mcp-1", serverId: "server-1", clientName: "Claude Code" });
    });

    expect(result.current.activeSessionId).toBe("session-1");
    expect(result.current.tabs).toHaveLength(2);
    expect(result.current.tabs[1]).toMatchObject({
      sessionId: "mcp-1",
      serverId: "server-1",
      mcp: { clientName: "Claude Code" },
    });
  });

  it("keeps the overview active when an MCP tab appears with no tab open", async () => {
    vi.mocked(listSessions).mockResolvedValue([]);
    const mcpHandler = captureMcpHandler();
    const { result } = await renderWithOneTab();

    act(() => {
      mcpHandler()({ sessionId: "mcp-1", serverId: "server-1", clientName: null });
    });

    expect(result.current.activeSessionId).toBeNull();
    expect(result.current.tabs[0].mcp).toEqual({ clientName: null });
  });

  it("signals a pending confirmation on the background MCP tab", async () => {
    const mcpHandler = captureMcpHandler();
    let proposed: ((event: ChatActionProposedEvent) => void) | null = null;
    vi.mocked(onChatActionProposed).mockImplementation((h) => {
      proposed = h;
      return Promise.resolve(() => {});
    });
    const { result } = await renderWithOneTab();
    act(() => {
      mcpHandler()({ sessionId: "mcp-1", serverId: "server-1", clientName: "Claude Code" });
    });

    act(() => {
      proposed!({
        sessionId: "mcp-1",
        actionId: "action-9",
        decision: { Confirm: { reason: "MCP", code: "FILTER_MCP_ORIGIN_REQUIRES_CONFIRM" } },
      } as unknown as ChatActionProposedEvent);
    });

    const mcpTab = result.current.tabs.find((t) => t.sessionId === "mcp-1")!;
    expect(mcpTab.hasPendingAction).toBe(true);
    expect(result.current.tabs.find((t) => t.sessionId === "session-1")!.hasPendingAction).toBe(false);
    expect(result.current.activeSessionId).toBe("session-1");
  });

  it("never returns an MCP tab as the user's existing tab for a server", async () => {
    vi.mocked(listSessions).mockResolvedValue([]);
    const mcpHandler = captureMcpHandler();
    const { result } = await renderWithOneTab();
    act(() => {
      mcpHandler()({ sessionId: "mcp-1", serverId: "server-1", clientName: "Claude Code" });
    });

    expect(result.current.findExistingSessionId("server-1")).toBeUndefined();

    await openTab(result, "user-1", "server-1", "prod-db");
    expect(result.current.findExistingSessionId("server-1")).toBe("user-1");
  });

  it("restores MCP tabs after a reload without making them active", async () => {
    vi.mocked(listSessions).mockResolvedValue([
      {
        chatSessionId: null,
        sessionId: "mcp-1",
        serverId: "server-1",
        serverName: "prod-db",
        status: "connected",
        hasPendingAction: true,
        capabilities: { shell: "unknown", exec: true, sftp: true, sftpViaExec: false, fileTransferOnly: false },
        mcp: { clientName: "Claude Code" },
      },
      { chatSessionId: null,
        sessionId: "session-1",
        serverId: "server-1",
        serverName: "prod-db",
        status: "connected",
        hasPendingAction: false,
        capabilities: { shell: "unknown", exec: true, sftp: true, sftpViaExec: false, fileTransferOnly: false },
        mcp: null,
      },
    ]);
    const { result } = await renderWithOneTab();

    expect(result.current.activeSessionId).toBe("session-1");
    expect(result.current.tabs[0].mcp).toEqual({ clientName: "Claude Code" });
    expect(result.current.tabs[0].hasPendingAction).toBe(true);
  });

  it("labels MCP tabs with client and server", () => {
    expect(sessionTabLabel({ serverName: "web-01", mcp: { clientName: "Claude Code" } }, "Tool")).toBe(
      "Claude Code @ web-01",
    );
    expect(sessionTabLabel({ serverName: "web-01", mcp: { clientName: null } }, "Tool")).toBe("Tool @ web-01");
    expect(sessionTabLabel({ serverName: "web-01", mcp: null }, "Tool")).toBe("web-01");
  });
});

// Issue #69 / Spec 0104, §3: ein MCP-Tab wird nie von selbst aktiv — auch
// nicht, wenn der aktive Tab geschlossen wird. Nachfolger ist der letzte
// verbliebene Nutzer-Tab, sonst die Übersicht (`null`).
describe("useSessionTabs / closing the active tab (Spec 0104, §3)", () => {
  function userSession(sessionId: string) {
    return {
      sessionId,
      serverId: `server-${sessionId}`,
      serverName: sessionId,
      status: "connected" as const,
      hasPendingAction: false,
      capabilities: { shell: "unknown" as const, exec: true, sftp: true, sftpViaExec: false, fileTransferOnly: false },
      mcp: null,
      chatSessionId: null,
    };
  }
  function mcpSession(sessionId: string) {
    return { ...userSession(sessionId), mcp: { clientName: "Claude Code" } };
  }

  async function close(result: { current: ReturnType<typeof useSessionTabs> }, sessionId: string) {
    await act(async () => {
      await result.current.requestCloseTab(sessionId);
    });
  }

  it("falls back to the overview, not to a remaining MCP tab", async () => {
    vi.mocked(listSessions).mockResolvedValue([userSession("A"), mcpSession("B")]);
    const { result } = await renderWithOneTab();
    expect(result.current.activeSessionId).toBe("A");

    await close(result, "A");

    expect(result.current.activeSessionId).toBeNull();
    expect(result.current.tabs.map((t) => t.sessionId)).toEqual(["B"]);
  });

  it("selects the last remaining user tab, skipping a later MCP tab", async () => {
    vi.mocked(listSessions).mockResolvedValue([userSession("A"), userSession("C"), mcpSession("B")]);
    const { result } = await renderWithOneTab();
    act(() => result.current.switchTo("C"));

    await close(result, "C");

    expect(result.current.activeSessionId).toBe("A");
    expect(result.current.tabs.map((t) => t.sessionId)).toEqual(["A", "B"]);
  });

  it("selects a user tab after closing an MCP tab the user had activated", async () => {
    vi.mocked(listSessions).mockResolvedValue([userSession("A"), mcpSession("B")]);
    const { result } = await renderWithOneTab();
    act(() => result.current.switchTo("B"));

    await close(result, "B");

    expect(result.current.activeSessionId).toBe("A");
    expect(result.current.tabs.map((t) => t.sessionId)).toEqual(["A"]);
  });

  it("leaves the active tab unchanged when a non-active tab is closed", async () => {
    vi.mocked(listSessions).mockResolvedValue([userSession("A"), userSession("C"), mcpSession("B")]);
    const { result } = await renderWithOneTab();
    expect(result.current.activeSessionId).toBe("A");

    await close(result, "C");
    expect(result.current.activeSessionId).toBe("A");

    await close(result, "B");
    expect(result.current.activeSessionId).toBe("A");
    expect(result.current.tabs.map((t) => t.sessionId)).toEqual(["A"]);
  });

  it("computes the successor from current state, not from the tabs at close time", async () => {
    vi.mocked(listSessions).mockResolvedValue([userSession("A"), userSession("C")]);
    const { result } = await renderWithOneTab();
    act(() => result.current.switchTo("C"));

    // Schließen von C hängt in `disconnect`, währenddessen wird A
    // geschlossen — der Nachfolger von C darf nicht das schon entfernte A
    // aus dem Stand beim Aufruf sein.
    let releaseC: () => void = () => {};
    vi.mocked(disconnect).mockImplementationOnce(
      () => new Promise<void>((resolve) => (releaseC = resolve)),
    );
    let closingC: Promise<void> = Promise.resolve();
    act(() => {
      closingC = result.current.requestCloseTab("C");
    });
    await close(result, "A");
    expect(result.current.tabs.map((t) => t.sessionId)).toEqual(["C"]);

    await act(async () => {
      releaseC();
      await closingC;
    });

    expect(result.current.tabs).toEqual([]);
    expect(result.current.activeSessionId).toBeNull();
  });
});

// Issue #611: the chat session id of a runtime session follows
// `chat-session-changed`, also before the tab exists.
describe("useSessionTabs / chat session id (Issue #611)", () => {
  it("stores the id from list_sessions and from chat-session-changed", async () => {
    resetChatSessionIdsForTests();
    let handler: ((e: { sessionId: string; chatSessionId: string | null }) => void) | null = null;
    vi.mocked(onChatSessionChanged).mockImplementation((h) => {
      handler = h;
      return Promise.resolve(() => {});
    });
    vi.mocked(listSessions).mockResolvedValue([
      {
        sessionId: "session-1",
        serverId: "server-1",
        serverName: "prod-db",
        status: "connected",
        hasPendingAction: false,
        capabilities: { shell: "unknown", exec: true, sftp: true, sftpViaExec: false, fileTransferOnly: false },
        chatSessionId: "chat-a",
        mcp: null,
      },
    ]);
    await renderWithOneTab();
    expect(getChatSessionId("session-1")).toBe("chat-a");
    act(() => handler!({ sessionId: "session-1", chatSessionId: "chat-b" }));
    expect(getChatSessionId("session-1")).toBe("chat-b");
    act(() => handler!({ sessionId: "not-a-tab-yet", chatSessionId: "chat-c" }));
    expect(getChatSessionId("not-a-tab-yet")).toBe("chat-c");
  });
});

describe("useSessionTabs / local tab marker (#1409, #1465)", () => {
  const server = (id: string, isLocal: boolean) => ({ id, name: id, isLocal }) as never;

  beforeEach(() => {
    vi.mocked(listServers).mockReset();
    vi.mocked(listServers).mockResolvedValue([]);
  });

  it("marks a local tab even if the first listServers() call failed", async () => {
    vi.mocked(listServers).mockRejectedValueOnce(new Error("boom"));
    vi.mocked(listServers).mockResolvedValue([server("server-1", true)]);
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const { result } = await renderWithOneTab();
    // The retry runs on the next tabs update.
    await openTab(result, "session-2", "server-1", "Other");
    await waitFor(() => expect(result.current.tabs[0].isLocal).toBe(true));
  });

  it("marks a local server added after startup when its tab opens", async () => {
    vi.mocked(listSessions).mockResolvedValue([]);
    vi.mocked(listServers).mockResolvedValue([server("server-1", false)]);
    const { result } = await renderWithOneTab();
    vi.mocked(listServers).mockResolvedValue([server("server-1", false), server("local-2", true)]);
    await openTab(result, "session-9", "local-2", "Local");
    await waitFor(() =>
      expect(result.current.tabs.find((x) => x.sessionId === "session-9")?.isLocal).toBe(true),
    );
  });

  it("initial load and retry failed, later local tab still gets the marker", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    vi.mocked(listServers).mockRejectedValue(new Error("boom"));
    const { result } = await renderWithOneTab();
    await openTab(result, "session-2", "server-1", "Other");
    await waitFor(() => expect(vi.mocked(listServers).mock.calls.length).toBeGreaterThanOrEqual(2));
    vi.mocked(listServers).mockResolvedValue([server("server-1", true), server("local-9", true)]);
    await openTab(result, "session-9", "local-9", "Local");
    await waitFor(() =>
      expect(result.current.tabs.find((x) => x.sessionId === "session-9")?.isLocal).toBe(true),
    );
  });

  it("refetches at most once per unknown server id across tabs updates", async () => {
    vi.mocked(listSessions).mockResolvedValue([]);
    vi.mocked(listServers).mockResolvedValue([server("server-1", false)]);
    const { result } = await renderWithOneTab();
    const before = vi.mocked(listServers).mock.calls.length;
    await openTab(result, "session-9", "removed-srv", "Gone");
    await waitFor(() => expect(vi.mocked(listServers).mock.calls.length).toBe(before + 1));
    for (let i = 0; i < 4; i++) {
      await openTab(result, `session-x${i}`, "server-1", "Same");
    }
    await waitFor(() => expect(result.current.tabs).toHaveLength(5));
    expect(vi.mocked(listServers).mock.calls.length).toBe(before + 1);
  });
});

describe("useSessionTabs / pending-request-activated (issue #1709)", () => {
  async function renderWithTwoTabsAndHandler() {
    let handler: ((event: { sessionId: string | null }) => void) | null = null;
    vi.mocked(onPendingRequestActivated).mockImplementation((h) => {
      handler = h;
      return Promise.resolve(() => {});
    });
    const { result } = await renderWithOneTab();
    await openTab(result, "session-2", "server-2", "other");
    await waitFor(() => expect(result.current.activeSessionId).toBe("session-2"));
    return { result, fire: (sessionId: string | null) => act(() => handler?.({ sessionId })) };
  }

  it("switches to the tab of the request", async () => {
    const { result, fire } = await renderWithTwoTabsAndHandler();
    fire("session-1");
    await waitFor(() => expect(result.current.activeSessionId).toBe("session-1"));
  });

  it("an app-wide request or a tab that is gone leaves the active tab alone", async () => {
    const { result, fire } = await renderWithTwoTabsAndHandler();
    fire(null);
    fire("session-gone");
    expect(result.current.activeSessionId).toBe("session-2");
  });
});
