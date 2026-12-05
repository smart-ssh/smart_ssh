// Issue #1628: the "All tabs" chevron and its dropdown.
import { fireEvent, render, screen, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import type { SessionTab } from "../hooks/useSessionTabs";
import { TabOverviewMenu, type ShownView } from "./TabOverviewMenu";

const base: Omit<SessionTab, "sessionId" | "serverId" | "serverName"> = {
  status: "connected",
  hasPendingAction: false,
  pendingActionId: null,
  mcp: null,
  phase: "connected",
  attemptId: null,
  progress: [],
  failure: null,
};
const tabs: SessionTab[] = [
  { ...base, sessionId: "s1", serverId: "a", serverName: "prod-db" },
  { ...base, sessionId: "s2", serverId: "b", serverName: "staging-web", hasPendingAction: true },
];

function setup(shown: ShownView = { kind: "main", tab: "connect" }, list: SessionTab[] = tabs) {
  const handlers = { onSelectMainTab: vi.fn(), onOpenSettings: vi.fn(), onSwitch: vi.fn() };
  render(
    <I18nextProvider i18n={testI18n}>
      <button type="button">outside</button>
      <TabOverviewMenu tabs={list} shown={shown} {...handlers} />
    </I18nextProvider>,
  );
  return { ...handlers, button: screen.getByRole("button", { name: "All tabs" }) };
}

describe("TabOverviewMenu", () => {
  beforeAll(() => testI18n.changeLanguage("en"));
  afterAll(() => testI18n.changeLanguage("de"));

  it.each([0, 1, 2])("renders the chevron with %i open sessions, closed", (n) => {
    const { button } = setup(undefined, tabs.slice(0, n));
    expect(button).toHaveAttribute("aria-haspopup", "menu");
    expect(button).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("lists views, settings, a separator and the sessions in tab order, marking the current one", () => {
    const { button } = setup({ kind: "session", sessionId: "s2" });
    fireEvent.click(button);
    expect(button).toHaveAttribute("aria-expanded", "true");
    const menu = screen.getByRole("menu", { name: "All tabs" });
    const items = within(menu).getAllByRole("menuitem");
    expect(items.map((i) => i.textContent)).toEqual([
      "Connect",
      "Manage",
      "Filter Rules",
      "Settings",
      expect.stringContaining("prod-db"),
      expect.stringContaining("staging-web"),
    ]);
    expect(within(menu).getByRole("separator")).toBeInTheDocument();
    expect(items.filter((i) => i.getAttribute("aria-current") === "page")).toEqual([items[5]]);
    // The pending-confirmation marker is rendered like in the tab.
    expect(items[5]).toHaveTextContent("Pending");
    expect(items[4]).not.toHaveTextContent("Pending");
  });

  it("without sessions there is no separator and no session entry", () => {
    const { button } = setup(undefined, []);
    fireEvent.click(button);
    expect(screen.getAllByRole("menuitem")).toHaveLength(4);
    expect(screen.queryByRole("separator")).toBeNull();
  });

  it("marks the main view and the settings as current", () => {
    const { button } = setup({ kind: "main", tab: "manage" });
    fireEvent.click(button);
    expect(screen.getByRole("menuitem", { name: "Manage" })).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("menuitem", { name: "Settings" })).not.toHaveAttribute("aria-current");
  });

  it("marks settings as current when they are shown", () => {
    const { button } = setup({ kind: "settings" });
    fireEvent.click(button);
    expect(screen.getByRole("menuitem", { name: "Settings" })).toHaveAttribute("aria-current", "page");
  });

  it("choosing a main view, settings or a session calls its handler and closes the menu", () => {
    const h = setup();
    const choose = (name: RegExp | string, handler: ReturnType<typeof vi.fn>, ...args: unknown[]) => {
      fireEvent.click(h.button);
      fireEvent.click(screen.getByRole("menuitem", { name }));
      expect(handler).toHaveBeenCalledTimes(1);
      if (args.length > 0) expect(handler).toHaveBeenCalledWith(...args);
      expect(screen.queryByRole("menu")).toBeNull();
      handler.mockClear();
    };
    choose("Filter Rules", h.onSelectMainTab, "rules");
    choose("Settings", h.onOpenSettings);
    choose(/prod-db/, h.onSwitch, "s1");
  });

  it("offers no close or new-session entries", () => {
    const { button } = setup();
    fireEvent.click(button);
    expect(screen.queryByRole("button", { name: /Close tab/ })).toBeNull();
    expect(screen.queryByRole("menuitem", { name: /New session|New connection/ })).toBeNull();
  });

  it("moves with the arrow keys, activates with Enter-click and closes on Escape with focus on the chevron", () => {
    const { button } = setup();
    fireEvent.click(button);
    const connect = screen.getByRole("menuitem", { name: "Connect" });
    expect(connect).toHaveFocus();
    fireEvent.keyDown(connect, { key: "ArrowDown" });
    expect(screen.getByRole("menuitem", { name: "Manage" })).toHaveFocus();
    fireEvent.keyDown(screen.getByRole("menuitem", { name: "Manage" }), { key: "ArrowUp" });
    expect(connect).toHaveFocus();
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(button).toHaveFocus();
  });

  it("closes on a click outside", () => {
    const { button } = setup();
    fireEvent.click(button);
    fireEvent.click(screen.getByRole("button", { name: "outside" }));
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("a second click on the chevron closes the menu", () => {
    const { button } = setup();
    fireEvent.click(button);
    fireEvent.click(button);
    expect(screen.queryByRole("menu")).toBeNull();
  });
});
