// Issue #48 / Spec 0103: Drag-and-drop in der Verwalten-Sidebar. jsdom kennt
// kein Layout — `document.elementFromPoint` wird je Test auf das Element
// gesetzt, über dem der Zeiger „steht".
import { fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import type { GroupDto, ServerDto } from "../api/types";
import { Sidebar, type Selection } from "./Sidebar";

function group(id: string, name: string, parentId: string | null): GroupDto {
  return { isCopy: false, id, name, parentId, notes: "" };
}

function server(id: string, name: string, groupId: string | null, isLocal = false): ServerDto {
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
    isLocal,
    postIngestPolicy: "balanced",
    aiInjectionCheckEnabled: false,
    sftpServerPath: null,
    elevationAllowed: true,
    fileTransferOnly: false,
  };
}

const groups = [group("g-prod", "Prod", null), group("g-web", "Web", "g-prod")];
const servers = [
  server("local", "Localhost", null, true),
  server("s-free", "free-1", null),
  server("s-prod", "prod-1", "g-prod"),
];

function renderSidebar(selection: Selection | null = null) {
  const onMove = vi.fn();
  const onSelect = vi.fn();
  const onDuplicate = vi.fn();
  render(
    <I18nextProvider i18n={testI18n}>
      <Sidebar
        groups={groups}
        servers={servers}
        selection={selection}
        onSelect={onSelect}
        onImportSshConfig={vi.fn()}
        onExportSshConfig={vi.fn()}
        onMove={onMove}
        onDuplicate={onDuplicate}
      />
    </I18nextProvider>,
  );
  return { onMove, onSelect, onDuplicate };
}

const row = (text: string) => screen.getByText(new RegExp(text)) as HTMLElement;

/** Ein vollständiges Ziehen von `source` auf `over`. */
function dragOnto(source: HTMLElement, over: HTMLElement | null) {
  document.elementFromPoint = vi.fn(() => over);
  fireEvent.pointerDown(source, { button: 0, buttons: 1, pointerId: 1, clientX: 10, clientY: 10 });
  fireEvent.pointerMove(source, { buttons: 1, pointerId: 1, clientX: 40, clientY: 60 });
  fireEvent.pointerUp(source, { button: 0, buttons: 0, pointerId: 1, clientX: 40, clientY: 60 });
  fireEvent.click(source);
}

