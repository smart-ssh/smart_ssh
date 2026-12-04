// Issue #1628: chevron button at the end of the session tab strip (wide layout).
// It opens a dropdown that lists every tab - the main views, the settings and all
// open sessions - so a tab scrolled out of the strip stays reachable. The entries
// come from the same data as the tabs (`MAIN_TAB_ENTRIES`, `SessionTabParts`).
import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { MAIN_TAB_ENTRIES, MAIN_TAB_ICONS, type MainTab } from "../lib/navEntries";
import type { SessionTab } from "../hooks/useSessionTabs";
import { SessionTabContent, tabDisplayLabel } from "./SessionTabParts";
import { Button, Icon, Menu, MenuSeparator } from "./ui";

/** What the main area currently shows. */
export type ShownView = { kind: "main"; tab: MainTab } | { kind: "settings" } | { kind: "session"; sessionId: string };

interface TabOverviewMenuProps {
  tabs: SessionTab[];
  shown: ShownView;
  onSelectMainTab: (tab: MainTab) => void;
  onOpenSettings: () => void;
  onSwitch: (sessionId: string) => void;
}

function Entry({ current, onClick, children }: { current: boolean; onClick: () => void; children: React.ReactNode }) {
  return (
    <Button
      variant="bare"
      type="button"
      role="menuitem"
      aria-current={current ? "page" : undefined}
      onClick={onClick}
      className={`flex w-full items-center gap-2 px-3 py-1.5 text-left focus-ring-inset ${
        current ? "bg-accent/16 text-accent-fg-soft" : "text-fg-soft hover:bg-accent/14"
      }`}
    >
      {children}
    </Button>
  );
}

export function TabOverviewMenu({ tabs, shown, onSelectMainTab, onOpenSettings, onSwitch }: TabOverviewMenuProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const close = () => setOpen(false);
  const pick = (action: () => void) => () => {
    setOpen(false);
    action();
  };

  return (
    <>
      {/* No `data-tauri-drag-region`: the button must stay clickable. */}
      <Button
        variant="bare"
        ref={buttonRef}
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t("sessionTabs.allTabs")}
        title={t("sessionTabs.allTabs")}
        data-testid="tab-overview-button"
        onClick={(e) => {
          // WebKit on macOS does not focus a clicked button; the focus return needs it.
          e.currentTarget.focus();
          // The open menu closes on a click outside it; this click is not one (it toggles).
          e.stopPropagation();
          setOpen((o) => !o);
        }}
        className="focus-ring inline-flex h-full w-8 shrink-0 items-center justify-center border-l border-l-border text-fg-subtle hover:bg-surface-raised hover:text-fg"
      >
        <Icon name="chev-d" size={14} />
      </Button>
      {open && (
        <Menu
          label={t("sessionTabs.allTabs")}
          anchor={() => buttonRef.current ?? { x: 0, y: 0 }}
          align="end"
          onClose={close}
          returnFocusTo={() => buttonRef.current}
          className="z-30 w-72"
        >
          {MAIN_TAB_ENTRIES.map((entry) => (
            <Entry
              key={entry.id}
              current={shown.kind === "main" && shown.tab === entry.id}
              onClick={pick(() => onSelectMainTab(entry.id))}
            >
              <Icon name={MAIN_TAB_ICONS[entry.id]} size={14} />
              {t(entry.labelKey)}
            </Entry>
          ))}
          <Entry current={shown.kind === "settings"} onClick={pick(onOpenSettings)}>
            <Icon name="sliders" size={14} />
            {t("settings.title")}
          </Entry>
          {tabs.length > 0 && <MenuSeparator />}
          {tabs.map((tab) => {
            const label = tabDisplayLabel(tab, t);
            return (
              <Entry
                key={tab.sessionId}
                current={shown.kind === "session" && shown.sessionId === tab.sessionId}
                onClick={pick(() => onSwitch(tab.sessionId))}
              >
                <SessionTabContent tab={tab} t={t} label={label} labelClass="min-w-0 flex-1 truncate font-mono" />
              </Entry>
            );
          })}
        </Menu>
      )}
    </>
  );
}
