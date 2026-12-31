import { createPortal } from "react-dom";
import { useNarrowSlot } from "../lib/narrowSlot";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { getServer, listGroups, reconnectSession, stopAutoReconnect } from "../api/api";
import { commandErrorText } from "../api/errorCodes";
import { onAutoReconnectChanged, onConnectionStatusChanged } from "../api/events";
import type { McpSessionInfo } from "../api/types";
import { sessionTabLabel } from "../hooks/useSessionTabs";
import { loadAiSshSplitWidthPx, saveAiSshSplitWidthPx } from "../settings/layoutSettings";
import { useDragResize } from "../hooks/useDragResize";
import { useSessionAiProvider } from "../hooks/useSessionAiProvider";
import { ChatPanel } from "./ChatPanel";
import { SessionHeaderItems } from "../extensions/SessionHeaderItems";
import { useIsNarrow } from "../hooks/useIsNarrow";
import { Badge, Button, Menu, MenuItem, StatusSquare, Tabs, useTabsIdBase, type StatusTone, type TabItem, Icon, type IconName } from "./ui";
import { panelId, tabId } from "./ui/Tabs";
import { FileBrowserPanel } from "./FileBrowserPanel";
import { SessionCapabilityPanel } from "./SessionCapabilityPanel";
import { useSessionCapabilities } from "../hooks/useSessionCapabilities";
import { TerminalView, type TerminalLink } from "./TerminalView";

/** Spec 0053, Teil 2: Mindestbreiten beider Bereiche (px) — keiner darf auf
 * 0 gezogen werden. `RIGHT_PANEL_DEFAULT_WIDTH` ist der Startwert vor dem ersten Laden
 * einer Präferenz bzw. der Fallback auf zu kleinen Fenstern. */
const LEFT_PANEL_MIN_WIDTH = 360;
const RIGHT_PANEL_MIN_WIDTH = 300;
const RIGHT_PANEL_DEFAULT_WIDTH = 420;
const SPLIT_HANDLE_WIDTH = 5;

/** Fenster zu schmal, um beide Mindestbreiten gleichzeitig unterzubringen. */
function windowTooSmallForBothPanels(containerWidth: number): boolean {
  return containerWidth < LEFT_PANEL_MIN_WIDTH + RIGHT_PANEL_MIN_WIDTH + SPLIT_HANDLE_WIDTH;
}

/** Klemmt die *angezeigte* Breite des rechten (SSH-/SFTP-)Bereichs auf
 * seine Mindestbreite UND darauf, dass dem linken (KI-)Bereich mindestens
 * `LEFT_PANEL_MIN_WIDTH` bleibt. Passt das Fenster nicht einmal für beide
 * Mindestbreiten zusammen (Spec 0053, Teil 2: "auf kleinen Fenstern...
 * notfalls Fallback auf die Standardaufteilung"), wird auf
 * `RIGHT_PANEL_DEFAULT_WIDTH` zurückgefallen statt einen widersprüchlichen
 * geklemmten Zustand zu erzwingen. Nur fürs *Rendern* (`effectiveRightWidth`)
 * gedacht — s. `clampRightPanelWidthForDrag` für die Geste selbst. */
export function clampRightPanelWidthForDisplay(proposed: number, containerWidth: number): number {
  if (windowTooSmallForBothPanels(containerWidth)) {
    // Issue #580: never wider than the window — each pane gets at most half.
    return Math.max(
      0,
      Math.min(RIGHT_PANEL_DEFAULT_WIDTH, Math.floor((containerWidth - SPLIT_HANDLE_WIDTH) / 2)),
    );
  }
  const maxRightWidth = containerWidth - LEFT_PANEL_MIN_WIDTH - SPLIT_HANDLE_WIDTH;
  return Math.min(Math.max(proposed, RIGHT_PANEL_MIN_WIDTH), maxRightWidth);
}

