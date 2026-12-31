// Issue #548: the connecting tab — opens before `connect` resolves, follows
// `connect-progress`, turns into the session tab in place, stays on failure,
// retries in place and cancels on close.
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { cancelConnect, connect, disconnect, resumeChatSession } from "../api/api";
import { onConnectProgress } from "../api/events";
import { testI18n } from "../testI18n";
import { translateErrorCode } from "../api/errorCodes";
import type { ConnectProgressEvent } from "../api/types";
import { sessionTabLabel, useSessionTabs } from "./useSessionTabs";

vi.mock("../api/api", async () => {
  return (await import("../test/apiMock")).createApiMock({
    connect: vi.fn(),
    cancelConnect: vi.fn(() => Promise.resolve()),
    disconnect: vi.fn(() => Promise.resolve()),
    getServer: vi.fn(),
    listSessions: vi.fn(() => Promise.resolve([])),
    respondToAction: vi.fn(() => Promise.resolve()),
    resumeChatSession: vi.fn(),
  });
});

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

const server = { id: "srv-1", name: "prod-db" };

type Deferred = { resolve: (id: string) => void; reject: (e: unknown) => void };
function deferConnect(): Deferred {
  const d = {} as Deferred;
  vi.mocked(connect).mockImplementationOnce(
    () =>
      new Promise<string>((resolve, reject) => {
        d.resolve = resolve;
        d.reject = reject;
      }),
  );
  return d;
}

function emitProgress(event: ConnectProgressEvent) {
  const handler = vi.mocked(onConnectProgress).mock.calls[0][0];
  act(() => handler(event));
}

const step = (
  kind: ConnectProgressEvent["steps"][number]["kind"],
  status: "running" | "ok" | "failed",
) => ({ kind, hopIndex: 0, hop: "u@h:22", status, errorCode: null, detail: null, durationMs: null });

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(connect).mockReset();
});