describe("Sidebar drag and drop (issue #48)", () => {
  afterEach(() => {
    // @ts-expect-error -- jsdom hat die Funktion von Haus aus nicht.
    delete document.elementFromPoint;
  });

  it("moves an ungrouped server into a group without selecting it", () => {
    const { onMove, onSelect } = renderSidebar();

    dragOnto(row("free-1"), row("Web"));

    expect(onMove).toHaveBeenCalledWith(
      { kind: "server", id: "s-free", label: "free-1" },
      { kind: "group", id: "g-web" },
    );
    expect(onSelect).not.toHaveBeenCalled();
  });

  it("moves a grouped server to the top level when dropped on an ungrouped row", () => {
    const { onMove } = renderSidebar();

    dragOnto(row("prod-1"), row("free-1"));

    expect(onMove).toHaveBeenCalledWith(
      { kind: "server", id: "s-prod", label: "prod-1" },
      { kind: "root" },
    );
  });

  it("moves a subgroup to the top level and passes a cycle on to be rejected", () => {
    const { onMove } = renderSidebar();

    dragOnto(row("Web"), row("free-1"));
    expect(onMove).toHaveBeenLastCalledWith(
      { kind: "group", id: "g-web", label: "Web" },
      { kind: "root" },
    );

    dragOnto(row("Prod"), row("Web"));
    expect(onMove).toHaveBeenLastCalledWith(
      { kind: "group", id: "g-prod", label: "Prod" },
      { kind: "group", id: "g-web" },
    );
  });

  it("does nothing for a drop where the item already is, or on no target", () => {
    const { onMove } = renderSidebar();

    dragOnto(row("prod-1"), row("Prod"));
    dragOnto(row("free-1"), null);
    dragOnto(row("free-1"), row("Localhost"));

    expect(onMove).not.toHaveBeenCalled();
  });

  it("cannot drag the local pseudo-server", () => {
    const { onMove, onSelect } = renderSidebar();

    dragOnto(row("Localhost"), row("Prod"));

    expect(onMove).not.toHaveBeenCalled();
    // Ohne Zieh-Handler bleibt es ein normaler Klick.
    expect(onSelect).toHaveBeenCalledWith({ kind: "server", id: "local" });
  });

  it("keeps a plain click (no movement) a selection", () => {
    const { onMove, onSelect } = renderSidebar();
    const source = row("free-1");

    fireEvent.pointerDown(source, { button: 0, buttons: 1, pointerId: 1, clientX: 10, clientY: 10 });
    fireEvent.pointerMove(source, { buttons: 1, pointerId: 1, clientX: 12, clientY: 11 });
    fireEvent.pointerUp(source, { button: 0, buttons: 0, pointerId: 1, clientX: 12, clientY: 11 });
    fireEvent.click(source);

    expect(onMove).not.toHaveBeenCalled();
    expect(onSelect).toHaveBeenCalledWith({ kind: "server", id: "s-free" });
  });

  it("cancels the drag with Escape", () => {
    const { onMove } = renderSidebar();
    const source = row("free-1");
    document.elementFromPoint = vi.fn(() => row("Prod"));

    fireEvent.pointerDown(source, { button: 0, buttons: 1, pointerId: 1, clientX: 10, clientY: 10 });
    fireEvent.pointerMove(source, { buttons: 1, pointerId: 1, clientX: 40, clientY: 60 });
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.pointerUp(source, { button: 0, buttons: 0, pointerId: 1, clientX: 40, clientY: 60 });

    expect(onMove).not.toHaveBeenCalled();
  });
});

