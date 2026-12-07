// Issue #49: neue Server/Gruppen landen in der aktuellen Gruppe. Prüft den
// ganzen Weg Sidebar → `ManagementView` → Formular: die Vorgabe steht
// tatsächlich im Gruppen-Dropdown, das Dropdown zeigt die Hierarchie, die
// Vorgabe bleibt änderbar, und ein offenes Neu-Formular verliert seine
// Eingaben nur, wenn der Nutzer ein neues „+" startet.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import type { GroupDto, ServerDto } from "../api/types";
import { ManagementView } from "./ManagementView";
import { createGroup, createServer } from "../api/api";
import type { Selection } from "./Sidebar";

function group(id: string, name: string, parentId: string | null): GroupDto {
  return { isCopy: false, id, name, parentId, notes: "" };
}

function server(id: string, name: string, groupId: string | null): ServerDto {
  return { isCopy: false, startDirectory: null,
    id,
    name,
    host: "example.invalid",
    port: 22,
    username: "user",
    groupId,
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

const GROUPS = [group("g-prod", "Prod", null), group("g-web", "Web", "g-prod")];
const SERVERS = [server("s-web", "web-1", "g-web")];

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    listUnusableServers: vi.fn(() => Promise.resolve([])),
    listGroups: vi.fn(() => Promise.resolve(GROUPS)),
    listServers: vi.fn(() => Promise.resolve(SERVERS)),
    listStoredHostKeys: vi.fn(() => Promise.resolve([])),
    getServer: vi.fn(),
    createServer: vi.fn(),
    updateServer: vi.fn(),
    deleteServer: vi.fn(),
    createGroup: vi.fn(),
    updateGroup: vi.fn(),
    deleteGroup: vi.fn(),
    clearServerSudoPassword: vi.fn(),
    convertIdentityFileToKeychain: vi.fn(),
    inspectKeyFile: vi.fn(() => new Promise<never>(() => {})),
    largeNoteDialogThresholdChars: vi.fn(() => Promise.resolve(100000)),
    previewEffectiveNotes: vi.fn(() => Promise.resolve("")),
    requestNoteShrink: vi.fn(),
    testConnection: vi.fn(),
    trustHostKey: vi.fn(),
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

function renderView(initialSelection: Selection | null = null) {
  void testI18n.changeLanguage("en");
  return render(
    <I18nextProvider i18n={testI18n}>
      <ManagementView initialSelection={initialSelection} />
    </I18nextProvider>,
  );
}

/** Das Gruppen-Dropdown des Formulars (Server: „Group", Gruppe: „Parent
 * Group") — das einzige `<select>` mit den Gruppen als Optionen. */
function groupSelect(): HTMLSelectElement {
  const select = screen
    .getAllByRole("combobox")
    .find((el) => el.querySelector('option[value="g-prod"]') !== null);
  if (!select) throw new Error("group select not found");
  return select as HTMLSelectElement;
}

/** Opens the "+" menu of a group row (or the header's, with `null`) and picks an entry. */
const addVia = (groupName: string | null, entry: "addServer" | "addGroup") => {
  const button =
    groupName === null
      ? screen.getByTestId("tree-add-top")
      : screen.getByRole("button", { name: testI18n.t("sidebar.addTo", { name: groupName }) });
  fireEvent.click(button);
  fireEvent.click(screen.getByRole("menuitem", { name: testI18n.t(`sidebar.${entry}`) }));
};
const addServer = (groupName: string | null) => addVia(groupName, "addServer");
const addGroup = (groupName: string | null) => addVia(groupName, "addGroup");
const nameInput = () => screen.getByLabelText(testI18n.t("common.name")) as HTMLInputElement;

describe("ManagementView: new items in the current folder (issue #49)", () => {
  afterEach(() => {
    void testI18n.changeLanguage("de");
  });

  it("+ Server in a group's menu preselects that folder, shown with its path", async () => {
    renderView();
    await screen.findByText(/Web$/);

    addServer("Web");

    await screen.findByText(testI18n.t("serverForm.titleNew"));
    const select = groupSelect();
    expect(select.value).toBe("g-web");
    expect(within(select).getByRole("option", { selected: true }).textContent).toBe(
      "  Prod / Web",
    );
    expect(within(select).getAllByRole("option").map((o) => o.textContent)).toEqual([
      testI18n.t("serverForm.noGroup"),
      "Prod",
      "  Prod / Web",
    ]);

    // Nur eine Vorgabe — vor dem Speichern änderbar.
    fireEvent.change(select, { target: { value: "g-prod" } });
    expect(groupSelect().value).toBe("g-prod");
  });

  it("the header's + menu preselects no folder", async () => {
    renderView();
    await screen.findByText(/Web$/);

    addServer(null);
    await screen.findByText(testI18n.t("serverForm.titleNew"));
    expect(groupSelect().value).toBe("");

    addGroup(null);
    await screen.findByText(testI18n.t("groupForm.titleNew"));
    expect(groupSelect().value).toBe("");
  });

  it("+ Group in a group's menu preselects it as the parent", async () => {
    renderView();
    await screen.findByText(/Web$/);

    addGroup("Prod");

    await screen.findByText(testI18n.t("groupForm.titleNew"));
    expect(groupSelect().value).toBe("g-prod");
  });

  it("opens the form with the folder from the Connect list's + action", async () => {
    renderView({ kind: "newServer", groupId: "g-web" });

    await screen.findByText(testI18n.t("serverForm.titleNew"));
    await waitFor(() => expect(groupSelect().value).toBe("g-web"));
  });

  it("keeps typed input until the user starts a new + Server", async () => {
    const { rerender } = renderView();
    await screen.findByText(/Web$/);

    addServer("Web");
    await screen.findByText(testI18n.t("serverForm.titleNew"));
    fireEvent.change(nameInput(), { target: { value: "typed-name" } });

    // Neu-Rendern (z. B. nach einem Neuladen der Listen) behält die Eingabe.
    await act(async () => {
      rerender(
        <I18nextProvider i18n={testI18n}>
          <ManagementView initialSelection={null} />
        </I18nextProvider>,
      );
    });
    expect(nameInput().value).toBe("typed-name");
    expect(groupSelect().value).toBe("g-web");

    // Ein neues „+ Server" beginnt ein frisches Formular, in derselben Gruppe.
    addServer("Web");
    await waitFor(() => expect(nameInput().value).toBe(""));
    expect(groupSelect().value).toBe("g-web");
  });

  it("saving from a group's + → New server creates the server in that group", async () => {
    vi.mocked(createServer).mockResolvedValue("s-new");
    renderView();
    await screen.findByText(/Web$/);
    addServer("Web");
    await screen.findByText(testI18n.t("serverForm.titleNew"));
    fireEvent.change(nameInput(), { target: { value: "fresh" } });
    fireEvent.change(screen.getByLabelText(testI18n.t("serverForm.host")), {
      target: { value: "fresh.invalid" },
    });
    fireEvent.change(screen.getByLabelText(testI18n.t("serverForm.username")), {
      target: { value: "root" },
    });
    fireEvent.click(screen.getByRole("button", { name: testI18n.t("common.create") }));
    await waitFor(() => expect(createServer).toHaveBeenCalledTimes(1));
    expect(vi.mocked(createServer).mock.calls[0][0]).toMatchObject({
      name: "fresh",
      groupId: "g-web",
    });
  });

  it("saving from a group's + → New group creates a nested group", async () => {
    vi.mocked(createGroup).mockResolvedValue("g-new");
    renderView();
    await screen.findByText(/Web$/);
    addGroup("Prod");
    await screen.findByText(testI18n.t("groupForm.titleNew"));
    fireEvent.change(nameInput(), { target: { value: "Nested" } });
    fireEvent.click(screen.getByRole("button", { name: testI18n.t("common.create") }));
    await waitFor(() => expect(createGroup).toHaveBeenCalledTimes(1));
    expect(vi.mocked(createGroup).mock.calls[0].slice(0, 2)).toEqual(["Nested", "g-prod"]);
  });
});