describe("connecting tab (issue #548)", () => {
  it("opens and focuses a connecting tab before connect resolves", () => {
    deferConnect();
    const { result } = renderHook(() => useSessionTabs());
    act(() => result.current.startConnect(server));
    expect(result.current.tabs).toHaveLength(1);
    expect(result.current.tabs[0]).toMatchObject({ phase: "connecting", serverName: "prod-db" });
    expect(result.current.activeSessionId).toBe(result.current.tabs[0].sessionId);
    expect(connect).toHaveBeenCalledWith("srv-1", result.current.tabs[0].attemptId);
    expect(result.current.findExistingSessionId("srv-1")).toBe(result.current.tabs[0].sessionId);
  });

  it("applies connect-progress events of its attempt only", () => {
    deferConnect();
    const { result } = renderHook(() => useSessionTabs());
    act(() => result.current.startConnect(server));
    const attemptId = result.current.tabs[0].attemptId!;
    emitProgress({ attemptId: "other", serverId: "srv-1", attempt: 1, steps: [step("dnsResolution", "ok")] });
    expect(result.current.tabs[0].progress).toEqual([]);
    emitProgress({ attemptId, serverId: "srv-1", attempt: 1, steps: [step("dnsResolution", "ok")] });
    expect(result.current.tabs[0].progress).toHaveLength(1);
  });

  it("turns into the session tab in place on success", async () => {
    const { result } = renderHook(() => useSessionTabs());
    vi.mocked(connect).mockResolvedValueOnce("s-0");
    await act(async () => result.current.startConnect({ id: "srv-0", name: "other" }));
    await waitFor(() => expect(result.current.tabs.find((t) => t.sessionId === "s-0")?.phase).toBe("connected"));
    const d = deferConnect();
    act(() => result.current.startConnect(server));
    vi.mocked(connect).mockResolvedValueOnce("s-2");
    await act(async () => result.current.startConnect({ id: "srv-2", name: "third" }));
    await waitFor(() => expect(result.current.tabs.find((t) => t.sessionId === "s-2")?.phase).toBe("connected"));
    act(() => result.current.switchTo(result.current.tabs[1].sessionId));
    await act(async () => d.resolve("session-1"));
    await waitFor(() => expect(result.current.tabs.find((t) => t.sessionId === "session-1")?.phase).toBe("connected"));
    expect(result.current.tabs.map((t) => t.sessionId)).toEqual(["s-0", "session-1", "s-2"]);
    expect(result.current.tabs[1]).toMatchObject({ phase: "connected", attemptId: null });
    expect(result.current.activeSessionId).toBe("session-1");
  });

  it("keeps the tab with the translated error on failure, and retries in place", async () => {
    const d = deferConnect();
    const { result } = renderHook(() => useSessionTabs());
    act(() => result.current.startConnect(server));
    const key = result.current.tabs[0].sessionId;
    const firstAttempt = result.current.tabs[0].attemptId;
    emitProgress({ attemptId: firstAttempt!, serverId: "srv-1", attempt: 1, steps: [step("authentication", "failed")] });
    await act(async () => d.reject({ code: "SSH_AUTH_FAILED", message: "raw" }));
    expect(result.current.tabs).toHaveLength(1);
    expect(result.current.tabs[0]).toMatchObject({ phase: "failed", sessionId: key });
    expect(result.current.tabs[0].failure?.message).not.toBe("raw");
    expect(result.current.tabs[0].failure?.message).toBeTruthy();

    const d2 = deferConnect();
    act(() => result.current.retryConnect(key));
    expect(result.current.tabs).toHaveLength(1);
    expect(result.current.tabs[0]).toMatchObject({ phase: "connecting", progress: [], failure: null });
    expect(result.current.tabs[0].attemptId).not.toBe(firstAttempt);
    await act(async () => d2.resolve("session-2"));
    expect(result.current.tabs[0]).toMatchObject({ sessionId: "session-2", phase: "connected" });
  });

  it("cancels the attempt on close, shows no error and does not leak a late session", async () => {
    const d = deferConnect();
    const { result } = renderHook(() => useSessionTabs());
    act(() => result.current.startConnect(server));
    const { sessionId: key, attemptId } = result.current.tabs[0];
    await act(async () => {
      await result.current.requestCloseTab(key);
    });
    expect(cancelConnect).toHaveBeenCalledWith(attemptId);
    expect(result.current.tabs).toHaveLength(0);
    expect(result.current.activeSessionId).toBeNull();
    await act(async () => d.reject({ code: "SSH_CONNECT_CANCELLED", message: "cancelled" }));
    expect(result.current.tabs).toHaveLength(0);
    expect(disconnect).not.toHaveBeenCalled();
  });

  it("disconnects a session that finished after its tab was closed", async () => {
    const d = deferConnect();
    const { result } = renderHook(() => useSessionTabs());
    act(() => result.current.startConnect(server));
    await act(async () => {
      await result.current.requestCloseTab(result.current.tabs[0].sessionId);
    });
    await act(async () => d.resolve("late-session"));
    expect(disconnect).toHaveBeenCalledWith("late-session");
    expect(result.current.tabs).toHaveLength(0);
  });

  it("closing a failed tab only removes it", async () => {
    const d = deferConnect();
    const { result } = renderHook(() => useSessionTabs());
    act(() => result.current.startConnect(server));
    await act(async () => d.reject({ code: "SSH_AUTH_FAILED", message: "x" }));
    await act(async () => {
      await result.current.requestCloseTab(result.current.tabs[0].sessionId);
    });
    expect(result.current.tabs).toHaveLength(0);
    expect(cancelConnect).not.toHaveBeenCalled();
  });
});

