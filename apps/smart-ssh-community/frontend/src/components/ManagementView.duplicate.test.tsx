// Issue #1620: "Duplicate" from the server form, the right-click menu and the
// narrow "⋯" menu of the Manage tree — the whole path Sidebar/ServerForm →
// `ManagementView` → `duplicate_server` → copy selected and opened.
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import { setNarrow, setWide } from "../test/matchMedia";
import type { ServerDto } from "../api/types";
import { ManagementView } from "./ManagementView";
import { duplicateServer, getServer, updateServer } from "../api/api";

function server(id: string, name: string, over: Partial<ServerDto> = {}): ServerDto {
  return {
    isCopy: false,
    startDirectory: null,
    id,
    name,
    host: "example.invalid",
    port: 22,
    username: "user",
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
    ...over,
  };
}

let SERVERS: ServerDto[] = [];

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    listUnusableServers: vi.fn(() => Promise.resolve([])),
    listGroups: vi.fn(() => Promise.resolve([])),
    listServers: vi.fn(() => Promise.resolve(SERVERS)),
    listStoredHostKeys: vi.fn(() => Promise.resolve([])),
    getServer: vi.fn(),
    updateServer: vi.fn(() => Promise.resolve()),
    duplicateServer: vi.fn(),
    largeNoteDialogThresholdChars: vi.fn(() => Promise.resolve(100000)),
    previewEffectiveNotes: vi.fn(() => Promise.resolve("")),
    requestNoteShrink: vi.fn(),
    updateLocalServerNotes: vi.fn(),
    updateLocalServerTags: vi.fn(),
    listNoteRevisions: vi.fn(() => Promise.resolve([])),
  }),
);

vi.mock("../api/events", () => ({
  onNoteShrinkSucceeded: vi.fn(() => Promise.resolve(() => {})),
}));
vi.mock("../api/fileDialog", () => ({
  pickAndReadTextFile: vi.fn(() => Promise.resolve(null)),
  pickFilePath: vi.fn(() => Promise.resolve(null)),
}));
vi.mock("../settings/riskSettings", () => ({
  loadRiskClassifierSettings: vi.fn(() => Promise.resolve({ enabled: false, providerId: null })),
}));

const DUPLICATE = "Duplicate";

/** The fake backend: a copy is added to the list the tree reloads. */
function backendDuplicates() {
  vi.mocked(duplicateServer).mockImplementation(async (sourceId, name) => {
    const source = SERVERS.find((s) => s.id === sourceId)!;
    const copy = server(`copy-${SERVERS.length}`, name, { groupId: source.groupId });
    SERVERS = [...SERVERS, copy];
    return copy;
  });
}

function renderView() {
  void testI18n.changeLanguage("en");
  return render(
    <I18nextProvider i18n={testI18n}>
      <ManagementView />
    </I18nextProvider>,
  );
}

const duplicateButton = () => screen.getByTestId("server-duplicate");
const openServer = async (name: string) => {
  fireEvent.click(await screen.findByRole("treeitem", { name: new RegExp(`^${name}$`) }));
  await screen.findByText(testI18n.t("serverForm.titleExisting", { name }));
};

beforeEach(() => {
  vi.clearAllMocks();
  SERVERS = [server("s-web", "web-1"), server("local", "Localhost", { isLocal: true })];
  vi.mocked(getServer).mockImplementation(async (id) => SERVERS.find((s) => s.id === id)!);
  backendDuplicates();
});
afterEach(() => {
  setWide();
  void testI18n.changeLanguage("de");
});

