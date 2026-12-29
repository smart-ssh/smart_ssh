// Issue #579, Spec 0113: the top-level navigation entries, shared by the
// wide layout (`MainScreen`) and the narrow burger menu so they cannot drift.
import type { TranslationKey } from "../i18nTypes";
import type { IconName } from "../components/ui";

export type MainTab = "connect" | "manage" | "rules";

export const MAIN_TAB_ENTRIES: ReadonlyArray<{ id: MainTab; labelKey: TranslationKey }> = [
  { id: "connect", labelKey: "nav.connect" },
  { id: "manage", labelKey: "nav.manage" },
  { id: "rules", labelKey: "nav.rules" },
];

/** Icons of the main entries (narrow burger menu, tab overview dropdown). */
export const MAIN_TAB_ICONS: Record<MainTab, IconName> = { connect: "plug", manage: "server", rules: "shield" };
