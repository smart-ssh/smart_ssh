import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { AppHeader } from "./components/AppHeader";
import { FilterRulesView } from "./components/FilterRulesView";
import { ManagementView } from "./components/ManagementView";
import type { Selection } from "./components/Sidebar";
import { NoteShrinkSuggestionToast } from "./components/NoteShrinkSuggestionToast";
import { NoteSuggestionToast } from "./components/NoteSuggestionToast";
import { Button } from "./components/ui";
import { ToastHost } from "./components/ToastHost";
import { AuthPromptHost } from "./components/AuthPromptHost";
import { HostKeyPromptHost } from "./components/HostKeyPromptHost";
import { ServerList, serverSessionMarkers, type ServerMarker } from "./components/ServerList";
import { NarrowSlotProvider } from "./lib/narrowSlot";
import { NarrowHeaderNav } from "./components/NarrowHeaderNav";
import { SessionTabBar } from "./components/SessionTabBar";
import { TabOverviewMenu } from "./components/TabOverviewMenu";
import { ConnectingTabView } from "./components/ConnectingTabView";
import { SessionView } from "./components/SessionView";
import { SettingsScreen, type SettingsNavState } from "./components/SettingsScreen";
import { FeatureLockedDialog } from "./extensions/FeatureLockedDialog";
import { QuitConfirmDialog } from "./components/activities/QuitConfirmDialog";
import { commandErrorMessage, listAiProviders } from "./api/api";
import {
  subscribeRequestResumeChatSession,
  subscribeRequestOpenFilterRule,
  subscribeRequestServerNoteEdit,
  type ResumeChatSessionRequest,
} from "./buses/navigationBus";
import { useIsNarrow } from "./hooks/useIsNarrow";
import { type MainTab } from "./lib/navEntries";
import { useSessionTabs } from "./hooks/useSessionTabs";


type Tab = MainTab;

