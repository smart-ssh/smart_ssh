// Issue #1627: the settings are a top-level view next to the main tabs.
// One click on a main tab or a session tab leaves them, and while they are
// shown no main tab and no session tab is current. Heavy child views are
// replaced by placeholders; `SessionTabBar`, `NarrowHeaderNav` and
// `useSessionTabs` run for real.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import App from "./App";
import { listSessions } from "./api/api";
import { MAIN_TAB_ENTRIES } from "./lib/navEntries";
import { installMatchMediaMock, setNarrow, setWide } from "./test/matchMedia";
import { testI18n } from "./testI18n";

vi.mock("./api/api", async () => {
  return (await import("./test/apiMock")).createApiMock({
    listAiProviders: vi.fn(() => Promise.resolve([])),
    listServers: vi.fn(() => Promise.resolve([])),
    listUnusableServers: vi.fn(() => Promise.resolve([])),
    listGroups: vi.fn(() => Promise.resolve([])),
    listChatSessions: vi.fn(() => Promise.resolve([])),
    listSessions: vi.fn(() => Promise.resolve([])),
  });
});
vi.mock("./api/events", async () => {
  const actual = await vi.importActual<Record<string, unknown>>("./api/events");
  return Object.fromEntries(
    Object.keys(actual).map((name) => [name, vi.fn(() => Promise.resolve(() => {}))]),
  );
});
vi.mock("./api/activitiesApi", async () => ({
  ...(await vi.importActual<Record<string, unknown>>("./api/activitiesApi")),
  listActivities: vi.fn(() => Promise.resolve([])),
}));
vi.mock("./lib/firstRunNotice", () => ({
  loadFirstRunNoticeAcknowledged: vi.fn(() => Promise.resolve(true)),
  saveFirstRunNoticeAcknowledged: vi.fn(() => Promise.resolve()),
}));

type MainTab = "connect" | "manage" | "rules";
vi.mock("./components/AppHeader", () => ({
  AppHeader: ({
    children,
    mainNav,
    onOpenSettings,
    settingsActive,
  }: {
    children: React.ReactNode;
    mainNav?: { active: MainTab | null; onSelect: (tab: MainTab) => void };
    onOpenSettings?: () => void;
    settingsActive?: boolean;
  }) => (
    <header>
      <nav aria-label="main tabs">
        {(["connect", "manage", "rules"] as const).map((id) => (
          <button
            key={id}
            type="button"
            aria-current={mainNav?.active === id ? "page" : undefined}
            onClick={() => mainNav?.onSelect(id)}
          >
            {`tab-${id}`}
          </button>
        ))}
      </nav>
      {onOpenSettings && (
        <button
          type="button"
          aria-label="open settings"
          aria-current={settingsActive ? "page" : undefined}
          onClick={onOpenSettings}
        />
      )}
      {children}
    </header>
  ),
}));
vi.mock("./components/ManagementView", () => ({ ManagementView: () => <div /> }));
vi.mock("./components/FilterRulesView", () => ({ FilterRulesView: () => <div /> }));
vi.mock("./components/SessionView", () => ({ SessionView: () => <div /> }));
vi.mock("./components/SettingsScreen", () => ({
  SettingsScreen: () => <section aria-label="settings region" />,
}));
vi.mock("./components/NoteSuggestionToast", () => ({ NoteSuggestionToast: () => null }));
vi.mock("./components/NoteShrinkSuggestionToast", () => ({
  NoteShrinkSuggestionToast: () => null,
}));

const SESSION_ID = "44444444-4444-4444-8444-444444444444";

beforeAll(() => installMatchMediaMock());
beforeEach(() => {
  vi.mocked(listSessions).mockResolvedValue([
    {
      sessionId: SESSION_ID,
      serverId: "remote-1",
      serverName: "prod-1",
      status: "connected",
      hasPendingAction: false,
      mcp: null,
    },
  ] as Awaited<ReturnType<typeof listSessions>>);
});
afterEach(() => {
  setWide();
  vi.mocked(listSessions).mockReset();
  vi.mocked(listSessions).mockResolvedValue([]);
});

