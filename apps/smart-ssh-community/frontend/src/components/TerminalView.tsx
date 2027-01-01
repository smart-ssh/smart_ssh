import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal as XTerm, type ITheme } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import {
  closeAllTerminals,
  closeTerminal,
  commandErrorMessage,
  openTerminal,
  terminalInput,
  terminalResize,
} from "../api/api";
import { base64ToBytes, onTerminalEnded, onTerminalOutput } from "../api/events";
import { notifyMissingStartDirectory } from "../lib/startDirectory";
import { useMediaQuery } from "../hooks/useMediaQuery";
import { useSoftKeyboardViewport } from "../hooks/useSoftKeyboardViewport";
import { detectFallbackPlatform } from "../lib/platform";
import { applyModifiers, keySequence, type TerminalKeyId } from "../lib/terminalKeys";
import { TerminalKeyRow } from "./TerminalKeyRow";
import { Button } from "./ui";

/** xterm theme built from the `term-*` colour tokens (theme/dark.css). */
function readTerminalTheme(): ITheme {
  const style = getComputedStyle(document.documentElement);
  const v = (name: string) => style.getPropertyValue(`--term-${name}`).trim();
  return {
    background: v("bg"),
    foreground: v("fg"),
    cursor: v("cursor"),
    cursorAccent: v("cursor-accent"),
    selectionBackground: v("selection"),
    black: v("ansi-black"),
    red: v("ansi-red"),
    green: v("ansi-green"),
    yellow: v("ansi-yellow"),
    blue: v("ansi-blue"),
    magenta: v("ansi-magenta"),
    cyan: v("ansi-cyan"),
    white: v("ansi-white"),
    brightBlack: v("ansi-bright-black"),
    brightRed: v("ansi-bright-red"),
    brightGreen: v("ansi-bright-green"),
    brightYellow: v("ansi-bright-yellow"),
    brightBlue: v("ansi-bright-blue"),
    brightMagenta: v("ansi-bright-magenta"),
    brightCyan: v("ansi-bright-cyan"),
    brightWhite: v("ansi-bright-white"),
  };
}

/** Issue #355: Verbindungszustand, den `SessionView` dem Terminal meldet. */
export type TerminalLink = "live" | "lost" | "reconnecting";

interface TerminalViewProps {
  sessionId: string;
  link?: TerminalLink;
  /** Taste R im toten Terminal. */
  onReconnect?: () => void;
}

/**
 * xterm.js-Wrapper (Spec 0007, Abschnitt 7): `open_terminal` beim Öffnen
 * (nach `close_all_terminals`, das Shells eines früheren Frontend-Ladens
 * beendet),
 * `terminal-output`-Events schreiben in xterm, Tastatureingaben gehen über
 * `terminal_input`, Größenänderungen (Fenster-Resize, `ResizeObserver`)
 * über `terminal_resize`.
 *
 * One terminal at a time: when its shell ends, or a new one cannot be opened
 * on a live connection, "New terminal" offers another (issue #2241). Unmounting
 * closes the shell with `close_terminal`.
 */