/** Spec 0053: `preferredRightWidth` darf NIE auf `RIGHT_PANEL_DEFAULT_WIDTH`
 * gesetzt werden, nur weil das Fenster gerade zu klein ist — sonst würde
 * eine Ziehgeste im zu kleinen Fenster `preferredRightWidth` selbst (nicht
 * nur die Anzeige) auf 420 setzen und persistieren, und eine gespeicherte
 * Präferenz (z. B. 900px) ginge durch ein einziges Ruckeln am Divider in
 * einem schmalen Fenster dauerhaft verloren. Anders als
 * `clampRightPanelWidthForDisplay` lässt diese Variante die Geste im
 * zu-klein-Regime wirkungslos verpuffen (`prev` unverändert), statt die
 * Präferenz stillschweigend zu überschreiben. */
function clampRightPanelWidthForDrag(proposed: number, containerWidth: number, prev: number): number {
  if (windowTooSmallForBothPanels(containerWidth)) {
    return prev;
  }
  const maxRightWidth = containerWidth - LEFT_PANEL_MIN_WIDTH - SPLIT_HANDLE_WIDTH;
  return Math.min(Math.max(proposed, RIGHT_PANEL_MIN_WIDTH), maxRightWidth);
}

type NarrowTab = "ai" | "terminal" | "files";

interface SessionViewProps {
  sessionId: string;
  serverName: string;
  serverId: string;
  /** Spec 0017, Abschnitt 6: `disconnect(session_id)` läuft zentral in
   * `useSessionTabs.requestCloseTab` (prüft zuerst auf eine wartende
   * Bestätigung, Abschnitt 5, letzter Punkt) — `SessionView` selbst ruft
   * `disconnect()` nicht direkt auf, das "Trennen"-Element im Header
   * unten löst denselben zentralen Fluss aus wie der Schließen-Button in
   * der Tab-Leiste. */
  onRequestClose: () => void;
  /** Spec 0017, Abschnitt 5 — an `ChatPanel` durchgereicht, s. dortiger
   * Doc-Kommentar. */
  onActionSettled: (sessionId: string) => void;
  /** Spec 0020, Abschnitt 5.4: nur der aktive Tab darf auf einen
   * OS-Drag-and-Drop-Upload reagieren, s. `FileBrowserPanel.isVisible`-Doc-
   * Kommentar — jede offene Session bleibt beim Tab-Wechsel gemountet (Spec
   * 0017, Abschnitt 4), ohne dieses Flag würde ein Drop sonst gleichzeitig
   * mehrere Hintergrund-Tabs als Ziel treffen. */
  isActiveTab: boolean;
  /** Spec 0104: `null` für eine Nutzer-Sitzung. Eine MCP-Sitzung zeigt nur
   * die Aktionskarten des externen Clients (Bestätigen/Ablehnen) samt
   * Ergebnis — ohne Chat-Eingabe, Terminal und Dateibrowser. */
  mcp?: McpSessionInfo | null;
}

/**
 * Spec 0007 Abschnitt 7: Chat-Panel groß links (primärer Interaktionskanal),
 * Terminal kompakt rechts (Beobachtung/manuelle Zwischen-Eingriffe), sobald
 * eine Session steht. A session without AI (§8.4) has no chat column; terminal
 * and files take the whole width.
 */
