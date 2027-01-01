// Spec 0046, Fund 5: der lokale Pseudo-Server hat konzeptionell keinen
// Port (direkte Prozessausführung, kein SSH/TCP) — die Backend-DTO liefert
// dafür immer `port: 0` (s. `local_server::synthetic_server`), das darf im
// UI nicht als echter Port `0` erscheinen. Ein normaler Server zeigt
// seinen Port unverändert.
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import type { GroupDto, ServerDto } from "../api/types";
import { ServerList, serverSessionMarkers, type ServerMarker } from "./ServerList";
import {
  listChatSessions,
  listGroups,
  listServers,
  listUnusableServers,
  moveGroup,
  moveServerToGroup,
  resumeChatSession,
  listAiProviders,
} from "../api/api";
import { onDataChanged, onHostKeyVerificationNeeded } from "../api/events";
import { loadFirstRunNoticeAcknowledged, saveFirstRunNoticeAcknowledged } from "../lib/firstRunNotice";
import {
  registerFirstRunNoticeExtension,
  resetRegistryForTests,
  type FirstRunNoticeExtensionContext,
} from "../extensions/registry";

function localServer(): ServerDto {
  return {
    id: "local",
    name: "Localhost",
    host: "localhost",
    port: 0,
    username: "me",
    groupId: null,
    tags: [],
    authKind: "agent",
    identityFilePath: null,
    jumpHost: null,
    notes: "",
    hasSudoPassword: false,
    sudoPasswordUnknown: false,
    isLocal: true,
    postIngestPolicy: "balanced",
    aiInjectionCheckEnabled: false,
    sftpServerPath: null,
    elevationAllowed: true,
    fileTransferOnly: false,
    isCopy: false,
    startDirectory: null,
  };
}

function remoteServer(): ServerDto {
  return { isCopy: false, startDirectory: null,
    id: "remote-1",
    name: "prod-1",
    host: "prod-1.internal",
    port: 2222,
    username: "deploy",
    groupId: null,
    tags: [],
    authKind: "agent",
    identityFilePath: null,
    jumpHost: null,
    notes: "",
    hasSudoPassword: false,
    sudoPasswordUnknown: false,
    isLocal: false,
    postIngestPolicy: "balanced",
    aiInjectionCheckEnabled: false,
    sftpServerPath: null,
    elevationAllowed: true,
    fileTransferOnly: false,
  };
}

import { anthropicProvider } from "../test/fixtures";

vi.mock("../api/api", async () => {
  // Spec 0047, Fund D2: `commandErrorCode`/`commandErrorMessage` bleiben die
  // echten Implementierungen (nicht gemockt) statt der bisherigen
  // Ad-hoc-`String(err)`-Attrappe — der neue Test unten prüft genau ihr
  // Zusammenspiel mit `translateErrorCode` in `ServerList`s `describeError`.
  const { anthropicProvider } = await import("../test/fixtures");
  return (await import("../test/apiMock")).createApiMock({
    listServers: vi.fn(() => Promise.resolve([localServer(), remoteServer()])),
    listUnusableServers: vi.fn(() => Promise.resolve([])),
    listGroups: vi.fn(() => Promise.resolve([] as GroupDto[])),
    listChatSessions: vi.fn(() => Promise.resolve([])),
    listAiProviders: vi.fn(() => Promise.resolve([anthropicProvider()])),
    resumeChatSession: vi.fn(),
    moveServerToGroup: vi.fn(() => Promise.resolve()),
    moveGroup: vi.fn(() => Promise.resolve()),
  });
});