function App() {
  const [tab, setTab] = useState<Tab>("connect");
  // Issue #1627: the settings are a top-level view next to the main tabs
  // (not a dialog). `settingsShown` wins over the tab and the session.
  const [settingsShown, setSettingsShown] = useState(false);
  // Issue #1628: bumped when a session is chosen in the tab overview menu (reveals its tab).
  const [revealRequest, setRevealRequest] = useState(0);
  // Kept here so the chosen category survives a switch away and back.
  const [settingsNav, setSettingsNav] = useState<SettingsNavState>({ activeId: null, narrowView: "list" });
  // Issue #1461: title-bar slot for the narrow session actions.
  const [narrowSlot, setNarrowSlot] = useState<HTMLElement | null>(null);
  const narrowSlotValue = useMemo(() => ({ slot: narrowSlot, setSlot: setNarrowSlot }), [narrowSlot]);
  const openSettings = () => setSettingsShown(true);
  const narrow = useIsNarrow();
  const [hasActiveProvider, setHasActiveProvider] = useState<boolean | null>(null);
  // Spec 0057, §4.2 (Etappe 4): "Mache ich selbst" springt zur
  // Server-Bearbeitung — s. `navigationBus.ts`-Doc-Kommentar. Lebt hier
  // (statt in `MainScreen`, das `tab` selbst hält), weil auch
  // `activeSessionId` (unten, aus `useSessionTabs`) hier auf `null` gesetzt
  // werden muss, um überhaupt zu `MainScreen`/`ManagementView` zu wechseln.
  const [pendingNoteEditSelection, setPendingNoteEditSelection] = useState<Selection | null>(
    null,
  );
  const {
    tabs: sessionTabs,
    activeSessionId,
    retryConnect,
    findExistingSessionId,
    switchTo: switchToRaw,
    startConnect: startConnectRaw,
    markActionSettled,
    requestCloseTab,
  } = useSessionTabs();

  // Every navigation to a session or the overview leaves the settings view.
  const switchTo = useCallback(
    (sessionId: string | null) => {
      setSettingsShown(false);
      switchToRaw(sessionId);
    },
    [switchToRaw],
  );
  const startConnect = useCallback(
    (...args: Parameters<typeof startConnectRaw>) => {
      setSettingsShown(false);
      return startConnectRaw(...args);
    },
    [startConnectRaw],
  );
  // The session that is actually shown: none while the settings are.
  const shownSessionId = settingsShown ? null : activeSessionId;

  // Issue #611: an extension asks to resume a saved chat session. An open
  // tab of the server wins (Spec 0017 §3); otherwise the overview takes the
  // request and runs the picker's resume path (first-run gate, connecting tab).
  const [resumeRequest, setResumeRequest] = useState<ResumeChatSessionRequest | null>(null);
  useEffect(
    () =>
      subscribeRequestResumeChatSession((request) => {
        const existing = findExistingSessionId(request.serverId);
        if (existing) {
          switchTo(existing);
          return;
        }
        switchTo(null);
        setTab("connect");
        setResumeRequest(request);
      }),
    [findExistingSessionId, switchTo],
  );

  // Issue #692: "Connect" in a server's settings. An open (or connecting)
  // tab wins; otherwise the overview runs the same flow as a click on the
  // server in the list (first-run notice, session picker, connecting tab).
  const [connectRequest, setConnectRequest] = useState<{ serverId: string } | null>(null);
  const requestConnect = useCallback(
    (serverId: string) => {
      const existing = findExistingSessionId(serverId);
      if (existing) {
        switchTo(existing);
        return;
      }
      switchTo(null);
      setTab("connect");
      setConnectRequest({ serverId });
    },
    [findExistingSessionId, switchTo],
  );

  useEffect(
    () =>
      subscribeRequestServerNoteEdit((serverId) => {
        switchTo(null);
        setTab("manage");
        setPendingNoteEditSelection({ kind: "server", id: serverId });
      }),
    [switchTo],
  );

  // Issue #696: a chat card opens one rule in the filter rules tab.
  const [pendingRuleSelection, setPendingRuleSelection] = useState<string | null>(null);
  useEffect(
    () =>
      subscribeRequestOpenFilterRule((ruleId) => {
        switchTo(null);
        setTab("rules");
        setPendingRuleSelection(ruleId);
      }),
    [switchTo],
  );

  /** Spec 0069, Teil C1 (BL-0082): "Ersten Server anlegen" im
   * Einstiegs-Block von `ServerList` — derselbe `pendingNoteEditSelection`-
   * Mechanismus wie oben (Spec 0057, §4.2), hier nur mit `newServer` statt
   * `server`. Kein `switchTo(null)` nötig: `ServerList` ist ohnehin nur
   * sichtbar, wenn kein Session-Tab aktiv ist (s. `activeSessionId === null`-
   * Zweig unten).
   * (Issue #978: das „+" an Gruppenzeilen gibt es nicht mehr.) */
  const handleCreateServerInGroup = (groupId: string | null) => {
    setSettingsShown(false);
    setTab("manage");
    setPendingNoteEditSelection({ kind: "newServer", groupId });
  };
  const handleCreateFirstServer = () => handleCreateServerInGroup(null);

  const refreshProviderStatus = () => {
    listAiProviders()
      .then((providers) => setHasActiveProvider(providers.some((p) => p.isActive)))
      .catch((err) => {
        // Nur fürs Hinweis-Banner relevant — ein Fehler hier soll nicht die
        // ganze Seite blockieren, `AiProviderSettings` zeigt eigene Fehler
        // ohnehin selbst an.
        console.error(commandErrorMessage(err));
      });
  };

  useEffect(refreshProviderStatus, []);

  // Spec 0017, Abschnitt 3: `Cmd`/`Ctrl+W` schließt den aktiven Tab,
  // `Cmd`/`Ctrl+Tab` wechselt zum nächsten, `Cmd`/`Ctrl+1..9` springt direkt
  // zum n-ten Tab. `Cmd+Tab` wird auf macOS vom Betriebssystem selbst als
  // App-Wechsler abgefangen und erreicht den Webview nie — auf
  // Windows/Linux (`Ctrl+Tab`, kein OS-reserviertes Kürzel dort) funktioniert
  // der Handler wie vorgesehen; auf macOS bleiben `Cmd+W`/`Cmd+1..9` als
  // Alternative.
  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if (!e.metaKey && !e.ctrlKey) return;
      if (e.key === "w" || e.key === "W") {
        if (!shownSessionId) return;
        e.preventDefault();
        requestCloseTab(shownSessionId);
        return;
      }
      if (e.key === "Tab") {
        if (sessionTabs.length === 0) return;
        e.preventDefault();
        const currentIndex = sessionTabs.findIndex((t) => t.sessionId === shownSessionId);
        const nextIndex = (currentIndex + 1) % sessionTabs.length;
        switchTo(sessionTabs[nextIndex].sessionId);
        return;
      }
      if (/^[1-9]$/.test(e.key)) {
        const target = sessionTabs[Number(e.key) - 1];
        if (!target) return;
        e.preventDefault();
        switchTo(target.sessionId);
      }
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [sessionTabs, shownSessionId, requestCloseTab, switchTo]);

  const connectingServerIds = new Set(
    sessionTabs.filter((t) => t.phase === "connecting").map((t) => t.serverId),
  );

  const serverMarkers = serverSessionMarkers(sessionTabs);

  return (
    // Spec 0010, Abschnitt 2, Punkt 6: die Benachrichtigung muss auch dann
    // noch ankommen, wenn der Nutzer den Session-Screen bereits verlassen
    // hat — als einziger, stets gemounteter Listener auf dieser äußersten
    // Ebene statt dupliziert an einen der beiden Zweige unten gebunden
    // (das würde bei jedem Wechsel zwischen Session-/Tab-Ansicht einen
    // unnötigen Remount auslösen).
    // Bewusst KEIN `select-none` auf dieser Ebene (s. Spec 0016, Abschnitt
    // 3, Untersuchung Textmarkierung): `user-select: none` vererbt sich auf
    // alle Kindelemente ohne expliziten Gegen-`select-text` — ein
    // `select-none` hier hätte Text im gesamten Chat-/Terminal-/
    // Notizbereich unmarkierbar gemacht. `AppHeader` trägt bereits sein
    // eigenes, korrekt auf die Titelleisten-Drag-Region begrenztes
    // `select-none` (Spec 0014).
    <NarrowSlotProvider value={narrowSlotValue}>
    <div className="flex h-[var(--app-vh,100vh)] flex-col bg-surface text-fg overflow-hidden">
      <AppHeader
        mainNav={{
          active: shownSessionId === null && !settingsShown ? tab : null,
          onSelect: (next) => {
            switchTo(null);
            setTab(next);
          },
        }}
        settingsActive={settingsShown}
        onOpenSettings={openSettings}
      >
        {narrow ? (
          <NarrowHeaderNav
            tabs={sessionTabs}
            activeSessionId={shownSessionId}
            settingsShown={settingsShown}
            tab={tab}
            onSelectMainTab={(next) => {
              switchTo(null);
              setTab(next);
            }}
            onSwitch={switchTo}
            onRequestClose={requestCloseTab}
            onOpenSettings={openSettings}
          />
        ) : (
          <>
          <SessionTabBar
            tabs={sessionTabs}
            activeSessionId={shownSessionId}
            onSwitch={switchTo}
            onRequestClose={requestCloseTab}
            onOpenConnect={() => {
              switchTo(null);
              setTab("connect");
            }}
            onNewSession={startConnect}
            revealRequest={revealRequest}
          />
          {/* Issue #1628: always there, also with no open session. */}
          <TabOverviewMenu
            tabs={sessionTabs}
            shown={
              settingsShown
                ? { kind: "settings" }
                : shownSessionId !== null
                  ? { kind: "session", sessionId: shownSessionId }
                  : { kind: "main", tab }
            }
            onSelectMainTab={(next) => {
              switchTo(null);
              setTab(next);
            }}
            onOpenSettings={openSettings}
            onSwitch={(id) => {
              switchTo(id);
              setRevealRequest((n) => n + 1);
            }}
          />
          </>
        )}
      </AppHeader>
      <NoteSuggestionToast />
      <NoteShrinkSuggestionToast />
      <ToastHost />
      {/* Issue #12 / ADR 0104: Host-Key-Abfragen kommen auch für vom
       * Backend ausgelöste Verbindungen (z. B. MCP) — daher hier, stets
       * gemountet, statt in `ServerList`, das nur im "Verbinden"-Tab lebt. */}
      <HostKeyPromptHost />
      <AuthPromptHost />

      {/* Spec 0017, Abschnitt 4: jede offene Session bleibt gemountet
       * (eigener Chat-Verlauf, eigene xterm.js-Instanz samt Scrollback,
       * eigener Bestätigungsdialog-/Prompt-Historie-Zustand lebt bereits
       * lokal in `ChatPanel`/`TerminalView`) — nur per CSS ausgeblendet,
       * statt beim Tab-Wechsel neu gemountet zu werden. Ein Unmount würde
       * die xterm-Instanz samt Scrollback und den gesamten Chat-Verlauf
       * verwerfen, sobald der Nutzer zu einem anderen Tab wechselt. */}
      {sessionTabs.map((sessionTab) => (
        <div
          key={sessionTab.sessionId}
          className={
            sessionTab.sessionId === shownSessionId ? "flex flex-1 min-h-0 flex-col" : "hidden"
          }
        >
          {sessionTab.phase !== "connected" ? (
            <ConnectingTabView
              tab={sessionTab}
              isActiveTab={sessionTab.sessionId === shownSessionId}
              onRetry={() => retryConnect(sessionTab.sessionId)}
              onClose={() => requestCloseTab(sessionTab.sessionId)}
            />
          ) : (
          <SessionView
            sessionId={sessionTab.sessionId}
            serverName={sessionTab.serverName}
            serverId={sessionTab.serverId}
            mcp={sessionTab.mcp}
            onRequestClose={() => requestCloseTab(sessionTab.sessionId)}
            onActionSettled={markActionSettled}
            isActiveTab={sessionTab.sessionId === shownSessionId}
          />
          )}
        </div>
      ))}

      <div className={shownSessionId === null && !settingsShown ? "flex flex-1 min-h-0 flex-col" : "hidden"}>
        <MainScreen
          tab={tab}
          openSettings={openSettings}
          hasActiveProvider={hasActiveProvider}
          findExistingSessionId={findExistingSessionId}
          onSwitchToExistingTab={switchTo}
          onStartConnect={startConnect}
          connectingServerIds={connectingServerIds}
          serverMarkers={serverMarkers}
          resumeRequest={resumeRequest}
          onResumeRequestConsumed={() => setResumeRequest(null)}
          connectRequest={connectRequest}
          onConnectRequestConsumed={() => setConnectRequest(null)}
          onRequestConnect={requestConnect}
          pendingNoteEditSelection={pendingNoteEditSelection}
          onNoteEditSelectionConsumed={() => setPendingNoteEditSelection(null)}
          pendingRuleSelection={pendingRuleSelection}
          onRuleSelectionConsumed={() => setPendingRuleSelection(null)}
          onCreateFirstServer={handleCreateFirstServer}
        />
      </div>

      {settingsShown && (
        <div className="flex flex-1 min-h-0 flex-col">
          <SettingsScreen
            nav={settingsNav}
            onNavChange={setSettingsNav}
            onProvidersChanged={refreshProviderStatus}
          />
        </div>
      )}
    </div>
    </NarrowSlotProvider>
  );
}

