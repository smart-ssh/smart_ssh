// Issue #579, Spec 0113 §3: burger menu of the narrow layout.
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useIsNarrow } from "../hooks/useIsNarrow";
import { setNarrow, setWide } from "../test/matchMedia";
import { testI18n } from "../testI18n";
import type { SessionTab } from "../hooks/useSessionTabs";
import { NarrowHeaderNav } from "./NarrowHeaderNav";

const activitiesStub = vi.hoisted(() => ({ value: [] as unknown[] }));
vi.mock("../hooks/useActivities", () => ({ useActivities: () => activitiesStub.value }));

const base: Omit<SessionTab, "sessionId" | "serverId" | "serverName" | "phase"> = {
  status: "connected",
  hasPendingAction: false,
  pendingActionId: null,
  mcp: null,
  attemptId: null,
  progress: [],
  failure: null,
};
const tabs: SessionTab[] = [
  { ...base, sessionId: "s1", serverId: "a", serverName: "prod-db", phase: "connected" },
  { ...base, sessionId: "s2", serverId: "b", serverName: "staging", phase: "connecting" },
];

function setup(activeSessionId: string | null = null, sessionTabs: SessionTab[] = tabs, shown = false) {
  const h = {
    onSelectMainTab: vi.fn(),
    settingsShown: shown,
    onSwitch: vi.fn(),
    onRequestClose: vi.fn(),
    onOpenSettings: vi.fn(),
  };
  function Host() {
    // Like App: the narrow header exists only while the window is narrow.
    return useIsNarrow() ? (
      <NarrowHeaderNav tabs={sessionTabs} activeSessionId={activeSessionId} tab="manage" {...h} />
    ) : (
      <p>wide header</p>
    );
  }
  render(
    <I18nextProvider i18n={testI18n}>
      <Host />
    </I18nextProvider>,
  );
  return h;
}

const burger = () => screen.getByRole("button", { name: /navigation menu/i });
const open = () => fireEvent.click(burger());

beforeEach(() => testI18n.changeLanguage("en"));
afterEach(async () => {
  activitiesStub.value = [];
  setWide();
  await testI18n.changeLanguage("de");
});

describe("NarrowHeaderNav", () => {
  it("shows the burger and the app name on the overview", () => {
    setNarrow();
    setup();
    expect(burger()).toBeInTheDocument();
    expect(within(screen.getByTestId("narrow-title")).getByRole("img", { name: "Smart SSH" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows the server name and state of the active session", () => {
    setNarrow();
    setup("s2");
    expect(screen.getByTestId("narrow-title")).toHaveTextContent("staging");
    expect(screen.getByTestId("narrow-title")).toHaveTextContent(/connecting/i);
  });

  it("lists navigation entries and open sessions, marking the current one", () => {
    setNarrow();
    setup();
    open();
    const menu = screen.getByRole("dialog", { name: /navigation menu/i });
    for (const name of ["Connect", "Manage", "Filter Rules", "Settings"]) {
      expect(within(menu).getByRole("button", { name })).toBeInTheDocument();
    }
    expect(within(menu).queryByRole("button", { name: "Overview" })).toBeNull();
    expect(within(menu).getByRole("button", { name: "Manage" })).toHaveAttribute("aria-current", "page");
    expect(within(menu).getAllByRole("button").filter((b) => b.getAttribute("aria-current") === "page")).toHaveLength(1);
    expect(within(menu).getByRole("button", { name: "Manage" })).toHaveFocus();
    expect(within(menu).getByRole("button", { name: "Connect" })).not.toHaveAttribute("aria-current");
    expect(within(menu).getByRole("button", { name: /^prod-db$/ })).toBeInTheDocument();
    expect(within(menu).getByRole("button", { name: /^Connecting to staging/ })).toBeInTheDocument();
  });

  it("marks the active session instead of the main entries", () => {
    setNarrow();
    setup("s1");
    open();
    expect(screen.getByRole("button", { name: "Manage" })).not.toHaveAttribute("aria-current");
    expect(screen.getByRole("button", { name: /^prod-db$/ })).toHaveAttribute("aria-current", "page");
    const menu = screen.getByRole("dialog");
    expect(within(menu).getAllByRole("button").filter((b) => b.getAttribute("aria-current") === "page")).toHaveLength(1);
  });

  it("navigates and closes on selection", () => {
    setNarrow();
    const h = setup();
    open();
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    expect(h.onSelectMainTab).toHaveBeenCalledWith("connect");
    expect(screen.queryByRole("dialog")).toBeNull();

    open();
    fireEvent.click(screen.getByRole("button", { name: /^prod-db$/ }));
    expect(h.onSwitch).toHaveBeenCalledWith("s1");

    open();
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(h.onOpenSettings).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("marks Settings current, titles the bar Settings and no other entry is current while shown", () => {
    setNarrow();
    setup(null, tabs, true);
    expect(screen.getByTestId("narrow-title")).toHaveTextContent("Settings");
    open();
    expect(screen.getByRole("button", { name: "Settings" })).toHaveAttribute("aria-current", "page");
    expect(screen.getAllByRole("button", { current: "page" })).toHaveLength(1);
  });

  it("closes a session through the tab close request without closing the menu", () => {
    setNarrow();
    const h = setup();
    open();
    fireEvent.click(screen.getByRole("button", { name: /Close tab "prod-db"/ }));
    expect(h.onRequestClose).toHaveBeenCalledWith("s1");
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("has a Close button that closes the sheet and returns focus to the burger", () => {
    setNarrow();
    setup();
    open();
    fireEvent.click(screen.getByRole("button", { name: "Close navigation menu" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(burger()).toHaveFocus();
  });

  it("shows the Needs confirmation badge for a session with a pending confirmation", () => {
    setNarrow();
    setup(null, [{ ...tabs[0], hasPendingAction: true }, tabs[1]]);
    open();
    const menu = screen.getByRole("dialog");
    expect(within(menu).getAllByText("Needs confirmation")).toHaveLength(1);
  });

  it("has a New session entry that opens Connect", () => {
    setNarrow();
    const h = setup();
    open();
    fireEvent.click(screen.getByRole("button", { name: "New session" }));
    expect(h.onSelectMainTab).toHaveBeenCalledWith("connect");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows the Activities entry only while activities exist and opens the activity center", () => {
    setNarrow();
    setup();
    open();
    expect(screen.queryByRole("button", { name: /^Activities/ })).toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });

    act(() => {
      activitiesStub.value = [{ id: "a1", kind: "download", state: "running" }];
    });
    const opener = vi.fn();
    const host = document.createElement("button");
    host.dataset.testid = "activity-center-button";
    host.addEventListener("click", opener);
    document.body.append(host);
    open();
    const entry = screen.getByRole("button", { name: /^Activities/ });
    expect(entry).toHaveTextContent("1 running");
    fireEvent.click(entry);
    expect(opener).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).toBeNull();
    host.remove();
  });

  it("closes on Escape and returns focus to the burger", () => {
    setNarrow();
    setup();
    open();
    expect(screen.getByRole("dialog")).toContainElement(document.activeElement as HTMLElement);
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(burger()).toHaveFocus();
  });

  it("closes on a tap outside the panel", () => {
    setNarrow();
    setup();
    open();
    fireEvent.click(screen.getByTestId("dialog-backdrop-dismiss"));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(burger()).toHaveFocus();
  });

  it("closes when the window becomes wide", () => {
    setNarrow();
    setup();
    open();
    act(() => setWide());
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByText("wide header")).toBeInTheDocument();
  });
});
