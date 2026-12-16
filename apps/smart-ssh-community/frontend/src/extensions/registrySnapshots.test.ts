import { afterEach, describe, expect, it } from "vitest";
import * as registry from "./registry";

function Noop() {
  return null;
}

/** One row per registry slot. `register(id, variant)` registers an entry; a
 * different `variant` under the same id is a replace with a new object. */
interface SlotCase {
  name: string;
  list: () => readonly unknown[];
  /** Name of the exported list function; used to detect slots missing here. */
  listName: string;
  register: (id: string, variant: number) => void;
  /** Absent for slots that have no unregister function (register and replace only). */
  unregister?: (id: string) => void;
}

const SLOTS: SlotCase[] = [
  {
    name: "server form sections",
    listName: "listServerFormSections",
    list: registry.listServerFormSections,
    register: (id) => registry.registerServerFormSection({ id, component: Noop }),
  },
  {
    name: "server settings tabs",
    listName: "listServerSettingsTabs",
    list: registry.listServerSettingsTabs,
    register: (id, order) =>
      registry.registerServerSettingsTab({ id, label: id, order, component: Noop }),
    unregister: registry.unregisterServerSettingsTab,
  },
  {
    name: "session header items",
    listName: "listSessionHeaderItems",
    list: registry.listSessionHeaderItems,
    register: (id, order) => registry.registerSessionHeaderItem({ id, order, component: Noop }),
    unregister: registry.unregisterSessionHeaderItem,
  },
  {
    name: "group form sections",
    listName: "listGroupFormSections",
    list: registry.listGroupFormSections,
    register: (id) => registry.registerGroupFormSection({ id, component: Noop }),
  },
  {
    name: "Manage views",
    listName: "listManageViews",
    list: registry.listManageViews,
    register: (id) => registry.registerManageView({ id, label: id, component: Noop }),
    unregister: registry.unregisterManageView,
  },
  {
    name: "AI provider kinds",
    listName: "listAiProviderKinds",
    list: registry.listAiProviderKinds,
    register: (id) =>
      registry.registerAiProviderKind({
        id,
        label: id,
        needsCredential: false,
        defaultSettings: {},
        SettingsForm: Noop,
      }),
  },
  {
    name: "settings sections",
    listName: "listSettingsSections",
    list: registry.listSettingsSections,
    register: (id) => registry.registerSettingsSection({ id, component: Noop }),
    unregister: registry.unregisterSettingsSection,
  },
  {
    name: "document actions",
    listName: "listDocumentActions",
    list: registry.listDocumentActions,
    register: (id) => registry.registerDocumentAction({ id, label: id, onInvoke: () => {} }),
    unregister: registry.unregisterDocumentAction,
  },
  {
    name: "first-run notices",
    listName: "listFirstRunNoticeExtensions",
    list: registry.listFirstRunNoticeExtensions,
    register: (id, order) =>
      registry.registerFirstRunNoticeExtension({ id, order, Component: Noop }),
    unregister: registry.unregisterFirstRunNoticeExtension,
  },
  {
    name: "composer actions",
    listName: "listComposerActions",
    list: registry.listComposerActions,
    register: (id) =>
      registry.registerComposerAction({ id, label: id, icon: null, onInvoke: () => {} }),
    unregister: registry.unregisterComposerAction,
  },
  {
    name: "composer drop handlers",
    listName: "listComposerDropHandlers",
    list: registry.listComposerDropHandlers,
    register: (id) => registry.registerComposerDropHandler(id, () => {}),
    unregister: registry.unregisterComposerDropHandler,
  },
];

afterEach(() => {
  registry.resetRegistryForTests();
  registry.resetComposerRegistryForTests();
});

describe("registry slot snapshots", () => {
  it("the table covers every exported slot list function", () => {
    // `listSettingsSectionsForCategory` is a filtered view, not a slot.
    const exported = Object.keys(registry)
      .filter((k) => k.startsWith("list") && k !== "listSettingsSectionsForCategory")
      .sort();
    expect(SLOTS.map((s) => s.listName).sort()).toEqual(exported);
    expect(SLOTS).toHaveLength(11);
  });

  describe.each(SLOTS)("$name", (slot) => {
    it("keeps the list reference without a change", () => {
      const empty = slot.list();
      expect(slot.list()).toBe(empty);
      slot.register("a", 0);
      const filled = slot.list();
      expect(filled).not.toBe(empty);
      expect(slot.list()).toBe(filled);
    });

    it("returns a new reference after register and after replace (same id)", () => {
      const before = slot.list();
      slot.register("a", 0);
      const afterRegister = slot.list();
      expect(afterRegister).not.toBe(before);
      expect(afterRegister).toHaveLength(1);

      slot.register("a", 1);
      const afterReplace = slot.list();
      expect(afterReplace).not.toBe(afterRegister);
      expect(afterReplace).toHaveLength(1);
      expect(slot.list()).toBe(afterReplace);
    });

    // Slots without an unregister function (server form sections, group form
    // sections, AI provider kinds) are covered for register and replace only.
    const withUnregister = slot.unregister ? it : it.skip;
    withUnregister("returns a new reference after unregister of a known id", () => {
      slot.register("a", 0);
      slot.register("b", 0);
      const before = slot.list();
      slot.unregister!("a");
      const after = slot.list();
      expect(after).not.toBe(before);
      expect(after).toHaveLength(1);
      expect(slot.list()).toBe(after);
    });

    withUnregister("keeps the reference after unregister of an unknown id", () => {
      slot.register("a", 0);
      const before = slot.list();
      slot.unregister!("missing");
      expect(slot.list()).toBe(before);
    });
  });
});