interface MainScreenProps {
  tab: Tab;
  openSettings: () => void;
  hasActiveProvider: boolean | null;
  /** Spec 0057, §4.2 (Etappe 4) — s. `App`s Doc-Kommentar zum
   * `navigationBus`. */
  pendingNoteEditSelection: Selection | null;
  onNoteEditSelectionConsumed: () => void;
  /** Issue #696. */
  pendingRuleSelection: string | null;
  onRuleSelectionConsumed: () => void;
  /** Issue #611. */
  resumeRequest: ResumeChatSessionRequest | null;
  onResumeRequestConsumed: () => void;
  /** Issue #692. */
  connectRequest: { serverId: string } | null;
  onConnectRequestConsumed: () => void;
  onRequestConnect: (serverId: string) => void;
  /** Issue #548. */
  onStartConnect: (server: { id: string; name: string }, resumeChatSessionId?: string) => void;
  connectingServerIds: ReadonlySet<string>;
  /** Issue #1367: status marker per server with an open session. */
  serverMarkers: ReadonlyMap<string, ServerMarker>;
  findExistingSessionId: (serverId: string) => string | undefined;
  onSwitchToExistingTab: (sessionId: string) => void;
  /** Spec 0069, Teil C1 (BL-0082). */
  onCreateFirstServer: () => void;
}