describe("ManagementView: Duplicate (issue #1620)", () => {
  it("the form's Duplicate creates '<name> (copy)', selects the copy and opens its form", async () => {
    renderView();
    await openServer("web-1");
    fireEvent.click(duplicateButton());
    await screen.findByText(testI18n.t("serverForm.titleExisting", { name: "web-1 (copy)" }));
    expect(duplicateServer).toHaveBeenCalledWith("s-web", "web-1 (copy)");
    expect(screen.getByRole("treeitem", { name: "web-1 (copy)" })).toHaveAttribute("aria-selected", "true");
  });

  it("a second duplicate of the same source is named '(copy 2)', a third '(copy 3)'", async () => {
    renderView();
    await openServer("web-1");
    fireEvent.click(duplicateButton());
    await screen.findByText(testI18n.t("serverForm.titleExisting", { name: "web-1 (copy)" }));
    fireEvent.click(screen.getByRole("treeitem", { name: "web-1" }));
    await screen.findByText(testI18n.t("serverForm.titleExisting", { name: "web-1" }));
    fireEvent.click(duplicateButton());
    await screen.findByText(testI18n.t("serverForm.titleExisting", { name: "web-1 (copy 2)" }));
    expect(duplicateServer).toHaveBeenLastCalledWith("s-web", "web-1 (copy 2)");
    fireEvent.click(screen.getByRole("treeitem", { name: "web-1" }));
    await screen.findByText(testI18n.t("serverForm.titleExisting", { name: "web-1" }));
    fireEvent.click(duplicateButton());
    await waitFor(() => expect(duplicateServer).toHaveBeenLastCalledWith("s-web", "web-1 (copy 3)"));
  });

  it("is disabled with 'Save first' while the form has unsaved changes and enabled after saving", async () => {
    renderView();
    await openServer("web-1");
    expect(duplicateButton()).toBeEnabled();
    fireEvent.change(screen.getByLabelText(testI18n.t("common.name")), { target: { value: "renamed" } });
    expect(duplicateButton()).toBeDisabled();
    expect(duplicateButton()).toHaveAttribute("title", "Save first");
    fireEvent.click(screen.getByRole("button", { name: testI18n.t("common.save") }));
    await waitFor(() => expect(updateServer).toHaveBeenCalled());
    await waitFor(() => expect(duplicateButton()).toBeEnabled());
  });

  it("a backend error shows a message and leaves the selection and the tree unchanged", async () => {
    vi.mocked(duplicateServer).mockRejectedValue({ message: "boom", code: "STORE_FAILED" });
    renderView();
    await openServer("web-1");
    fireEvent.click(duplicateButton());
    await waitFor(() => expect(duplicateServer).toHaveBeenCalled());
    await screen.findByText(/\S/, { selector: "p.text-danger-fg" });
    expect(screen.getByText(testI18n.t("serverForm.titleExisting", { name: "web-1" }))).toBeInTheDocument();
    expect(screen.getByRole("treeitem", { name: "web-1" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getAllByRole("treeitem")).toHaveLength(2);
  });

  it("narrow: a failed Duplicate from the ⋯ menu shows the message with the list", async () => {
    setNarrow();
    vi.mocked(duplicateServer).mockRejectedValue({ message: "boom", code: "STORE_FAILED" });
    renderView();
    fireEvent.click(
      await screen.findByRole("button", { name: testI18n.t("treeDrag.actionsFor", { name: "web-1" }) }),
    );
    fireEvent.click(screen.getByRole("menuitem", { name: DUPLICATE }));
    await screen.findByText(/\S/, { selector: "p.text-danger-fg" });
    expect(screen.getByRole("button", { name: testI18n.t("treeDrag.actionsFor", { name: "web-1" }) })).toBeInTheDocument();
  });

  it("a second Duplicate while the first is pending is ignored", async () => {
    let release!: () => void;
    vi.mocked(duplicateServer).mockImplementation(
      (_sourceId, name) =>
        new Promise((resolve) => {
          release = () => {
            const copy = server("copy-1", name);
            SERVERS = [...SERVERS, copy];
            resolve(copy);
          };
        }),
    );
    renderView();
    await openServer("web-1");
    fireEvent.click(duplicateButton());
    fireEvent.click(duplicateButton());
    expect(duplicateServer).toHaveBeenCalledTimes(1);
    release();
    await screen.findByText(testI18n.t("serverForm.titleExisting", { name: "web-1 (copy)" }));
  });

  it("is not offered for the local server or the new-server form", async () => {
    renderView();
    fireEvent.click(await screen.findByRole("treeitem", { name: /Localhost/ }));
    await screen.findByText(testI18n.t("serverForm.localHint"));
    expect(screen.queryByTestId("server-duplicate")).toBeNull();
    fireEvent.click(screen.getByTestId("tree-add-top"));
    fireEvent.click(screen.getByRole("menuitem", { name: testI18n.t("sidebar.addServer") }));
    await screen.findByText(testI18n.t("serverForm.titleNew"));
    expect(screen.queryByTestId("server-duplicate")).toBeNull();
  });

  it("the right-click menu of a server row duplicates like the form action", async () => {
    renderView();
    fireEvent.contextMenu(await screen.findByRole("treeitem", { name: "web-1" }), { clientX: 20, clientY: 20 });
    fireEvent.click(screen.getByRole("menuitem", { name: DUPLICATE }));
    await screen.findByText(testI18n.t("serverForm.titleExisting", { name: "web-1 (copy)" }));
    expect(duplicateServer).toHaveBeenCalledWith("s-web", "web-1 (copy)");
  });

  it("narrow: ⋯ opens a menu with Duplicate and Move to…; both work", async () => {
    setNarrow();
    renderView();
    const actions = async () =>
      fireEvent.click(await screen.findByRole("button", { name: testI18n.t("treeDrag.actionsFor", { name: "web-1" }) }));
    await actions();
    const menu = screen.getByRole("menu");
    expect(within(menu).getAllByRole("menuitem").map((i) => i.textContent)).toEqual([
      DUPLICATE,
      testI18n.t("treeDrag.moveToEntry"),
    ]);
    fireEvent.click(within(menu).getByRole("menuitem", { name: testI18n.t("treeDrag.moveToEntry") }));
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    await actions();
    fireEvent.click(screen.getByRole("menuitem", { name: DUPLICATE }));
    await screen.findByText(testI18n.t("serverForm.titleExisting", { name: "web-1 (copy)" }));
  });
});