export function TerminalView({ sessionId, link = "live", onReconnect }: TerminalViewProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const { t } = useTranslation();
  const termRef = useRef<XTerm | null>(null);
  const startShellRef = useRef<() => void>(() => {});
  const linkRef = useRef(link);
  const onReconnectRef = useRef(onReconnect);
  const lostShownRef = useRef(false);
  // Issue #2241: the terminal this view shows, and whether it has no shell
  // (ended, or could not be opened), so that "New terminal" is offered.
  const terminalIdRef = useRef("");
  const [ended, setEnded] = useState(false);
  const endedRef = useRef(ended);
  endedRef.current = ended;
  // Issue #678: touch key row and sticky one-shot Ctrl/Alt (Spec 0114).
  const coarse = useMediaQuery("(pointer: coarse)");
  const showKeyRow = coarse || detectFallbackPlatform() === "android";
  useSoftKeyboardViewport(showKeyRow);
  const [mods, setMods] = useState({ ctrl: false, alt: false });
  const modsRef = useRef(mods);
  modsRef.current = mods;
  const sendRef = useRef<(data: string) => void>(() => {});
  linkRef.current = link;
  onReconnectRef.current = onReconnect;

  useEffect(() => {
    // xterm.js liest weder CSS-Custom-Properties noch die `font-mono`-
    // Tailwind-Utility — Schrift und Farben müssen hier explizit dieselben
    // Werte wie das Theme in `index.css` bekommen (Design-Import, Abschnitt
    // 1b: Terminal-Panel). Ohne `fontFamily` fiele xterm
    // auf seinen eigenen Mono-Stack zurück, nicht JetBrains Mono.
    const term = new XTerm({
      convertEol: true,
      fontSize: 13,
      fontFamily: "'JetBrains Mono', ui-monospace, SFMono-Regular, monospace",
      theme: readTerminalTheme(),
    });
    const fitAddon = new FitAddon();
    term.loadAddon(fitAddon);
    // A theme switch changes the `term-*` variables on the root element;
    // re-read them so open terminals follow it live.
    const themeObserver = new MutationObserver(() => {
      term.options.theme = readTerminalTheme();
    });
    themeObserver.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme", "class", "style"],
    });

    let disposed = false;
    const unlisteners: (() => void)[] = [];
    let resizeObserver: ResizeObserver | undefined;

    if (containerRef.current) {
      term.open(containerRef.current);
      fitAddon.fit();
    }

    // An ended terminal takes no input, so Tab and Shift+Tab move the focus on
    // (to "New terminal") instead of being swallowed by xterm.
    term.attachCustomKeyEventHandler((event) => !(endedRef.current && event.key === "Tab"));

    const send = (raw: string) => {
      // Issue #355: im toten Terminal geht nichts an den Server; nur R
      // (oder r) löst den Reconnect aus.
      if (linkRef.current !== "live") {
        if (raw === "r" || raw === "R") onReconnectRef.current?.();
        return;
      }
      if (endedRef.current) return;
      terminalInput(sessionId, terminalIdRef.current, new TextEncoder().encode(raw)).catch((err) =>
        console.error(commandErrorMessage(err)),
      );
    };
    sendRef.current = send;
    const dataSubscription = term.onData((data) => {
      // Issue #678: a pending sticky Ctrl/Alt applies to this key, then clears.
      const m = modsRef.current;
      if (m.ctrl || m.alt) {
        modsRef.current = { ctrl: false, alt: false };
        setMods(modsRef.current);
        send(applyModifiers(data, m));
        return;
      }
      send(data);
    });

    // Last size the backend accepted. A spurious window-change makes the
    // remote shell redraw its prompt and shift the visible text, so a resize
    // is only sent when cols/rows really differ from this.
    let lastSent: { cols: number; rows: number } | undefined;
    // Size of the newest send still in flight, so a tick during it does not
    // repeat it.
    let pending: { cols: number; rows: number } | undefined;
    // Sends may overlap and settle out of order: only the newest send clears
    // `pending`, and `lastSent` follows the newest send the backend accepted
    // (an older accepted send still counts when the newer one is rejected).
    let latestSend = 0;
    let latestAccepted = 0;
    const sendSize = () => {
      const { cols, rows } = term;
      const id = ++latestSend;
      pending = { cols, rows };
      return terminalResize(sessionId, terminalIdRef.current, cols, rows).then(
        () => {
          if (id === latestSend) pending = undefined;
          if (id > latestAccepted) {
            latestAccepted = id;
            lastSent = { cols, rows };
          }
        },
        (err) => {
          // After a rejection the same size is sent again on the next tick.
          if (id === latestSend) pending = undefined;
          throw err;
        },
      );
    };

    const listening = (registration: Promise<() => void>) =>
      registration.then((unlisten) => {
        if (disposed) unlisten();
        else unlisteners.push(unlisten);
      });
    // Before the first shell: the listeners must not miss what it says, and
    // shells of an earlier load of the frontend have to be gone.
    const ready = Promise.allSettled([
      listening(
        onTerminalOutput((event) => {
          if (disposed || event.sessionId !== sessionId) return;
          if (event.terminalId !== terminalIdRef.current) return;
          term.write(base64ToBytes(event.data));
        }),
      ),
      listening(
        onTerminalEnded((event) => {
          if (disposed || event.sessionId !== sessionId) return;
          if (event.terminalId !== terminalIdRef.current) return;
          // After a lost connection the notice and the R key apply instead.
          if (linkRef.current !== "live") return;
          endedRef.current = true;
          setEnded(true);
        }),
      ),
      closeAllTerminals(sessionId),
    ]);

    const startShell = () => {
      const terminalId = crypto.randomUUID();
      terminalIdRef.current = terminalId;
      lastSent = undefined;
      pending = undefined;
      endedRef.current = false;
      setEnded(false);
      const superseded = () => disposed || terminalIdRef.current !== terminalId;
      ready
        .then(async () => {
          if (superseded()) return;
          const start = await openTerminal(sessionId, terminalId).catch((err: unknown) => {
            // No shell on a live connection (e.g. the server's session
            // limit): "New terminal" comes back for another try.
            if (!superseded() && linkRef.current === "live") {
              endedRef.current = true;
              setEnded(true);
            }
            throw err;
          });
          // Unmounted while opening: nobody would end this shell.
          if (disposed) {
            await closeTerminal(sessionId, terminalId);
            return;
          }
          notifyMissingStartDirectory(t, start?.missingDirectory ?? null);
          await sendSize();
        })
        .catch((err) => {
          if (superseded()) return;
          term.writeln(
            `\r\n[${t("session.terminalOpenFailed", { error: commandErrorMessage(err) })}]`,
          );
        });
    };
    startShellRef.current = startShell;
    termRef.current = term;
    startShell();

    if (containerRef.current) {
      const container = containerRef.current;
      resizeObserver = new ResizeObserver(() => {
        // Hidden (`display: none`, inactive tab) or minimized: the container
        // has no size, so neither fit nor send — the terminal keeps its grid.
        if (container.clientWidth === 0 || container.clientHeight === 0) return;
        fitAddon.fit();
        // No shell to tell; a new one is sent the size when it opens.
        if (endedRef.current) return;
        for (const sent of [lastSent, pending]) {
          if (sent && sent.cols === term.cols && sent.rows === term.rows) return;
        }
        sendSize().catch(() => {
          // Session evtl. schon getrennt — `lastSent` bleibt unverändert, der
          // nächste Observer-Tick sendet dieselbe Größe erneut; kein Grund
          // für eine sichtbare Fehlermeldung.
        });
      });
      resizeObserver.observe(containerRef.current);
    }

    return () => {
      disposed = true;
      termRef.current = null;
      dataSubscription.dispose();
      resizeObserver?.disconnect();
      for (const unlisten of unlisteners) unlisten();
      // The session may already be gone; then its shells are too.
      closeTerminal(sessionId, terminalIdRef.current)?.catch(() => {});
      themeObserver.disconnect();
      term.dispose();
    };
    // `t` ist bewusst keine Abhängigkeit: ein Sprachwechsel soll das
    // Terminal nicht neu öffnen.
    // eslint-disable-next-line react-hooks/exhaustive-deps -- a language change must not reopen the terminal
  }, [sessionId]);

  // Issue #355: Hinweiszeile beim Verlust, Trennlinie und neue Shell nach
  // dem Reconnect — der alte Verlauf bleibt stehen.
  useEffect(() => {
    const term = termRef.current;
    if (!term) return;
    if ((link === "lost" || link === "reconnecting") && !lostShownRef.current) {
      lostShownRef.current = true;
      endedRef.current = false;
      setEnded(false);
      term.writeln(`\r\n${t("session.connectionLostPressR")}`);
    } else if (link === "live" && lostShownRef.current) {
      lostShownRef.current = false;
      term.writeln(`\r\n${t("session.reconnectedSeparator")}`);
      startShellRef.current();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- t is read only when the link state changes
  }, [link]);

  const openNewTerminal = () => {
    const term = termRef.current;
    if (!term) return;
    term.reset();
    startShellRef.current();
    term.focus();
  };

  const onRowKey = useCallback((key: TerminalKeyId) => {
    const m = modsRef.current;
    modsRef.current = { ctrl: false, alt: false };
    setMods(modsRef.current);
    const appCursor = termRef.current?.modes?.applicationCursorKeysMode ?? false;
    sendRef.current(keySequence(key, m, appCursor));
    termRef.current?.focus();
  }, []);

  return (
    <div className="flex h-full w-full flex-col">
      {/* Full-bleed terminal background; the padding lives on this wrapper so the
          fit addon measures the padding-free inner container. */}
      <div className="min-h-0 flex-1 overflow-hidden bg-[var(--term-bg)] p-4 narrow:p-2.5" data-testid="terminal-surface">
        <div ref={containerRef} className="h-full w-full overflow-hidden" />
      </div>
      {ended && (
        <div className="flex shrink-0 items-center justify-between gap-3 border-t border-border px-4 py-2">
          <output className="text-sm text-fg">{t("session.terminalClosed")}</output>
          <Button type="button" onClick={openNewTerminal}>
            {t("session.newTerminal")}
          </Button>
        </div>
      )}
      {showKeyRow && (
        <TerminalKeyRow
          ctrl={mods.ctrl}
          alt={mods.alt}
          onToggleCtrl={() => setMods((m) => ({ ...m, ctrl: !m.ctrl }))}
          onToggleAlt={() => setMods((m) => ({ ...m, alt: !m.alt }))}
          onKey={onRowKey}
        />
      )}
    </div>
  );
}