describe("resuming a saved chat session in the connecting tab (issue #568)", () => {
  it("opens a connecting tab, resumes the chosen session and turns into the session tab", async () => {
    let resolve!: (id: string) => void;
    vi.mocked(resumeChatSession).mockImplementationOnce(
      () => new Promise<string>((r) => (resolve = r)),
    );
    const { result } = renderHook(() => useSessionTabs());
    act(() => result.current.startConnect(server, "chat-1"));
    expect(result.current.tabs).toHaveLength(1);
    expect(result.current.tabs[0]).toMatchObject({ phase: "connecting", serverName: "prod-db" });
    expect(resumeChatSession).toHaveBeenCalledWith("srv-1", "chat-1", result.current.tabs[0].attemptId);
    expect(connect).not.toHaveBeenCalled();
    await act(async () => resolve("session-r"));
    await waitFor(() => expect(result.current.tabs.find((t) => t.sessionId === "session-r")?.phase).toBe("connected"));
    expect(result.current.tabs).toHaveLength(1);
    expect(result.current.tabs[0]).toMatchObject({ sessionId: "session-r", phase: "connected" });
  });

  it("retries resuming the same chat session after a failure", async () => {
    vi.mocked(resumeChatSession).mockReset();
    vi.mocked(resumeChatSession).mockRejectedValueOnce({ code: "SSH_AUTH_FAILED", message: "raw" });
    const { result } = renderHook(() => useSessionTabs());
    await act(async () => result.current.startConnect(server, "chat-1"));
    await waitFor(() => expect(result.current.tabs[0]?.phase).toBe("failed"));
    const key = result.current.tabs[0].sessionId;
    expect(result.current.tabs[0].phase).toBe("failed");
    vi.mocked(resumeChatSession).mockResolvedValueOnce("session-r2");
    await act(async () => result.current.retryConnect(key));
    await waitFor(() => expect(result.current.tabs[0]?.phase).toBe("connected"));
    expect(resumeChatSession).toHaveBeenCalledTimes(2);
    expect(vi.mocked(resumeChatSession).mock.calls[1].slice(0, 2)).toEqual(["srv-1", "chat-1"]);
    expect(connect).not.toHaveBeenCalled();
    expect(result.current.tabs[0]).toMatchObject({ sessionId: "session-r2", phase: "connected" });
  });

  it("shows the translated message and retries without resuming when the chat is gone (issue #1500)", async () => {
    vi.mocked(resumeChatSession).mockReset();
    vi.mocked(resumeChatSession).mockRejectedValueOnce({
      code: "CHAT_SESSION_NOT_FOUND",
      message: "chat session chat-1 does not exist",
    });
    const { result } = renderHook(() => useSessionTabs());
    await act(async () => result.current.startConnect(server, "chat-1"));
    await waitFor(() => expect(result.current.tabs[0]?.phase).toBe("failed"));
    const key = result.current.tabs[0].sessionId;
    expect(result.current.tabs[0].phase).toBe("failed");
    const message = result.current.tabs[0].failure?.message ?? "";
    expect(message).toBe(translateErrorCode(testI18n.t.bind(testI18n) as never, "CHAT_SESSION_NOT_FOUND", "raw"));
    expect(message).not.toBe("raw");
    expect(message).not.toMatch(/^errors\./);
    expect(message).not.toContain("does not exist");
    vi.mocked(connect).mockResolvedValueOnce("session-n");
    await act(async () => result.current.retryConnect(key));
    await waitFor(() => expect(result.current.tabs[0]?.phase).toBe("connected"));
    expect(resumeChatSession).toHaveBeenCalledTimes(1);
    expect(connect).toHaveBeenCalledTimes(1);
    expect(result.current.tabs[0]).toMatchObject({ sessionId: "session-n", phase: "connected" });
  });
});

describe("resume request without an active provider (issue #2238)", () => {
  it("shows the translated AI_NO_ACTIVE_PROVIDER message in the connecting tab", async () => {
    vi.mocked(resumeChatSession).mockReset();
    vi.mocked(resumeChatSession).mockRejectedValueOnce({
      code: "AI_NO_ACTIVE_PROVIDER",
      message: "raw backend text",
    });
    const { result } = renderHook(() => useSessionTabs());
    await act(async () => result.current.startConnect(server, "chat-1"));
    await waitFor(() => expect(result.current.tabs[0]?.phase).toBe("failed"));
    expect(result.current.tabs[0].failure?.message).toBe(testI18n.t("errors.AI_NO_ACTIVE_PROVIDER"));
  });
});

describe("several sessions to one server (issue #657)", () => {
  const open = async (id: string) => {
    vi.mocked(connect).mockResolvedValueOnce(id);
    await act(async () => result.current.startConnect(server));
    await waitFor(() => expect(result.current.tabs.find((t) => t.sessionId === id)?.phase).toBe("connected"));
  };
  let result: ReturnType<typeof renderHook<ReturnType<typeof useSessionTabs>, unknown>>["result"];

  it("numbers tabs per server, reuses freed numbers only after closing", async () => {
    vi.mocked(connect).mockReset();
    ({ result } = renderHook(() => useSessionTabs()));
    await open("a");
    await open("b");
    await open("c");
    expect(result.current.tabs.map((t) => [t.sessionId, t.serverNumber])).toEqual([
      ["a", 1],
      ["b", 2],
      ["c", 3],
    ]);
    expect(sessionTabLabel(result.current.tabs[1]!, "x")).toBe("prod-db (2)");
    expect(sessionTabLabel(result.current.tabs[0]!, "x")).toBe("prod-db");
    // Numbers are not reused while a tab with that number is open.
    await act(async () => result.current.requestCloseTab("a"));
    await open("d");
    expect(result.current.tabs.map((t) => [t.sessionId, t.serverNumber])).toEqual([
      ["b", 2],
      ["c", 3],
      ["d", 1],
    ]);
  });

  it("focuses the most recently used tab of the server", async () => {
    vi.mocked(connect).mockReset();
    ({ result } = renderHook(() => useSessionTabs()));
    await open("a");
    await open("b");
    act(() => result.current.switchTo("a"));
    expect(result.current.findExistingSessionId("srv-1")).toBe("a");
    act(() => result.current.switchTo("b"));
    expect(result.current.findExistingSessionId("srv-1")).toBe("b");
  });
});