function renderApp() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <App />
    </I18nextProvider>,
  );
}

const settingsRegion = () => screen.queryByRole("region", { name: "settings region" });
const sessionTabButton = () =>
  within(screen.getByRole("toolbar"))
    .getAllByRole("button", { name: /prod-1/ })
    .find((b) => !b.hasAttribute("aria-label"))!;
const current = (el: HTMLElement) => el.getAttribute("aria-current") === "page";

describe("App: leaving the settings view (Issue #1627)", () => {
  it("leaves the settings with one click on each main tab and marks that tab current", async () => {
    renderApp();
    const sessionTab = await waitFor(() => sessionTabButton());
    for (const id of ["connect", "manage", "rules"] as const) {
      fireEvent.click(screen.getByRole("button", { name: "open settings" }));
      expect(await screen.findByRole("region", { name: "settings region" })).toBeInTheDocument();
      // While the settings are shown nothing else is current.
      expect(screen.getByRole("button", { name: "open settings" })).toHaveAttribute("aria-current", "page");
      for (const bid of ["connect", "manage", "rules"]) {
        expect(current(screen.getByRole("button", { name: `tab-${bid}` }))).toBe(false);
      }
      expect(current(sessionTab)).toBe(false);

      fireEvent.click(screen.getByRole("button", { name: `tab-${id}` }));
      await waitFor(() => expect(settingsRegion()).toBeNull());
      expect(current(screen.getByRole("button", { name: `tab-${id}` }))).toBe(true);
      expect(screen.getByRole("button", { name: "open settings" })).not.toHaveAttribute("aria-current");
    }
  });

  it("leaves the settings with one click on a session tab and marks it current", async () => {
    renderApp();
    await waitFor(() => expect(sessionTabButton()).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: "open settings" }));
    await screen.findByRole("region", { name: "settings region" });
    expect(current(sessionTabButton())).toBe(false);

    fireEvent.click(sessionTabButton());
    await waitFor(() => expect(settingsRegion()).toBeNull());
    expect(current(sessionTabButton())).toBe(true);
    for (const bid of ["connect", "manage", "rules"]) {
      expect(current(screen.getByRole("button", { name: `tab-${bid}` }))).toBe(false);
    }
  });

  it("narrow: choosing a main tab or a session from the burger leaves the settings", async () => {
    setNarrow();
    renderApp();
    const burger = () => screen.getByRole("button", { name: testI18n.t("sessionTabs.menu.open") });
    await waitFor(() => expect(burger()).toBeInTheDocument());
    const dialogEntry = async (name: string) => {
      fireEvent.click(burger());
      const dialog = await screen.findByRole("dialog");
      return within(dialog).getByRole("button", { name });
    };

    const dialogSession = async () => {
      fireEvent.click(burger());
      const dialog = await screen.findByRole("dialog");
      return within(dialog)
        .getAllByRole("button", { name: /prod-1/ })
        .find((b) => !b.hasAttribute("aria-label"))!;
    };

    for (const entry of MAIN_TAB_ENTRIES) {
      fireEvent.click(screen.getByRole("button", { name: "open settings" }));
      await screen.findByRole("region", { name: "settings region" });
      fireEvent.click(await dialogEntry(testI18n.t(entry.labelKey)));
      await waitFor(() => expect(settingsRegion()).toBeNull());
    }

    fireEvent.click(screen.getByRole("button", { name: "open settings" }));
    await screen.findByRole("region", { name: "settings region" });
    fireEvent.click(await dialogSession());
    await waitFor(() => expect(settingsRegion()).toBeNull());
    act(() => {});
    fireEvent.click(burger());
    const dialog = await screen.findByRole("dialog");
    const entry = within(dialog)
      .getAllByRole("button", { name: /prod-1/ })
      .find((b) => !b.hasAttribute("aria-label"))!;
    expect(current(entry)).toBe(true);
  });
});