describe('Sidebar "+" menus (issue #1619)', () => {
  const plus = (name: string) =>
    screen.getByRole("button", { name: testI18n.t("sidebar.addTo", { name }) });
  const entry = (key: "addServer" | "addGroup") =>
    screen.getByRole("menuitem", { name: testI18n.t(`sidebar.${key}`) });

  it("creates a server and a group in the group of its + button", () => {
    const { onSelect } = renderSidebar();
    fireEvent.click(plus("Prod"));
    fireEvent.click(entry("addServer"));
    expect(onSelect).toHaveBeenLastCalledWith({ kind: "newServer", groupId: "g-prod" });
    fireEvent.click(plus("Web"));
    fireEvent.click(entry("addGroup"));
    expect(onSelect).toHaveBeenLastCalledWith({ kind: "newGroup", parentId: "g-web" });
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("the header has one + button (no + Group / + Server) that creates at the top level", () => {
    const { onSelect } = renderSidebar({ kind: "group", id: "g-web" });
    expect(screen.queryByRole("button", { name: /^\+ / })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: testI18n.t("sidebar.addTopLevel") }));
    fireEvent.click(entry("addServer"));
    expect(onSelect).toHaveBeenLastCalledWith({ kind: "newServer", groupId: null });
    fireEvent.click(screen.getByRole("button", { name: testI18n.t("sidebar.addTopLevel") }));
    fireEvent.click(entry("addGroup"));
    expect(onSelect).toHaveBeenLastCalledWith({ kind: "newGroup", parentId: null });
  });

  it("clicking + neither selects, toggles nor starts a drag", () => {
    const { onSelect } = renderSidebar();
    const row = screen.getByRole("treeitem", { name: /^Prod/ });
    fireEvent.pointerDown(plus("Prod"), { button: 0, pointerId: 1, clientX: 5, clientY: 5 });
    fireEvent.pointerMove(plus("Prod"), { buttons: 1, pointerId: 1, clientX: 90, clientY: 90 });
    fireEvent.click(plus("Prod"));
    expect(onSelect).not.toHaveBeenCalled();
    expect(row).toHaveAttribute("aria-expanded", "true");
    expect(screen.queryByText(testI18n.t("treeDrag.rootDropZone"))).toBeNull();
  });

  it("a right-click on a group row opens the same menu at the pointer", () => {
    const { onSelect } = renderSidebar();
    fireEvent.contextMenu(screen.getByRole("treeitem", { name: /^Web/ }), { clientX: 30, clientY: 40 });
    expect(screen.getByRole("menu")).toBeInTheDocument();
    fireEvent.click(entry("addServer"));
    expect(onSelect).toHaveBeenLastCalledWith({ kind: "newServer", groupId: "g-web" });
  });

  it("a right-click on a server row opens a menu with Duplicate only (issue #1620)", () => {
    const { onDuplicate } = renderSidebar();
    fireEvent.contextMenu(screen.getByRole("treeitem", { name: /prod-1/ }), { clientX: 30, clientY: 40 });
    expect(screen.getAllByRole("menuitem").map((i) => i.textContent)).toEqual([testI18n.t("serverForm.duplicate")]);
    fireEvent.click(screen.getByRole("menuitem", { name: testI18n.t("serverForm.duplicate") }));
    expect(onDuplicate).toHaveBeenCalledWith("s-prod");
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("a right-click on the local server row shows no menu", () => {
    renderSidebar();
    fireEvent.contextMenu(screen.getByRole("treeitem", { name: /Localhost/ }), { clientX: 30, clientY: 40 });
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("opens with focus on the first entry, arrow keys move, Escape returns focus to +", () => {
    renderSidebar();
    const button = plus("Prod");
    button.focus();
    fireEvent.click(button);
    expect(entry("addServer")).toHaveFocus();
    fireEvent.keyDown(entry("addServer"), { key: "ArrowDown" });
    expect(entry("addGroup")).toHaveFocus();
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
    expect(button).toHaveFocus();
  });

  describe("re-targeting an open menu (issue #1624)", () => {
    /** Opens the menu from Prod's +, moves focus off the first entry. */
    function openFromProd() {
      renderSidebar();
      fireEvent.click(plus("Prod"));
      fireEvent.keyDown(entry("addServer"), { key: "ArrowDown" });
      expect(entry("addGroup")).toHaveFocus();
    }

    it("another group's + focuses the first entry; Escape returns to that +", () => {
      openFromProd();
      const second = plus("Web");
      second.focus();
      fireEvent.click(second);
      expect(entry("addServer")).toHaveFocus();
      fireEvent.keyDown(document, { key: "Escape" });
      expect(screen.queryByRole("menu")).toBeNull();
      expect(second).toHaveFocus();
    });

    it("the header + does the same", () => {
      openFromProd();
      const header = screen.getByRole("button", {
        name: testI18n.t("sidebar.addTopLevel"),
      });
      header.focus();
      fireEvent.click(header);
      expect(entry("addServer")).toHaveFocus();
      fireEvent.keyDown(document, { key: "Escape" });
      expect(header).toHaveFocus();
    });

    it("a right-click on another group focuses the first entry of the new menu", () => {
      openFromProd();
      fireEvent.contextMenu(screen.getByRole("treeitem", { name: /^Web/ }), {
        clientX: 30,
        clientY: 40,
      });
      expect(entry("addServer")).toHaveFocus();
    });

    it("clicking the same + again still closes the menu", () => {
      renderSidebar();
      fireEvent.click(plus("Prod"));
      fireEvent.click(plus("Prod"));
      expect(screen.queryByRole("menu")).toBeNull();
    });
  });
});

describe("Sidebar tree entries are keyboard-operable (issue #112)", () => {
  // Native Buttons lösen Enter/Leertaste selbst als Klick aus — jsdom
  // simuliert diese Aktivierung nicht, darum prüft der Test das Element.
  it("renders groups and servers as tree items that select on click", () => {
    const { onSelect } = renderSidebar();

    const groupEntry = screen.getByRole("treeitem", { name: /Prod/ });
    const serverEntry = screen.getByRole("treeitem", { name: /free-1/ });
    for (const entry of [groupEntry, serverEntry]) {
      expect(entry.getAttribute("role")).toBe("treeitem");
    }

    fireEvent.click(groupEntry);
    expect(onSelect).toHaveBeenLastCalledWith({ kind: "group", id: "g-prod" });
    fireEvent.click(serverEntry);
    expect(onSelect).toHaveBeenLastCalledWith({ kind: "server", id: "s-free" });
  });
});

describe("Sidebar not-usable servers (issue #100)", () => {
  it("lists a not-usable server in its group and selects it as such, not as a server", () => {
    const onSelect = vi.fn();
    render(
      <I18nextProvider i18n={testI18n}>
        <Sidebar
          groups={groups}
          servers={servers}
          unusableServers={[
            {
              id: "u-1",
              name: "newer-1",
              host: "h",
              groupId: "g-prod",
              reason: "unknown_auth_method",
            },
          ]}
          selection={null}
          onSelect={onSelect}
          onImportSshConfig={vi.fn()}
          onExportSshConfig={vi.fn()}
          onMove={vi.fn()}
        />
      </I18nextProvider>,
    );

    const entry = screen.getByTestId("unusable-server-entry");
    expect(entry).toHaveTextContent("newer-1");
    expect(entry).toHaveTextContent("Nicht nutzbar");
    fireEvent.click(entry);
    expect(onSelect).toHaveBeenCalledWith({ kind: "unusableServer", id: "u-1" });
  });
});

describe("Sidebar tree arrow-key navigation (issue #425)", () => {
  const items = () => screen.getAllByRole("treeitem");

  it("is a single Tab stop (roving tabindex)", () => {
    renderSidebar();
    const stops = items().filter((i) => i.getAttribute("tabindex") === "0");
    expect(items().length).toBeGreaterThan(2);
    expect(stops).toHaveLength(1);
  });

  it("moves with Up/Down/Home/End without wrapping, and moves the tab stop", () => {
    renderSidebar();
    const rows = items();
    rows[0].focus();
    fireEvent.keyDown(rows[0], { key: "ArrowUp" });
    expect(document.activeElement).toBe(rows[0]);
    fireEvent.keyDown(rows[0], { key: "ArrowDown" });
    expect(document.activeElement).toBe(rows[1]);
    expect(rows[1].getAttribute("tabindex")).toBe("0");
    expect(rows[0].getAttribute("tabindex")).toBe("-1");
    fireEvent.keyDown(rows[1], { key: "End" });
    const last = rows[rows.length - 1];
    expect(document.activeElement).toBe(last);
    fireEvent.keyDown(last, { key: "ArrowDown" });
    expect(document.activeElement).toBe(last);
    fireEvent.keyDown(last, { key: "Home" });
    expect(document.activeElement).toBe(rows[0]);
  });

  it("activates the focused row with Enter", () => {
    const { onSelect } = renderSidebar();
    const row = items()[0];
    fireEvent.keyDown(row, { key: "Enter" });
    expect(onSelect).toHaveBeenCalledTimes(1);
  });
});

describe("Sidebar row icons (issue #1363)", () => {
  it("shows the folder icon for groups, the server icon for servers and the local icon for the local pseudo-server", () => {
    renderSidebar();
    const iconOf = (text: string) =>
      row(text).closest("[data-tree-key]")?.querySelector('svg[data-icon^="folder"], svg[data-icon="server"], svg[data-icon="local"]')?.getAttribute("data-icon");
    expect(iconOf("Prod")).toBe("folder-open");
    expect(iconOf("prod-1")).toBe("server");
    expect(iconOf("Localhost")).toBe("local");
    // Decorative: the row's accessible name is just the text.
    expect(row("Localhost").closest("[data-tree-key]")?.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");
  });
});

describe("Sidebar header, footer and collapsible groups (issue #1368)", () => {
  const treeItem = (name: string) => screen.getByRole("treeitem", { name: new RegExp(name) });

  it("has a Servers label row with one + button and an Import / Export footer with icons", () => {
    renderSidebar();
    expect(screen.getByText("Server", { selector: ".text-label" })).toBeInTheDocument();
    for (const icon of ["import", "export"]) {
      expect(document.querySelector(`svg[data-icon="${icon}"]`)).not.toBeNull();
    }
  });

  it("shows an item count on a group and marks the local server with a badge", () => {
    renderSidebar();
    // Prod: one server + one subgroup.
    expect(treeItem("Prod").querySelector('[data-testid="group-count"]')).toHaveTextContent("2");
    expect(treeItem("Localhost")).toHaveTextContent("Lokal");
  });

  it("collapses and expands a group with the chevron (mouse) and sets aria-expanded", () => {
    const { onSelect } = renderSidebar();
    expect(treeItem("Prod")).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("treeitem", { name: /prod-1/ })).toBeInTheDocument();
    fireEvent.click(treeItem("Prod").querySelector('[data-testid="group-chevron"]') as HTMLElement);
    expect(treeItem("Prod")).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("treeitem", { name: /prod-1/ })).toBeNull();
    // The chevron only toggles; it does not open the group form.
    expect(onSelect).not.toHaveBeenCalled();
    fireEvent.click(treeItem("Prod").querySelector('[data-testid="group-chevron"]') as HTMLElement);
    expect(screen.getByRole("treeitem", { name: /prod-1/ })).toBeInTheDocument();
  });

  it("collapses with ArrowLeft, expands with ArrowRight and moves to the parent / first child", () => {
    renderSidebar();
    const prod = treeItem("Prod");
    prod.focus();
    fireEvent.keyDown(prod, { key: "ArrowLeft" });
    expect(treeItem("Prod")).toHaveAttribute("aria-expanded", "false");
    fireEvent.keyDown(treeItem("Prod"), { key: "ArrowRight" });
    expect(treeItem("Prod")).toHaveAttribute("aria-expanded", "true");
    fireEvent.keyDown(treeItem("Prod"), { key: "ArrowRight" });
    expect(document.activeElement).toBe(treeItem("Web"));
    fireEvent.keyDown(treeItem("Web"), { key: "ArrowLeft" });
    // Web is an expanded (empty) group: first Left collapses it, second goes to the parent.
    fireEvent.keyDown(treeItem("Web"), { key: "ArrowLeft" });
    expect(document.activeElement).toBe(treeItem("Prod"));
  });

  it("expands the collapsed group of a newly selected server", () => {
    const view = (selection: Selection | null) => (
      <I18nextProvider i18n={testI18n}>
        <Sidebar
          groups={groups}
          servers={servers}
          selection={selection}
          onSelect={vi.fn()}
          onImportSshConfig={vi.fn()}
          onExportSshConfig={vi.fn()}
          onMove={vi.fn()}
        />
      </I18nextProvider>
    );
    const { rerender } = render(view(null));
    fireEvent.click(treeItem("Prod").querySelector('[data-testid="group-chevron"]') as HTMLElement);
    expect(screen.queryByRole("treeitem", { name: /prod-1/ })).toBeNull();
    rerender(view({ kind: "server", id: "s-prod" }));
    expect(screen.getByRole("treeitem", { name: /prod-1/ })).toBeInTheDocument();
    // Collapsing again with the same selection sticks.
    fireEvent.click(treeItem("Prod").querySelector('[data-testid="group-chevron"]') as HTMLElement);
    expect(screen.queryByRole("treeitem", { name: /prod-1/ })).toBeNull();
  });
});