vi.mock("../api/events", () => ({
  onHostKeyVerificationNeeded: vi.fn(() => Promise.resolve(() => {})),
  onDataChanged: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock("../lib/firstRunNotice", () => ({
  loadFirstRunNoticeAcknowledged: vi.fn(() => Promise.resolve(true)),
  saveFirstRunNoticeAcknowledged: vi.fn(() => Promise.resolve()),
}));

const startConnectMock = vi.fn();

function renderList(
  onCreateFirstServer: () => void = vi.fn(),
  onToggleGroup: (groupId: string) => void = vi.fn(),
  serverMarkers: ReadonlyMap<string, ServerMarker> = new Map(),
) {
  return render(
    <I18nextProvider i18n={testI18n}>
      <ServerList
        serverMarkers={serverMarkers}
        onStartConnect={startConnectMock}
        connectingServerIds={new Set()}
        findExistingSessionId={() => undefined}
        onSwitchToExistingTab={vi.fn()}
        collapsedGroupIds={new Set()}
        onToggleGroup={onToggleGroup}
        onCreateFirstServer={onCreateFirstServer}
      />
    </I18nextProvider>,
  );
}

function group(overrides: Partial<GroupDto> = {}): GroupDto {
  return {
    id: "group-1",
    name: "Prod",
    parentId: null,
    notes: "",
    isCopy: false,
    ...overrides,
  };
}

describe("ServerList port display (Spec 0046, Fund 5)", () => {
  it("hides the port for the local pseudo-server", async () => {
    renderList();

    expect(await screen.findByText("Localhost")).toBeInTheDocument();

    // Issue #1367: the local pseudo-server says "this device" instead (test locale: de).
    expect(screen.getByText("dieses Gerät")).toBeInTheDocument();
    expect(screen.getByText("Lokal")).toBeInTheDocument();
    expect(screen.queryByText("me@localhost")).toBeNull();
    expect(screen.queryByText(/:0\b/)).toBeNull();
    expect(screen.queryByText("me@localhost:0")).toBeNull();
  });

  it("omits the port when it is 22 (Issue #1367)", async () => {
    vi.mocked(listServers).mockResolvedValueOnce([localServer(), { ...remoteServer(), port: 22 }]);
    renderList();
    expect(await screen.findByText("deploy@prod-1.internal")).toBeInTheDocument();
  });

  it("still shows the port for a normal remote server", async () => {
    renderList();

    expect(await screen.findByText("prod-1")).toBeInTheDocument();

    expect(screen.getByText("deploy@prod-1.internal:2222")).toBeInTheDocument();
  });
});

// Spec 0069, Teil C1 (BL-0082), Tests 27/28.
describe("ServerList empty-state entry block (Spec 0069, Teil C1)", () => {
  it("shows the entry block when only the local pseudo-server exists, and the old dev text is gone", async () => {
    vi.mocked(listServers).mockResolvedValueOnce([localServer()]);
    vi.mocked(listGroups).mockResolvedValueOnce([]);

    renderList();

    await screen.findByText("Noch kein Server angelegt");
    expect(screen.getByRole("button", { name: "Ersten Server anlegen" })).toBeInTheDocument();
    expect(screen.queryByText(/profiles_demo/)).not.toBeInTheDocument();
  });

  it("hides the entry block once a real server exists", async () => {
    vi.mocked(listServers).mockResolvedValueOnce([localServer(), remoteServer()]);
    vi.mocked(listGroups).mockResolvedValueOnce([]);

    renderList();

    await screen.findByText("prod-1");
    expect(screen.queryByText("Noch kein Server angelegt")).not.toBeInTheDocument();
  });

  it("shows both the entry block and the (empty) group tree when only groups exist, no servers", async () => {
    vi.mocked(listServers).mockResolvedValueOnce([localServer()]);
    vi.mocked(listGroups).mockResolvedValueOnce([group()]);

    renderList();

    await screen.findByText("Noch kein Server angelegt");
    // Issue #49: the group row additionally has a "+" button whose name
    // contains the group name.
    expect(screen.getByRole("button", { name: /Prod/ })).toBeInTheDocument();
  });

  it('clicking "Ersten Server anlegen" invokes the callback', async () => {
    vi.mocked(listServers).mockResolvedValueOnce([localServer()]);
    vi.mocked(listGroups).mockResolvedValueOnce([]);
    const onCreateFirstServer = vi.fn();

    renderList(onCreateFirstServer);
    await screen.findByText("Noch kein Server angelegt");

    fireEvent.click(screen.getByRole("button", { name: "Ersten Server anlegen" }));

    expect(onCreateFirstServer).toHaveBeenCalledTimes(1);
  });
});

// Issue #12 / ADR 0104: die Host-Key-Abfrage gehört nicht mehr `ServerList`,
// sondern dem stets gemounteten `HostKeyPromptHost` an der `App`-Wurzel
// (Sichtbarkeit in jedem Tab-Zustand: `App.hostKeyPrompt.test.tsx`).
// `ServerList` darf selbst keinen Listener mehr registrieren (sonst zwei
// Dialoge) und signalisiert nur noch das Ende seines `connect()`.
describe("ServerList host key prompt ownership (Issue #12)", () => {
  it("does not subscribe to host-key-verification-needed itself", async () => {
    renderList();
    expect(await screen.findByText("prod-1")).toBeInTheDocument();
    expect(onHostKeyVerificationNeeded).not.toHaveBeenCalled();
  });
});

describe("ServerList drag and drop (issue #48 / Spec 0103)", () => {
  afterEach(() => {
    // @ts-expect-error -- jsdom hat die Funktion von Haus aus nicht.
    delete document.elementFromPoint;
    vi.mocked(listGroups).mockImplementation(() => Promise.resolve([]));
  });

  function dragOnto(source: HTMLElement, over: HTMLElement | null) {
    document.elementFromPoint = vi.fn(() => over);
    fireEvent.pointerDown(source, { button: 0, buttons: 1, pointerId: 1, clientX: 5, clientY: 5 });
    fireEvent.pointerMove(source, { buttons: 1, pointerId: 1, clientX: 50, clientY: 80 });
    fireEvent.pointerUp(source, { button: 0, buttons: 0, pointerId: 1, clientX: 50, clientY: 80 });
    fireEvent.click(source);
  }

  it("moves a server into a group via the narrow command, reloads, and does not connect", async () => {
    vi.mocked(listGroups).mockImplementation(() => Promise.resolve([group()]));
    renderList();
    expect(await screen.findByText("prod-1")).toBeInTheDocument();
    const loadsBefore = vi.mocked(listServers).mock.calls.length;

    dragOnto(screen.getByText("prod-1"), screen.getByText(/Prod$/));

    await waitFor(() => expect(moveServerToGroup).toHaveBeenCalledWith("remote-1", "group-1"));
    await waitFor(() =>
      expect(vi.mocked(listServers).mock.calls.length).toBeGreaterThan(loadsBefore),
    );
    expect(startConnectMock).not.toHaveBeenCalled();
  });

  it("does not let the local pseudo-server be dragged", async () => {
    vi.mocked(listGroups).mockImplementation(() => Promise.resolve([group()]));
    startConnectMock.mockClear();
    vi.mocked(moveServerToGroup).mockClear();
    renderList();
    expect(await screen.findByText("Localhost")).toBeInTheDocument();

    dragOnto(screen.getByText("Localhost"), screen.getByText(/Prod$/));

    expect(moveServerToGroup).not.toHaveBeenCalled();
  });

  it("shows the translated cycle error when a group is dropped into its own subgroup", async () => {
    vi.mocked(listGroups).mockImplementation(() =>
      Promise.resolve([group(), group({ id: "group-2", name: "Web", parentId: "group-1" })]),
    );
    vi.mocked(moveGroup).mockImplementationOnce(() =>
      Promise.reject({ message: "Zyklus", code: "GROUP_CYCLE_DETECTED" }),
    );
    renderList();
    expect(await screen.findByText(/Web$/)).toBeInTheDocument();

    dragOnto(screen.getByText(/Prod$/), screen.getByText(/Web$/));

    await waitFor(() => expect(moveGroup).toHaveBeenCalledWith("group-1", "group-2"));
    expect(
      await screen.findByText(testI18n.t("errors.GROUP_CYCLE_DETECTED")),
    ).toBeInTheDocument();
  });
});

describe("ServerList resume saved chat session (issue #568)", () => {
  it("starts the connecting tab with the chosen chat session id", async () => {
    vi.mocked(listChatSessions).mockImplementationOnce(() =>
      Promise.resolve([
        { sessionId: "chat-9", title: "Old chat", startedAt: "2026-01-01T00:00:00Z", endedAt: null, messageCount: 2 },
      ]),
    );
    startConnectMock.mockClear();
    renderList();
    fireEvent.click(await screen.findByText("prod-1"));
    fireEvent.click(await screen.findByText("Old chat"));
    await waitFor(() => expect(startConnectMock).toHaveBeenCalledTimes(1));
    expect(startConnectMock).toHaveBeenCalledWith(
      expect.objectContaining({ id: "remote-1" }),
      "chat-9",
    );
    expect(resumeChatSession).not.toHaveBeenCalled();
  });
});

describe("ServerList new server in a group (issue #49)", () => {
  afterEach(() => {
    vi.mocked(listGroups).mockImplementation(() => Promise.resolve([]));
  });

  it("shows the open-folder icon for an expanded group and the folder icon for a collapsed one (issue #1363)", async () => {
    vi.mocked(listGroups).mockImplementation(() => Promise.resolve([group()]));
    const { unmount } = renderList();
    const open = await screen.findByRole("button", { name: /Prod/ });
    expect(open.querySelector('[data-icon="folder-open"]')).not.toBeNull();
    unmount();
    render(
      <I18nextProvider i18n={testI18n}>
        <ServerList
          onStartConnect={startConnectMock}
          connectingServerIds={new Set()}
          findExistingSessionId={() => undefined}
          onSwitchToExistingTab={vi.fn()}
          collapsedGroupIds={new Set(["group-1"])}
          onToggleGroup={vi.fn()}
          onCreateFirstServer={vi.fn()}
        />
      </I18nextProvider>,
    );
    const closed = await screen.findByRole("button", { name: /Prod/ });
    expect(closed.querySelector('[data-icon="folder"]')).not.toBeNull();
  });

  it("group rows have no + action and expose aria-expanded (Issue #978)", async () => {
    vi.mocked(listGroups).mockImplementation(() => Promise.resolve([group()]));
    const onToggleGroup = vi.fn();
    renderList(vi.fn(), onToggleGroup);
    const header = await screen.findByRole("button", { name: /Prod/ });
    expect(header).toHaveAttribute("aria-expanded", "true");
    expect(screen.queryByRole("button", { name: /^(New server in|Neuer Server in)/ })).toBeNull();
    expect(header.textContent).not.toMatch(/[▸▾]/);
    expect(header.querySelector("svg")).toHaveAttribute("width", "16");
    fireEvent.click(header);
    expect(onToggleGroup).toHaveBeenCalledWith("group-1");
  });
});

// Issue #111 / Spec 0031: the first-run notice through the real `ServerList`
// (the component alone is covered in `FirstRunNoticeScreen.test.tsx`). The
// module mock above keeps "acknowledged" for every other test; this block
// switches it to "not acknowledged" for its own tests only.
describe("ServerList first-run notice (issue #111 / Spec 0031)", () => {
  beforeEach(() => {
    vi.mocked(loadFirstRunNoticeAcknowledged).mockResolvedValue(false);
    vi.mocked(saveFirstRunNoticeAcknowledged).mockReset();
    vi.mocked(saveFirstRunNoticeAcknowledged).mockResolvedValue(undefined);
    startConnectMock.mockReset();
  });

  afterEach(() => {
    vi.mocked(loadFirstRunNoticeAcknowledged).mockImplementation(() => Promise.resolve(true));
    vi.mocked(saveFirstRunNoticeAcknowledged).mockImplementation(() => Promise.resolve());
    startConnectMock.mockReset();
    resetRegistryForTests();
    vi.restoreAllMocks();
  });

  const noticeTitle = () => testI18n.t("firstRunNotice.title");

  /** Spec 0031, section 6 (issue #157): registers an extension whose
   * continue handler is `handler`. */
  function registerHandler(id: string, order: number, handler: () => void | Promise<void>) {
    registerFirstRunNoticeExtension({
      id,
      order,
      Component: ({ onContinue }: FirstRunNoticeExtensionContext) => {
        onContinue(handler);
        return <span>{id}</span>;
      },
    });
  }

  /** Renders the list and waits until both the servers and the (not yet
   * given) acknowledgement are loaded, so a click hits the "not
   * acknowledged" branch and not the short "still loading" window. */
  async function renderUnacknowledged() {
    renderList();
    await screen.findByText("prod-1");
    await waitFor(() => expect(loadFirstRunNoticeAcknowledged).toHaveBeenCalled());
    await act(async () => {});
  }

  async function acknowledgeNotice() {
    fireEvent.click(
      screen.getByRole("checkbox", { name: testI18n.t("firstRunNotice.checkboxLabel") }),
    );
    await act(async () => {
      fireEvent.click(
        screen.getByRole("button", { name: testI18n.t("firstRunNotice.continueButton") }),
      );
    });
  }

  it("shows the notice on the first connect and does not call connect while it is open", async () => {
    await renderUnacknowledged();

    fireEvent.click(screen.getByText("prod-1"));

    expect(await screen.findByText(noticeTitle())).toBeInTheDocument();
    await act(async () => {});
    expect(startConnectMock).not.toHaveBeenCalled();
    expect(saveFirstRunNoticeAcknowledged).not.toHaveBeenCalled();
  });

  it("after acknowledging, saves once, closes the notice and connects to the clicked server", async () => {
    await renderUnacknowledged();

    fireEvent.click(screen.getByText("prod-1"));
    await screen.findByText(noticeTitle());
    await acknowledgeNotice();

    await waitFor(() => expect(startConnectMock).toHaveBeenCalledTimes(1));
    expect(startConnectMock).toHaveBeenCalledWith(expect.objectContaining({ id: "remote-1" }));
    expect(saveFirstRunNoticeAcknowledged).toHaveBeenCalledTimes(1);
    expect(screen.queryByText(noticeTitle())).toBeNull();
  });

  it("does not show the notice again on a later connect in the same list", async () => {
    await renderUnacknowledged();

    fireEvent.click(screen.getByText("prod-1"));
    await screen.findByText(noticeTitle());
    await acknowledgeNotice();
    await waitFor(() => expect(screen.getByText("prod-1").closest("button")).toBeEnabled());

    fireEvent.click(screen.getByText("Localhost"));

    await waitFor(() => expect(startConnectMock).toHaveBeenCalledTimes(2));
    expect(startConnectMock).toHaveBeenLastCalledWith(expect.objectContaining({ id: "local" }));
    expect(screen.queryByText(noticeTitle())).toBeNull();
    expect(saveFirstRunNoticeAcknowledged).toHaveBeenCalledTimes(1);
  });

  it("on a failed save shows the error, does not connect, and shows the notice again next time", async () => {
    vi.mocked(saveFirstRunNoticeAcknowledged).mockRejectedValueOnce({
      code: null,
      message: "settings store write failed",
    });
    await renderUnacknowledged();

    fireEvent.click(screen.getByText("prod-1"));
    await screen.findByText(noticeTitle());
    await acknowledgeNotice();

    expect(await screen.findByText("settings store write failed")).toBeInTheDocument();
    expect(saveFirstRunNoticeAcknowledged).toHaveBeenCalledTimes(1);
    expect(startConnectMock).not.toHaveBeenCalled();
    expect(screen.queryByText(noticeTitle())).toBeNull();

    fireEvent.click(screen.getByText("prod-1"));

    expect(await screen.findByText(noticeTitle())).toBeInTheDocument();
    await act(async () => {});
    expect(startConnectMock).not.toHaveBeenCalled();
  });

  // Spec 0031, section 6 (issue #157).
  it("calls extension handlers once after the acknowledgement is stored", async () => {
    const order: string[] = [];
    vi.mocked(saveFirstRunNoticeAcknowledged).mockImplementation(async () => {
      order.push("save");
    });
    const handler = vi.fn(() => {
      order.push("handler");
    });
    registerHandler("ext", 1, handler);
    await renderUnacknowledged();

    fireEvent.click(screen.getByText("prod-1"));
    await screen.findByText(noticeTitle());
    expect(screen.getByText("ext")).toBeInTheDocument();
    await acknowledgeNotice();

    await waitFor(() => expect(startConnectMock).toHaveBeenCalledTimes(1));
    expect(handler).toHaveBeenCalledTimes(1);
    expect(order).toEqual(["save", "handler"]);
  });

  it("a throwing extension handler does not keep the notice open or block the connect", async () => {
    const consoleError = vi.spyOn(console, "error").mockImplementation(() => {});
    const other = vi.fn();
    registerHandler("broken", 1, () => {
      throw new Error("extension failed");
    });
    registerHandler("other", 2, other);
    await renderUnacknowledged();

    fireEvent.click(screen.getByText("prod-1"));
    await screen.findByText(noticeTitle());
    await acknowledgeNotice();

    await waitFor(() => expect(screen.queryByText(noticeTitle())).toBeNull());
    await waitFor(() => expect(startConnectMock).toHaveBeenCalledWith(expect.objectContaining({ id: "remote-1" })));
    expect(saveFirstRunNoticeAcknowledged).toHaveBeenCalledTimes(1);
    expect(other).toHaveBeenCalledTimes(1);
    expect(consoleError).toHaveBeenCalled();
  });

  it("does not call extension handlers when storing the acknowledgement fails", async () => {
    vi.mocked(saveFirstRunNoticeAcknowledged).mockRejectedValueOnce({
      code: null,
      message: "settings store write failed",
    });
    const handler = vi.fn();
    registerHandler("ext", 1, handler);
    await renderUnacknowledged();

    fireEvent.click(screen.getByText("prod-1"));
    await screen.findByText(noticeTitle());
    await acknowledgeNotice();

    expect(await screen.findByText("settings store write failed")).toBeInTheDocument();
    expect(handler).not.toHaveBeenCalled();
    expect(startConnectMock).not.toHaveBeenCalled();
  });
});

describe("ServerList not-usable servers (issue #100)", () => {
  it("shows a not-usable server with its reason, and clicking it never connects", async () => {
    vi.mocked(listGroups).mockResolvedValueOnce([group()]);
    vi.mocked(listUnusableServers).mockResolvedValueOnce([
      {
        id: "unusable-1",
        name: "newer-box",
        host: "newer.internal",
        groupId: "group-1",
        reason: "unknown_auth_method",
      },
    ]);
    startConnectMock.mockClear();

    renderList();

    const row = await screen.findByTestId("unusable-server-row");
    expect(row).toHaveTextContent("newer-box");
    expect(row).toHaveTextContent("Nicht nutzbar");
    expect(row).toHaveTextContent(
      "Mit einer neueren Version der App gespeichert; diese Version kennt die Anmeldeart nicht.",
    );
    // The readable servers are listed as usual.
    expect(screen.getByText("prod-1")).toBeInTheDocument();
    // No button, so nothing to connect or drag.
    expect(row.querySelector("button")).toBeNull();
    await act(async () => {
      fireEvent.click(screen.getByText("newer-box"));
    });
    expect(startConnectMock).not.toHaveBeenCalled();
  });
});

// Issue #611: an extension's request to resume a chat session takes the
// picker's resume path.
describe("ServerList resume request (Issue #611)", () => {
  function renderWithRequest(opts: {
    existing?: string;
    onSwitch?: (id: string) => void;
    onConsumed?: () => void;
  }) {
    return render(
      <I18nextProvider i18n={testI18n}>
        <ServerList
          onStartConnect={startConnectMock}
          connectingServerIds={new Set()}
          findExistingSessionId={() => opts.existing}
          onSwitchToExistingTab={opts.onSwitch ?? vi.fn()}
          collapsedGroupIds={new Set()}
          onToggleGroup={vi.fn()}
          onCreateFirstServer={vi.fn()}
          resumeRequest={{ serverId: "remote-1", chatSessionId: "chat-9" }}
          onResumeRequestConsumed={opts.onConsumed}
        />
      </I18nextProvider>,
    );
  }

  it("starts the connecting tab with the chat session to resume", async () => {
    startConnectMock.mockClear();
    const onConsumed = vi.fn();
    renderWithRequest({ onConsumed });
    await waitFor(() =>
      expect(startConnectMock).toHaveBeenCalledWith({ id: "remote-1", name: "prod-1" }, "chat-9"),
    );
    expect(onConsumed).toHaveBeenCalled();
  });

  it("switches to the open tab of the server instead of resuming", async () => {
    startConnectMock.mockClear();
    const onSwitch = vi.fn();
    renderWithRequest({ existing: "tab-1", onSwitch });
    await waitFor(() => expect(onSwitch).toHaveBeenCalledWith("tab-1"));
    expect(startConnectMock).not.toHaveBeenCalled();
  });

  it("shows the first-run notice before resuming when it is not acknowledged", async () => {
    startConnectMock.mockClear();
    const { loadFirstRunNoticeAcknowledged } = await import("../lib/firstRunNotice");
    vi.mocked(loadFirstRunNoticeAcknowledged).mockResolvedValueOnce(false);
    renderWithRequest({});
    await screen.findByRole("dialog");
    expect(startConnectMock).not.toHaveBeenCalled();
  });
});

// Issue #657: "New session" in the context menu opens an additional session
// even when the server already has a tab; a normal click still focuses it.
describe("ServerList new session (issue #657)", () => {
  const renderWithTab = (onSwitch = vi.fn()) =>
    render(
      <I18nextProvider i18n={testI18n}>
        <ServerList
          onStartConnect={startConnectMock}
          connectingServerIds={new Set()}
          findExistingSessionId={(id) => (id === "remote-1" ? "tab-1" : undefined)}
          onSwitchToExistingTab={onSwitch}
          collapsedGroupIds={new Set()}
          onToggleGroup={vi.fn()}
          onCreateFirstServer={vi.fn()}
        />
      </I18nextProvider>,
    );

  it("opens an additional session from the context menu although a tab exists", async () => {
    startConnectMock.mockClear();
    renderWithTab();
    const row = (await screen.findByText("prod-1")).closest("button")!;
    fireEvent.contextMenu(row);
    fireEvent.click(await screen.findByRole("menuitem", { name: "Neue Sitzung" }));
    await waitFor(() =>
      expect(startConnectMock).toHaveBeenCalledWith({ id: "remote-1", name: "prod-1" }),
    );
  });

  it("a normal click still focuses the existing tab", async () => {
    startConnectMock.mockClear();
    const onSwitch = vi.fn();
    renderWithTab(onSwitch);
    fireEvent.click((await screen.findByText("prod-1")).closest("button")!);
    await waitFor(() => expect(onSwitch).toHaveBeenCalledWith("tab-1"));
    expect(startConnectMock).not.toHaveBeenCalled();
  });
});

describe("ServerList data-changed reload (issue #1292 / Spec 0033)", () => {
  type Handler = (p: { kinds: string[] }) => void;
  function captureHandler() {
    const unlisten = vi.fn();
    let handler: Handler | null = null;
    vi.mocked(onDataChanged).mockImplementation(((h: Handler) => {
      handler = h;
      return Promise.resolve(unlisten);
    }) as never);
    return { unlisten, fire: (kinds: string[]) => act(() => handler?.({ kinds })) };
  }
  afterEach(() => {
    vi.mocked(listServers).mockImplementation(() => Promise.resolve([localServer(), remoteServer()]));
    vi.mocked(onDataChanged).mockImplementation(() => Promise.resolve(() => {}));
  });

  it("reloads on servers/groups and shows the new data", async () => {
    const { fire } = captureHandler();
    renderList();
    expect(await screen.findByText("prod-1")).toBeInTheDocument();
    vi.mocked(listServers).mockImplementation(() =>
      Promise.resolve([localServer(), { ...remoteServer(), id: "r2", name: "added-srv" }]),
    );
    fire(["groups"]);
    expect(await screen.findByText("added-srv")).toBeInTheDocument();
  });

  it("does not reload for other kinds", async () => {
    const { fire } = captureHandler();
    renderList();
    expect(await screen.findByText("prod-1")).toBeInTheDocument();
    const calls = vi.mocked(listServers).mock.calls.length;
    fire(["tags", "rules"]);
    expect(vi.mocked(listServers).mock.calls.length).toBe(calls);
  });

  it("unregisters on unmount and ignores later events", async () => {
    const { fire, unlisten } = captureHandler();
    const view = renderList();
    expect(await screen.findByText("prod-1")).toBeInTheDocument();
    view.unmount();
    await waitFor(() => expect(unlisten).toHaveBeenCalled());
    const calls = vi.mocked(listServers).mock.calls.length;
    fire(["servers"]);
    expect(vi.mocked(listServers).mock.calls.length).toBe(calls);
  });

  it("keeps the previous list and shows the error when the reload fails", async () => {
    const { fire } = captureHandler();
    renderList();
    expect(await screen.findByText("prod-1")).toBeInTheDocument();
    vi.mocked(listServers).mockImplementation(() => Promise.reject(new Error("boom")));
    fire(["servers"]);
    expect(await screen.findByText(/boom/)).toBeInTheDocument();
    expect(screen.getByText("prod-1")).toBeInTheDocument();
  });
});

// Issue #1367: tree counts and status markers.
describe("ServerList counts and status markers (Issue #1367)", () => {
  it("shows 2 for a group with one server and one subgroup, and 0 for an empty group", async () => {
    vi.mocked(listGroups).mockResolvedValueOnce([
      { isCopy: false, id: "g1", name: "staging", parentId: null, notes: "" },
      { isCopy: false, id: "g2", name: "sub", parentId: "g1", notes: "" },
    ]);
    vi.mocked(listServers).mockResolvedValueOnce([
      localServer(),
      { ...remoteServer(), groupId: "g1" },
    ]);
    renderList();
    const staging = (await screen.findByRole("button", { name: /staging/ })).closest("li")!;
    expect(staging.querySelector("[data-testid=group-count]")).toHaveTextContent("2");
    const sub = screen.getByRole("button", { name: /sub/ });
    expect(sub.querySelector("[data-testid=group-count]")).toHaveTextContent("0");
  });

  it.each([
    ["connected", "success", "Sitzung offen"],
    ["attention", "warning", "Wartet auf Bestätigung"],
    ["disconnected", "neutral", "Sitzung getrennt"],
  ] as const)("renders a %s marker square on the row", async (marker, tone, text) => {
    renderList(vi.fn(), vi.fn(), new Map([["remote-1", marker]]));
    const row = (await screen.findByText("prod-1")).closest("button")!;
    expect(row.querySelector("[data-status-square]")).toHaveAttribute("data-status-square", tone);
    expect(row).toHaveTextContent(text);
    const local = screen.getByText("Localhost").closest("button")!;
    expect(local.querySelector("[data-status-square]")).toBeNull();
  });

  it("shows no marker without an open session", async () => {
    renderList();
    const row = (await screen.findByText("prod-1")).closest("button")!;
    expect(row.querySelector("[data-status-square]")).toBeNull();
  });
});

describe("serverSessionMarkers (Issue #1367)", () => {
  const tab = (serverId: string, over: Record<string, unknown> = {}) => ({
    serverId,
    status: "connected" as const,
    hasPendingAction: false,
    mcp: null,
    phase: "connected" as const,
    ...over,
  });

  it("maps connected, pending confirmation, host-key wait and disconnected", () => {
    const m = serverSessionMarkers([
      tab("a"),
      tab("b", { hasPendingAction: true }),
      tab("c", { status: "awaiting_host_key" }),
      tab("d", { status: "disconnected" }),
    ]);
    expect([m.get("a"), m.get("b"), m.get("c"), m.get("d")]).toEqual([
      "connected",
      "attention",
      "attention",
      "disconnected",
    ]);
  });

  it("drops the marker when the tab is gone, and ignores MCP and connecting tabs", () => {
    expect(serverSessionMarkers([]).size).toBe(0);
    expect(
      serverSessionMarkers([tab("a", { mcp: { clientName: "x" } }), tab("b", { phase: "connecting" })]).size,
    ).toBe(0);
  });

  it("lets the most urgent of several tabs win", () => {
    const m = serverSessionMarkers([tab("a", { hasPendingAction: true }), tab("a")]);
    expect(m.get("a")).toBe("attention");
  });

  it("maps a reconnecting tab to its own marker (warning, like the tab bar)", () => {
    expect(serverSessionMarkers([tab("a", { status: "reconnecting" })]).get("a")).toBe("reconnecting");
  });

  it("ranks reconnecting above connected/disconnected and below attention", () => {
    const rec = tab("a", { status: "reconnecting" });
    expect(serverSessionMarkers([tab("a"), rec]).get("a")).toBe("reconnecting");
    expect(serverSessionMarkers([rec, tab("a", { status: "disconnected" })]).get("a")).toBe("reconnecting");
    expect(serverSessionMarkers([rec, tab("a", { hasPendingAction: true })]).get("a")).toBe("attention");
  });

  it("gives no marker to reconnecting MCP tabs or tabs that are still connecting/failed", () => {
    const m = serverSessionMarkers([
      tab("a", { status: "reconnecting", mcp: { clientName: "x" } }),
      tab("b", { status: "reconnecting", phase: "connecting" }),
      tab("c", { status: "reconnecting", phase: "failed" }),
    ]);
    expect(m.size).toBe(0);
  });
});

// Issue #2238, Spec 0034 §6: without an active provider a saved chat cannot be
// resumed, so a click connects without the picker.
describe("ServerList click without an active provider (issue #2238)", () => {
  const saved = [
    { sessionId: "chat-9", title: "Old chat", startedAt: "2026-01-01T00:00:00Z", endedAt: null, messageCount: 2 },
  ];
  afterEach(() => {
    vi.mocked(listChatSessions).mockImplementation(() => Promise.resolve([]));
    vi.mocked(listAiProviders).mockImplementation(() => Promise.resolve([anthropicProvider()]));
  });

  async function clickServer() {
    vi.mocked(listChatSessions).mockImplementation(() => Promise.resolve(saved));
    startConnectMock.mockClear();
    renderList();
    fireEvent.click(await screen.findByText("prod-1"));
  }

  it.each([
    ["no provider at all", []],
    ["only an inactive provider", [anthropicProvider({ isActive: false })]],
  ])("connects directly without the list (%s)", async (_name, providers) => {
    vi.mocked(listAiProviders).mockImplementation(() => Promise.resolve(providers));
    await clickServer();
    await waitFor(() => expect(startConnectMock).toHaveBeenCalledTimes(1));
    expect(startConnectMock.mock.calls[0]).toEqual([{ id: "remote-1", name: "prod-1" }]);
    expect(screen.queryByText("Old chat")).toBeNull();
  });

  it.each([
    ["an active provider", () => Promise.resolve([anthropicProvider()])],
    ["an unreadable provider list", () => Promise.reject(new Error("store"))],
  ])("offers the saved chats with %s", async (_name, providers) => {
    vi.mocked(listAiProviders).mockImplementation(providers);
    await clickServer();
    expect(await screen.findByText("Old chat")).toBeInTheDocument();
    expect(startConnectMock).not.toHaveBeenCalled();
  });
});