export function SessionView({
  sessionId,
  serverName,
  serverId,
  onRequestClose,
  onActionSettled,
  isActiveTab,
  mcp = null,
}: SessionViewProps) {
  const { t } = useTranslation();
  /** Grund des Verbindungsabbruchs; `null` = noch verbunden. Gespeichert
   * wird der Grund statt des fertigen Texts, damit ein Sprachwechsel auch
   * diesen Hinweis sofort umstellt (Spec 0024, Abschnitt 4). */
  const [disconnectReason, setDisconnectReason] = useState<{ reason: string | null } | null>(null);
  // Issue #355: Zustand der Verbindung dieses Tabs — `lost` zeigt den
  // "Neu verbinden"-Knopf, `reconnecting` sperrt ihn.
  const [link, setLink] = useState<TerminalLink>("live");
  const [reconnectError, setReconnectError] = useState<string | null>(null);
  const reconnectBusy = useRef(false);
  // Issue #356: automatische Neuverbindungsversuche — `attempt` ist die
  // Nummer des laufenden bzw. nächsten Versuchs, `null` = keine laufen;
  // `gaveUp` = die Zeit ist abgelaufen.
  const [autoAttempt, setAutoAttempt] = useState<number | null>(null);
  const [gaveUp, setGaveUp] = useState(false);
  const autoActive = useRef(false);
  // Spec 0020, Abschnitt 5.1: "Terminal | Dateien"-Umschalter im rechten
  // Panel. Beide Ansichten bleiben gemountet (analog zum
  // Immer-gemountet-Muster der Session-Tabs selbst, Spec 0017 Abschnitt 4) —
  // nur per CSS ausgeblendet, damit weder xterm-Scrollback noch die aktuelle
  // Verzeichnisnavigation des Dateibrowsers beim Umschalten verloren gehen.
  // Ausnahme (Issue #1668): ein Bereich, den der Server nicht bietet, zeigt
  // statt der Ansicht einen Hinweis; die Ansicht selbst wird dann nicht gemountet.
  // Ebenso ist vor der ersten Antwort auf die Fähigkeiten (`useSessionCapabilities`
  // liefert `null`) keine der beiden Ansichten gemountet.
  const [rightPanelView, setRightPanelView] = useState<"terminal" | "files">("terminal");
  // Spec 0067, A5: Ziel-Nutzer des erhöhten Dateibrowser-Modus, `null` = aus.
  // Issue #580, Spec 0113 §4: below 640 px one pane at a time; AI is active
  // after connecting, or without AI the terminal (see `activeNarrowTab`).
  // Kept per session (this component lives per session).
  const narrow = useIsNarrow();
  const [narrowTab, setNarrowTab] = useState<NarrowTab>("ai");
  const paneTabsBase = useTabsIdBase();
  // Issue #1668: a server without a shell gets a panel instead of the
  // terminal, one without SFTP a panel instead of the file browser.
  const capabilities = useSessionCapabilities(sessionId);
  const noShell = capabilities?.shell === "unavailable";
  const noSftp = capabilities !== null && !capabilities.sftp;
  // Until the answer is in, neither the chat nor the pane switch is shown and
  // no pane is mounted, so nothing flashes up and the terminal mounts once, at
  // its final width.
  const ai = useSessionAiProvider(sessionId, !mcp);
  const hasChat = ai.status === "ai";
  const panesReady = capabilities !== null && ai.status !== "pending";
  // Switch to the file browser when the missing shell becomes known (once per
  // transition into "no shell": the guard resets when a shell is available
  // again, e.g. after a reconnect); the user may open the terminal toggle
  // afterwards without being sent back.
  const switchedForNoShell = useRef(false);
  useEffect(() => {
    if (!noShell) {
      switchedForNoShell.current = false;
      return;
    }
    if (switchedForNoShell.current) return;
    switchedForNoShell.current = true;
    setRightPanelView("files");
    setNarrowTab((tab) => (tab === "terminal" ? "files" : tab));
  }, [noShell]);
  const [menuOpen, setMenuOpen] = useState(false);
  // Issue #1387, Spec 0113 §4: in the narrow layout the ⋯ button and its menu
  // live in the title bar (slot of `NarrowHeaderNav`) of the active session.
  const { slot: titleBarSlot } = useNarrowSlot();
  const narrowSlot = narrow && isActiveTab ? titleBarSlot : null;
  const moreButtonRef = useRef<HTMLButtonElement>(null);
  // Issue #1366: server details for the header line. Loaded once per mount
  // without blocking the panes; a failure just leaves the line out.
  const [serverInfo, setServerInfo] = useState<{
    line: string;
    isLocal: boolean;
    group: string | null;
  } | null>(null);
  useEffect(() => {
    if (mcp) return;
    let cancelled = false;
    getServer(serverId)
      .then(async (server) => {
        let group: string | null = null;
        if (server.groupId !== null) {
          try {
            group = (await listGroups()).find((g) => g.id === server.groupId)?.name ?? null;
          } catch (err) {
            console.warn("list_groups failed:", err);
          }
        }
        if (!cancelled) {
          setServerInfo({
            line: server.isLocal
              ? `${server.username} · ${t("session.thisDevice")}`
              : `${server.username}@${server.host}:${server.port}`,
            isLocal: server.isLocal,
            group,
          });
        }
      })
      .catch((err) => console.warn("get_server failed:", err));
    return () => {
      cancelled = true;
    };
  }, [serverId, mcp, t]);
  const [filesElevatedUser, setFilesElevatedUser] = useState<string | null>(null);

  // Spec 0053, Teil 2: `preferredRightWidth` ist die vom Nutzer gewählte
  // (bzw. geladene) Breite — wird NIE durch ein zu kleines Fenster
  // stillschweigend überschrieben, nur `effectiveRightWidth` (unten) klemmt
  // sie zur Anzeige. Andernfalls würde ein zwischenzeitlich verkleinertes
  // Fenster die eigentliche Präferenz dauerhaft verlieren, sobald das
  // Fenster wieder vergrößert wird.
  const [preferredRightWidth, setPreferredRightWidth] = useState(RIGHT_PANEL_DEFAULT_WIDTH);
  const [containerWidth, setContainerWidth] = useState<number | null>(null);
  const splitContainerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    loadAiSshSplitWidthPx()
      .then((stored) => {
        if (stored !== null) setPreferredRightWidth(stored);
      })
      .catch((err) => console.warn("Konnte Bereichsaufteilung nicht laden:", err));
  }, []);

  // Reagiert auf jede Größenänderung des umgebenden Containers (nicht nur
  // auf Drag-Gesten) — ein Fenster, das der Nutzer nach dem letzten Ziehen
  // kleiner macht, darf das Layout nicht unbrauchbar machen (Spec 0053,
  // Teil 2).
  useEffect(() => {
    const el = splitContainerRef.current;
    if (!el) return;
    const observer = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (entry) setContainerWidth(entry.contentRect.width);
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const effectiveRightWidth =
    containerWidth === null
      ? preferredRightWidth
      : clampRightPanelWidthForDisplay(preferredRightWidth, containerWidth);

  // Kein Seiteneffekt im State-Updater (StrictMode ruft ihn doppelt auf, wie in
  // `fileBrowser/useFileColumns.ts`) — `preferredRightWidthRef` hält den Wert
  // synchron nach, `handleSplitDragEnd` liest ihn direkt.
  const preferredRightWidthRef = useRef(preferredRightWidth);
  useEffect(() => {
    preferredRightWidthRef.current = preferredRightWidth;
  }, [preferredRightWidth]);

  const handleSplitDrag = useCallback((deltaX: number) => {
    setPreferredRightWidth((prev) => {
      const containerWidthNow = splitContainerRef.current?.clientWidth ?? Infinity;
      // Divider nach links gezogen (negatives Delta) vergrößert den
      // rechten Bereich, daher `prev - deltaX`.
      return clampRightPanelWidthForDrag(prev - deltaX, containerWidthNow, prev);
    });
  }, []);

  const handleSplitDragEnd = useCallback(() => {
    saveAiSshSplitWidthPx(preferredRightWidthRef.current).catch((err) =>
      console.warn("Konnte Bereichsaufteilung nicht speichern:", err),
    );
  }, []);

  const splitHandlers = useDragResize(handleSplitDrag, handleSplitDragEnd);

  const statusNote =
    disconnectReason === null
      ? null
      : disconnectReason.reason
        ? t("session.disconnectedWithReason", { reason: disconnectReason.reason })
        : t("session.disconnected");

  useEffect(() => {
    const unlisten = onConnectionStatusChanged((event) => {
      if (event.sessionId !== sessionId) return;
      if (event.status === "disconnected") {
        // Ein fehlgeschlagener Reconnect meldet `disconnected` ohne Grund;
        // der ursprüngliche Grund bleibt dann stehen.
        setDisconnectReason((prev) => ({ reason: event.reason ?? prev?.reason ?? null }));
        setLink("lost");
      } else if (event.status === "reconnecting") {
        setLink("reconnecting");
      } else if (event.status === "connected") {
        setDisconnectReason(null);
        setReconnectError(null);
        setGaveUp(false);
        setLink("live");
      }
    });
    return () => {
      unlisten.then((unlistenFn) => unlistenFn());
    };
  }, [sessionId]);

  // Issue #356: Stand der automatischen Neuverbindung. Das Backend meldet
  // `running` vor dem Verbindungsabbruch-Ereignis, die Anzeige springt also
  // nie kurz auf "verloren".
  useEffect(() => {
    const unlisten = onAutoReconnectChanged((event) => {
      if (event.sessionId !== sessionId) return;
      if (event.phase === "running") {
        autoActive.current = true;
        setGaveUp(false);
        setAutoAttempt(event.attempt);
        return;
      }
      autoActive.current = false;
      setAutoAttempt(null);
      setGaveUp(event.phase === "gave_up");
      // Ein selbst gestarteter Versuch (Knopf) hat die Anzeige schon.
      if (event.phase !== "reconnected" && !reconnectBusy.current) setLink("lost");
    });
    return () => {
      unlisten.then((unlistenFn) => unlistenFn());
    };
  }, [sessionId]);

  const handleStopAutoReconnect = useCallback(() => {
    stopAutoReconnect(sessionId).catch((err) => setReconnectError(commandErrorText(t, err)));
  }, [sessionId, t]);

  // Issue #355: Knopf und Taste R lösen denselben Pfad aus; `reconnectBusy`
  // fängt einen zweiten Auslöser ab, bevor React neu gerendert hat.
  const handleReconnect = useCallback(() => {
    if (reconnectBusy.current || autoActive.current) return;
    reconnectBusy.current = true;
    setReconnectError(null);
    setGaveUp(false);
    setLink("reconnecting");
    reconnectSession(sessionId)
      .then(() => {
        setDisconnectReason(null);
        setLink("live");
      })
      .catch((err) => {
        setReconnectError(commandErrorText(t, err));
        setLink("lost");
      })
      .finally(() => {
        reconnectBusy.current = false;
      });
  }, [sessionId, t]);

  // Spec 0104, §4: MCP-Sitzung — nur-lesende Sicht auf das, was der
  // externe Client angefragt hat und was davon lief. Kein Terminal (das
  // Backend lehnt `open_terminal` für MCP-Sitzungen ohnehin ab) und keine
  // Chat-Eingabe (dito `send_chat_message`).
  if (mcp) {
    return (
      <div className="flex flex-1 min-h-0 flex-col bg-surface text-fg">
        <header className="flex items-center justify-between gap-3 border-b border-local-border/60 px-4 py-2">
          <div className="flex min-w-0 items-center gap-3">
            <span className="shrink-0 border border-local/60 px-1.5 text-xs text-local-fg">
              {t("sessionTabs.mcp.badge")}
            </span>
            <span
              title={sessionTabLabel({ serverName, mcp }, t("sessionTabs.mcp.unnamedClient"))}
              className="font-heading min-w-0 truncate font-semibold tracking-wide"
            >
              {sessionTabLabel({ serverName, mcp }, t("sessionTabs.mcp.unnamedClient"))}
            </span>
            {statusNote && <span className="font-mono text-xs text-warning-fg-soft">{statusNote}</span>}
          </div>
          <Button onClick={onRequestClose} className="shrink-0">
            {t("session.disconnect")}
          </Button>
        </header>
        <div className="min-h-0 flex-1">
          <ChatPanel
            sessionId={sessionId}
            serverId={serverId}
            onActionSettled={onActionSettled}
            readOnlyHint={t("sessionTabs.mcp.readOnlyHint")}
          />
        </div>
      </div>
    );
  }

  const selectNarrowTab = (id: string) => {
    const tab = id as NarrowTab;
    setNarrowTab(tab);
    // Keep the wide right-panel choice in step with the last Terminal/Files tab.
    if (tab !== "ai") setRightPanelView(tab);
  };
  // Without a chat there is no AI tab: until the user picks one, show the
  // Terminal/Files choice of the right panel.
  const activeNarrowTab = !hasChat && narrowTab === "ai" ? rightPanelView : narrowTab;
  const elevatedMarker = filesElevatedUser && (
    <Icon name="warn" className="ml-1 inline align-text-bottom text-warning-fg" />
  );
  const paneLabel = (icon: IconName, text: string, extra?: ReactNode) => (
    <span className="inline-flex items-center gap-1.5">
      <Icon name={icon} />
      {text}
      {extra}
    </span>
  );
  const narrowTabs: TabItem[] = [
    ...(hasChat ? [{ id: "ai", label: paneLabel("spark", t("session.aiTab")) }] : []),
    { id: "terminal", label: paneLabel("terminal", t("session.terminalTab")) },
    { id: "files", label: paneLabel("folder", t("session.filesTab"), elevatedMarker) },
  ];
  const statusTone: StatusTone =
    link === "reconnecting" || autoAttempt !== null
      ? "warning"
      : link === "lost"
        ? "danger"
        : serverInfo?.isLocal
          ? "local"
          : "success";
  const showTerminal = narrow ? activeNarrowTab === "terminal" : rightPanelView === "terminal";
  const showFiles = narrow ? activeNarrowTab === "files" : rightPanelView === "files";
  const panelAria = (id: NarrowTab) =>
    narrow
      ? ({ role: "tabpanel", id: panelId(paneTabsBase, id), "aria-labelledby": tabId(paneTabsBase, id) } as const)
      : {};

  const showReconnect = link !== "live" && autoAttempt === null;
  const segmentClass = (active: boolean) =>
    `label-condensed inline-flex h-7 items-center gap-1.5 px-2.5 text-xs focus-ring-flush ${
      active ? "bg-surface-raised text-fg-strong" : "text-fg-subtle hover:text-fg-bright"
    }`;

  const moreButton = (
          <Button
            ref={moreButtonRef}
            variant="secondary"
            iconOnly
            onClick={(e) => {
              // The menu closes on a click outside it; this click is not one.
              e.stopPropagation();
              setMenuOpen((open) => !open);
            }}
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            aria-label={t("session.moreActions")}
            className="shrink-0"
          >
            <Icon name="more" />
          </Button>
  );
  const moreMenu = (
    <>
        {menuOpen && (
          <Menu
            label={t("session.moreActions")}
            anchor={() => moreButtonRef.current}
            align="end"
            narrow={narrow}
            onClose={() => setMenuOpen(false)}
            returnFocusTo={() => moreButtonRef.current}
            className="z-30 w-48"
          >
            {showReconnect && (
              <MenuItem narrow={narrow} onClick={handleReconnect} disabled={link === "reconnecting"}>
                {link === "reconnecting" ? t("session.reconnecting") : t("session.reconnect")}
              </MenuItem>
            )}
            <MenuItem narrow={narrow} danger onClick={onRequestClose}>
              {t("session.disconnect")}
            </MenuItem>
          </Menu>
        )}
    </>
  );

  return (
    <div className="flex flex-1 min-h-0 flex-col bg-surface text-fg">
      {narrowSlot ? (
        createPortal(
          <>
            <SessionHeaderItems runtimeSessionId={sessionId} serverId={serverId} />
            {moreButton}
            {moreMenu}
          </>,
          narrowSlot,
        )
      ) : narrow ? null : (
      <header className="relative flex h-11 shrink-0 items-center justify-between gap-3 border-b border-border px-4">
        <div className="flex min-w-0 flex-nowrap items-center gap-x-3 overflow-hidden">
          <span className="flex shrink-0"><StatusSquare tone={statusTone} /></span>
          <span title={serverName} className="font-heading text-title min-w-[6ch] shrink truncate font-semibold tracking-wide">
            {serverName}
          </span>
          {serverInfo && !narrow && (
            <span title={serverInfo.line} className="min-w-0 truncate font-mono text-xs text-fg-faint">{serverInfo.line}</span>
          )}
          {serverInfo?.group && !narrow && <Badge>{serverInfo.group}</Badge>}
          <SessionHeaderItems runtimeSessionId={sessionId} serverId={serverId} />
        </div>
        <div className="flex shrink-0 items-center gap-2">
          {!narrow && ai.status !== "pending" && (
            <fieldset aria-label={t("session.paneSwitch")} className="m-0 flex min-w-0 border border-border-strong p-0">
              {hasChat && (
                <span aria-current="true" className={segmentClass(true)}>
                  <Icon name="spark" />
                  {t("session.aiTab")}
                </span>
              )}
              <Button variant="bare"
                type="button"
                onClick={() => setRightPanelView("terminal")}
                aria-pressed={rightPanelView === "terminal"}
                className={segmentClass(rightPanelView === "terminal")}
              >
                <Icon name="terminal" />
                {t("session.terminalTab")}
              </Button>
              <Button variant="bare"
                type="button"
                onClick={() => setRightPanelView("files")}
                aria-pressed={rightPanelView === "files"}
                className={segmentClass(rightPanelView === "files")}
              >
                <Icon name="folder" />
                {t("session.filesTab")}
                {filesElevatedUser && (
                  // Spec 0067, A5: elevated mode stays visible while the
                  // Files view is hidden.
                  <span className="normal-case tracking-normal text-warning-fg">
                    <Icon name="warn" className="mr-1 inline align-text-bottom" /> {filesElevatedUser}
                  </span>
                )}
              </Button>
            </fieldset>
          )}
          {!narrow && (
            <Button variant="danger" onClick={onRequestClose} className="shrink-0">
              {t("session.disconnect")}
            </Button>
          )}
          {moreButton}
        </div>
        {moreMenu}
      </header>
      )}
      {(statusNote || link === "reconnecting" || autoAttempt !== null || gaveUp) && (
        <div data-testid="session-status-strip" className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1 border-b border-border px-4 py-1">
          {statusNote && <span className="font-mono text-xs text-warning-fg-soft">{statusNote}</span>}
          {link === "reconnecting" && autoAttempt === null && (
            <output className="font-mono text-xs text-warning-fg-soft">{t("session.reconnecting")}</output>
          )}
          {autoAttempt !== null && (
            <>
              <output className="font-mono text-xs text-warning-fg-soft">
                {t("session.reconnectingAuto", { attempt: autoAttempt })}
              </output>
              <Button variant="bare"
                type="button"
                onClick={handleStopAutoReconnect}
                className={`shrink-0 text-xs text-accent-fg-soft underline hover:text-accent-fg-softer focus-ring-flush ${narrow ? "min-h-11 px-2" : ""}`}
              >
                {t("session.stopReconnect")}
              </Button>
            </>
          )}
          {gaveUp && autoAttempt === null && (
            <output className="font-mono text-xs text-warning-fg-soft">
              {t("session.reconnectGaveUp")}
            </output>
          )}
          {narrow && showReconnect && (
            <Button variant="bare"
              type="button"
              onClick={handleReconnect}
              disabled={link === "reconnecting"}
              className="min-h-11 min-w-11 shrink-0 px-2 text-xs text-accent-fg-soft underline hover:text-accent-fg-softer focus-ring-flush"
            >
              {link === "reconnecting" ? t("session.reconnecting") : t("session.reconnect")}
            </Button>
          )}
        </div>
      )}
      {reconnectError && (
        <div role="alert" className="shrink-0 border-b border-border px-4 py-1 font-mono text-xs text-danger-fg-soft break-words">
          {reconnectError}
        </div>
      )}
      {narrow && ai.status !== "pending" && (
        <Tabs
          tabs={narrowTabs}
          value={activeNarrowTab}
          onChange={selectNarrowTab}
          ariaLabel={t("session.paneTabs")}
          idBase={paneTabsBase}
          tabClassName="min-h-11 flex-1"
        />
      )}
      <div ref={splitContainerRef} className={narrow ? "flex min-h-0 flex-1 flex-col" : "flex min-h-0 flex-1"}>
        {ai.status === "ai" && (
          <>
            <div
              {...panelAria("ai")}
              className={narrow ? (activeNarrowTab === "ai" ? "min-h-0 min-w-0 flex-1" : "hidden") : "min-w-0 flex-1"}
            >
              <ChatPanel
                sessionId={sessionId}
                serverId={serverId}
                onActionSettled={onActionSettled}
                provider={ai.provider}
              />
            </div>
            {/* Spec 0053, Teil 2: Drag-Divider zwischen KI- und SSH-/SFTP-
                Bereich — statt eines statischen `border-r`. Im
                schmalen Layout gibt es ihn nicht (Issue #580). */}
            {!narrow && (
              <span
                // eslint-disable-next-line jsx-a11y/prefer-tag-over-role -- ziehbarer Trenner mit Griff-Kindelement; <hr> ist ein leeres Element und kann den Griff nicht aufnehmen (Issue #112).
                role="separator"
                aria-orientation="vertical"
                aria-label={t("session.splitHandle")}
                className="group relative w-[5px] shrink-0 cursor-col-resize touch-none select-none bg-surface-sunken"
                {...splitHandlers}
              >
                <span className="absolute inset-y-0 left-1/2 w-px -translate-x-1/2 bg-border group-hover:bg-accent-strong" />
              </span>
            )}
          </>
        )}
        <div
          className={
            narrow
              ? activeNarrowTab === "ai"
                ? "hidden"
                : "flex min-h-0 min-w-0 flex-1 flex-col bg-surface-sunken"
              : hasChat
                ? "flex shrink-0 flex-col bg-surface-sunken"
                : "flex min-w-0 flex-1 flex-col bg-surface-sunken"
          }
          style={narrow || !hasChat ? undefined : { width: effectiveRightWidth }}
        >
          <div {...panelAria("terminal")} className={showTerminal ? "min-h-0 flex-1" : "hidden"}>
            {noShell ? (
              <SessionCapabilityPanel kind="noShell" fileTransferOnly={capabilities?.fileTransferOnly === true} />
            ) : panesReady && (
              <TerminalView
                sessionId={sessionId}
                link={autoAttempt !== null ? "reconnecting" : link}
                onReconnect={handleReconnect}
              />
            )}
          </div>
          <div {...panelAria("files")} className={showFiles ? "min-h-0 flex-1" : "hidden"}>
            {noSftp ? (
              <SessionCapabilityPanel kind="noSftp" />
            ) : panesReady && (
              <FileBrowserPanel
                sessionId={sessionId}
                serverId={serverId}
                isVisible={isActiveTab && showFiles}
                onElevationChange={setFilesElevatedUser}
              />
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
