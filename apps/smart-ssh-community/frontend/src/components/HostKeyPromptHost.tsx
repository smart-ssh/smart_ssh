import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { commandErrorCode, confirmHostKey } from "../api/api";
import { commandErrorText } from "../api/errorCodes";
import { onHostKeyVerificationEnded, onHostKeyVerificationNeeded } from "../api/events";
import { showToast } from "../buses/toastBus";
import type { HostKeyUserDecision, HostKeyVerificationNeededEvent } from "../api/types";
import { HostKeyDialog } from "./HostKeyDialog";

/**
 * Issue #12 / ADR 0104: einziger Empfänger von
 * `host-key-verification-needed` (Spec 0007, Spec 0100, ADR 0091). Wird von
 * `App` neben `ToastHost` außerhalb aller Tab-/Session-Zweige gerendert,
 * damit eine Host-Key-Abfrage — auch für einen vom Backend ausgelösten
 * Verbindungsaufbau, z. B. über MCP — unabhängig davon erscheint, welcher
 * Tab gerade aktiv ist (`ServerList` ist bei aktivem
 * "Verwalten"-/"Filter-Regeln"-Tab nicht gemountet).
 *
 * Eine Abfrage zur Zeit: ein neueres Event ersetzt das angezeigte; das
 * ersetzte läuft im Backend in den Timeout und gilt dort als Ablehnung
 * (`HostKeyWait::TimedOut`). Schlägt `confirmHostKey` fehl, erscheint ein
 * Fehler-Toast — außer bei `HOST_KEY_PROMPT_SUPERSEDED` (die Antwort galt
 * einer bereits ersetzten Abfrage; die neuere bleibt sichtbar).
 *
 * Issue #37 / ADR 0108: `host-key-verification-ended` schließt die Abfrage,
 * sobald das Backend nicht mehr auf sie wartet (auch wenn der
 * Verbindungsaufbau dadurch endet) — aber nur, wenn
 * `sessionId` UND `promptId` zur angezeigten Abfrage passen. Ein älteres
 * Ende-Ereignis (andere Session oder ältere Abfrage derselben Session)
 * schließt nie eine neuere Abfrage. Bei Timeout erscheint ein Hinweis
 * (kein Fehler); `confirmHostKey` wird dabei nicht aufgerufen.
 *
 * Issue #2364: die Antwort trägt die `promptId` des beantworteten Dialogs;
 * das Backend vertraut nur dem Schlüssel genau dieser Abfrage.
 */
export function HostKeyPromptHost() {
  const { t } = useTranslation();
  const [pending, setPendingState] = useState<HostKeyVerificationNeededEvent | null>(null);
  // Spiegel des angezeigten Zustands für den Ende-Listener: der vergleicht
  // synchron gegen die aktuell angezeigte Abfrage, ohne Seiteneffekte (Toast)
  // in einen `setState`-Updater zu legen.
  const pendingRef = useRef<HostKeyVerificationNeededEvent | null>(null);
  const setPending = useCallback((event: HostKeyVerificationNeededEvent | null) => {
    pendingRef.current = event;
    setPendingState(event);
  }, []);

  useEffect(() => {
    const unlisten = onHostKeyVerificationNeeded((event) => setPending(event));
    return () => {
      unlisten.then((unlistenFn) => unlistenFn());
    };
  }, [setPending]);

  useEffect(() => {
    const unlisten = onHostKeyVerificationEnded((event) => {
      const current = pendingRef.current;
      if (
        !current ||
        current.sessionId !== event.sessionId ||
        current.promptId !== event.promptId
      ) {
        return;
      }
      setPending(null);
      if (event.reason === "timed_out") {
        showToast({
          kind: "info",
          message: t("hostKeyDialog.expired", { host: current.host, port: current.port }),
        });
      }
    });
    return () => {
      unlisten.then((unlistenFn) => unlistenFn());
    };
  }, [setPending, t]);

  const handleDecision = async (decision: HostKeyUserDecision) => {
    if (!pending) return;
    const { sessionId, promptId } = pending;
    // Clear only the prompt that was answered: a newer prompt may have
    // replaced it in the meantime and must stay visible.
    const shown = pendingRef.current;
    if (shown && shown.sessionId === sessionId && shown.promptId === promptId) {
      setPending(null);
    }
    try {
      await confirmHostKey(sessionId, promptId, decision);
    } catch (err) {
      // Issue #2364: a newer prompt replaced this one; its own dialog is
      // already shown (or follows), so there is nothing to report.
      if (commandErrorCode(err) === "HOST_KEY_PROMPT_SUPERSEDED") return;
      showToast({
        kind: "error",
        message: commandErrorText(t, err),
      });
    }
  };

  if (!pending) return null;
  // Each question gets its own dialog instance, so neither the "already
  // answered" lock nor the enabled trust button carries over to the next one.
  return (
    <HostKeyDialog
      key={`${pending.sessionId}:${pending.promptId}`}
      event={pending}
      onDecision={handleDecision}
    />
  );
}
