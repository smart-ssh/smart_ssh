// "Ersten Server anlegen" in the empty server list leaves for the management
// view with an open new-server form that has no group. `ServerList` and `App`
// run for real; `ManagementView` is a placeholder that shows the selection it
// receives.
import { fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeAll, describe, expect, it, vi } from "vitest";
import App from "./App";
import type { ServerDto } from "./api/types";
import type { Selection } from "./components/Sidebar";
import { installMatchMediaMock } from "./test/matchMedia";
import { testI18n } from "./testI18n";

const localServer: ServerDto = {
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

vi.mock("./api/api", async () =>
  (await import("./test/apiMock")).createApiMock({
    listAiProviders: vi.fn(() => Promise.resolve([])),
    listServers: vi.fn(() => Promise.resolve([localServer])),
    listUnusableServers: vi.fn(() => Promise.resolve([])),
    listGroups: vi.fn(() => Promise.resolve([])),
    listChatSessions: vi.fn(() => Promise.resolve([])),
    listSessions: vi.fn(() => Promise.resolve([])),
  }),
);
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
vi.mock("./components/AppHeader", () => ({
  AppHeader: ({ children }: { children: React.ReactNode }) => <header>{children}</header>,
}));
vi.mock("./components/ManagementView", () => ({
  ManagementView: ({ initialSelection }: { initialSelection: Selection | null }) => (
    <div data-testid="management-selection">{JSON.stringify(initialSelection)}</div>
  ),
}));
vi.mock("./components/NoteSuggestionToast", () => ({ NoteSuggestionToast: () => null }));
vi.mock("./components/NoteShrinkSuggestionToast", () => ({
  NoteShrinkSuggestionToast: () => null,
}));

beforeAll(() => installMatchMediaMock());

describe("App: 'Ersten Server anlegen'", () => {
  it("opens the management view with a new-server form that has no group", async () => {
    render(
      <I18nextProvider i18n={testI18n}>
        <App />
      </I18nextProvider>,
    );
    fireEvent.click(await screen.findByRole("button", { name: "Ersten Server anlegen" }));
    const selection = await screen.findByTestId("management-selection");
    expect(JSON.parse(selection.textContent ?? "null")).toEqual({
      kind: "newServer",
      groupId: null,
    });
  });
});
