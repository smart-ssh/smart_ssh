import { useSyncExternalStore } from "react";
import { ErrorBoundary } from "../components/ui";
import {
  listGroupFormSections,
  listManageViews,
  listServerFormSections,
  listServerSettingsTabs,
  type ServerFormTabId,
  subscribeFormSlots,
} from "./registry";

/** Spec 0038, section 4: renders the registered sections of the server form
 * that target `tab`. Renders nothing without registrations. */
export function ServerFormSections({
  serverId,
  dirty,
  tab = "general",
}: {
  serverId: string;
  dirty: boolean;
  tab?: ServerFormTabId;
}) {
  const all = useSyncExternalStore(subscribeFormSlots, listServerFormSections);
  const sections = all.filter((s) => (s.tab ?? "general") === tab);
  return (
    <>
      {sections.map(({ id, component: Section }) => (
        <div key={id} data-extension-section={id}>
          <ErrorBoundary id={`server-form-section:${id}`} resetKeys={[serverId]}>
            <Section serverId={serverId} dirty={dirty} />
          </ErrorBoundary>
        </div>
      ))}
    </>
  );
}

/** Sections placed in a tab whose panel is not rendered by the extension
 * layer (Connection/Security of a saved server). Renders nothing, not even a
 * wrapper, when no section targets the tab; otherwise a labelled region that
 * follows the tab's visibility. */
export function ServerFormTabSections({
  serverId,
  dirty,
  tab,
  hidden,
  labelledBy,
}: {
  serverId: string;
  dirty: boolean;
  tab: ServerFormTabId;
  hidden: boolean;
  labelledBy: string;
}) {
  const all = useSyncExternalStore(subscribeFormSlots, listServerFormSections);
  if (!all.some((s) => (s.tab ?? "general") === tab)) return null;
  return (
    <section aria-labelledby={labelledBy} hidden={hidden} className="space-y-6">
      <ServerFormSections serverId={serverId} dirty={dirty} tab={tab} />
    </section>
  );
}

/** Registered server settings tabs (re-renders on later registration). */
export function useServerSettingsTabs() {
  return useSyncExternalStore(subscribeFormSlots, listServerSettingsTabs);
}

/** Renders the registered group form sections. Renders nothing without registrations. */
export function GroupFormSections({ groupId, dirty }: { groupId: string; dirty: boolean }) {
  const sections = useSyncExternalStore(subscribeFormSlots, listGroupFormSections);
  return (
    <>
      {sections.map(({ id, component: Section }) => (
        <div key={id} data-extension-section={id}>
          <ErrorBoundary id={`group-form-section:${id}`} resetKeys={[groupId]}>
            <Section groupId={groupId} dirty={dirty} />
          </ErrorBoundary>
        </div>
      ))}
    </>
  );
}

/** Registered manage views (re-renders on later registration). */
export function useManageViews() {
  return useSyncExternalStore(subscribeFormSlots, listManageViews);
}