function MainScreen({
  tab,
  openSettings,
  hasActiveProvider,
  onStartConnect,
  connectingServerIds,
  serverMarkers,
  findExistingSessionId,
  onSwitchToExistingTab,
  pendingNoteEditSelection,
  onNoteEditSelectionConsumed,
  pendingRuleSelection,
  onRuleSelectionConsumed,
  resumeRequest,
  onResumeRequestConsumed,
  connectRequest,
  onConnectRequestConsumed,
  onRequestConnect,
  onCreateFirstServer,
}: MainScreenProps) {
  const { t } = useTranslation();
  // Spec 0033, Abschnitt 4: hier statt in `ServerList` selbst gehalten,
  // damit der Auf-/Zuklapp-Zustand einen Tab-Wechsel weg von "Verbinden"
  // übersteht (`ServerList` wird beim Wechsel zu "Verwalten"/"Filter-Regeln"
  // unten unmounted) — `MainScreen` bleibt für die gesamte Sitzung gemountet.
  const [collapsedGroupIds, setCollapsedGroupIds] = useState<Set<string>>(new Set());
  const toggleGroup = (groupId: string) => {
    setCollapsedGroupIds((prev) => {
      const next = new Set(prev);
      if (next.has(groupId)) {
        next.delete(groupId);
      } else {
        next.add(groupId);
      }
      return next;
    });
  };
  return (
    <div className="flex flex-1 min-h-0 flex-col bg-surface text-fg">
      {tab === "connect" ? (
        <main className="mx-auto w-full max-w-3xl flex-1 space-y-4 overflow-y-auto px-6 py-8 narrow:px-3 narrow:py-4">
          {hasActiveProvider === false && (
            <p className="rounded border border-warning-border bg-warning-subtle px-4 py-3 text-sm text-warning-fg-softer">
              {t("mainScreen.noActiveProvider")}{" "}
              <Button variant="bare"
                type="button"
                onClick={openSettings}
                className="rounded underline hover:no-underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-warning-fg-soft"
              >
                {t("mainScreen.setupProviderNow")}
              </Button>
              .
            </p>
          )}

          <section>
            <h2 className="mb-2 text-sm font-semibold uppercase tracking-wide text-fg-subtle">
              {t("mainScreen.serversHeading")}
            </h2>
            <ServerList
              onStartConnect={onStartConnect}
              connectingServerIds={connectingServerIds}
              serverMarkers={serverMarkers}
              findExistingSessionId={findExistingSessionId}
              onSwitchToExistingTab={onSwitchToExistingTab}
              collapsedGroupIds={collapsedGroupIds}
              onToggleGroup={toggleGroup}
              resumeRequest={resumeRequest}
              onResumeRequestConsumed={onResumeRequestConsumed}
              connectRequest={connectRequest}
              onConnectRequestConsumed={onConnectRequestConsumed}
              onCreateFirstServer={onCreateFirstServer}
            />
          </section>
        </main>
      ) : tab === "manage" ? (
        <ManagementView
          initialSelection={pendingNoteEditSelection}
          onInitialSelectionConsumed={onNoteEditSelectionConsumed}
          onConnect={onRequestConnect}
          collapsedGroupIds={collapsedGroupIds}
          onToggleGroup={toggleGroup}
        />
      ) : (
        <FilterRulesView
          initialRuleId={pendingRuleSelection}
          onInitialRuleConsumed={onRuleSelectionConsumed}
        />
      )}

      <FeatureLockedDialog />
      <QuitConfirmDialog />
    </div>
  );
}

export default App;
