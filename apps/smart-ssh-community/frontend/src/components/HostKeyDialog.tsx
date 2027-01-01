import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { HostKeyInfo, HostKeyUserDecision } from "../api/types";
import { Button, DialogFrame, Icon } from "./ui";

/** How long the trust button stays disabled after a question appears, so a
 * click meant for something else (the second half of a double click) cannot
 * trust a key nobody has read. Rejecting is possible at once. */
export const TRUST_ENABLE_DELAY_MS = 500;

interface HostKeyDialogProps {
  event: HostKeyInfo;
  onDecision: (decision: HostKeyUserDecision) => void;
}

/**
 * Spec 0007 Teil 2, Punkt 1 / Spec 0005 Abschnitt 6, letzter Absatz: der
 * `Mismatch`-Fall bekommt bewusst einen visuell abweichenden, strengeren
 * Dialog (rot, Warnsymbol, expliziter MITM-Hinweis, andere Button-
 * Beschriftung) statt derselben Optik wie `Unknown` — ein geänderter
 * Host-Key ist ein deutlich ernsteres Signal als ein neuer, unbekannter.
 *
 * Spec 0100: Der Dialog ist allein mit der Tastatur sicher bedienbar und
 * wird von Screenreadern als modal angesagt — der Fokus-Fang/Escape-Teil
 * steckt im Hook `useDialogFocusTrap`, hier bleibt nur, was spezifisch zu
 * dieser Entscheidung gehört: welche Schaltfläche den Anfangsfokus trägt
 * und was Escape bedeutet (immer `reject`, nie `trust`).
 */
export function HostKeyDialog({ event, onDecision }: HostKeyDialogProps) {
  const { t } = useTranslation();
  const isMismatch = event.kind === "mismatch";
  const dialogRole = isMismatch ? "alertdialog" : "dialog";
  const headingId = useId();
  const descriptionId = useId();

  const rejectButtonRef = useRef<HTMLButtonElement>(null);
  // A4/A5-Invariante: `onDecision` wird für dieses Ereignis höchstens
  // einmal gerufen — schützt vor doppeltem Escape (T5) und vor
  // Klick-nach-Escape in derselben Lebensdauer, bevor der Aufrufer den
  // Dialog aus dem Baum entfernt. Bei einem neuen Ereignis (neue
  // Verbindungsanfrage) wird die Sperre zurückgesetzt.
  const decidedRef = useRef(false);
  useEffect(() => {
    decidedRef.current = false;
  }, [event]);

  // Enabled per event: a changed `event` is disabled from its first render.
  const [trustEnabledFor, setTrustEnabledFor] = useState<HostKeyInfo | null>(null);
  useEffect(() => {
    const timer = setTimeout(() => setTrustEnabledFor(event), TRUST_ENABLE_DELAY_MS);
    return () => clearTimeout(timer);
  }, [event]);

  function decide(decision: HostKeyUserDecision["decision"]) {
    if (decidedRef.current) return;
    decidedRef.current = true;
    onDecision({ decision });
  }

  // Portal nach `document.body`: Der Dialog hat zwei Aufrufer.
  // `HostKeyPromptHost` rendert ihn an der `App`-Wurzel (Issue #12, ADR 0104)
  // für Verbindungen, `RemoteServerForm` für die Test-Verbindung aus seinem
  // eigenen Teilbaum. Dieser Teilbaum steht unter `App.tsx`s
  // `className="hidden"` (`display:none`), solange ein Session-Tab aktiv ist,
  // und `display:none` auf einem Vorfahren blendet auch `fixed`-positionierte
  // Nachfahren aus. Ohne Portal wäre ein sicherheitskritischer
  // Host-Key-Mismatch-Dialog dann unsichtbar und der Verbindungsaufbau bliebe
  // unbestätigt hängen.
  const rejectLabel = isMismatch ? t("hostKeyDialog.cancelConnection") : t("hostKeyDialog.reject");
  const trustLabel = isMismatch ? t("hostKeyDialog.trustAnyway") : t("hostKeyDialog.trust");
  const rowClass = "grid grid-cols-[6rem_1fr] gap-3 border-t border-border px-3 py-2 first:border-t-0 narrow:grid-cols-1 narrow:gap-1";
  const labelClass = "label-condensed text-xs text-fg-subtle";
  return (
    <DialogFrame
      layer="app"
      bare
      // A1: `alertdialog` for a changed key (higher urgency for screen readers), `dialog` for an unknown one.
      role={dialogRole}
      labelledBy={headingId}
      describedBy={descriptionId}
      // A4: Escape rejects, never trusts. There is no backdrop click handler: a stray click decides nothing.
      onClose={() => decide("reject")}
      initialFocusRef={rejectButtonRef}
      resetKey={event}
      tone={isMismatch ? "danger" : undefined}
      ticks={isMismatch ? "danger" : undefined}
      panelClassName={`relative flex max-h-[85vh] w-full max-w-lg flex-col border ${isMismatch ? "" : "border-border-strong"} bg-surface-raised p-0 shadow-offset-lg narrow:max-h-none narrow:max-w-none narrow:border-0 narrow:shadow-none`}
    >
      {isMismatch ? (
        <div
          className="flex shrink-0 items-center gap-2 border-b border-danger-border bg-danger-subtle px-5 py-3 text-danger-fg narrow:px-4"
          data-testid="host-key-header"
        >
          <Icon name="warn" />
          <div className="label-condensed text-xs">{t("hostKeyDialog.mismatchLabel")}</div>
        </div>
      ) : null}
      <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4 narrow:px-4">
        {event.serverName ? (
          <div className="mb-1 break-words font-mono text-sm text-fg" data-testid="host-key-server-name">
            {event.serverName}
          </div>
        ) : null}
        <h2
          id={headingId}
          className="text-title mb-2 break-words text-fg-strong"
        >
          {isMismatch ? t("hostKeyDialog.mismatchHeading") : t("hostKeyDialog.unknownHeading")}
        </h2>
        <p id={descriptionId} className="mb-4 text-sm text-fg-muted">
          {t(isMismatch ? "hostKeyDialog.mismatchBodyBeforeHost" : "hostKeyDialog.unknownBodyBeforeHost")}
          <strong className="font-mono break-all text-fg" data-testid="host-key-address">
            {event.host}:{event.port}
          </strong>
          {t(isMismatch ? "hostKeyDialog.mismatchBodyAfterHost" : "hostKeyDialog.unknownBodyAfterHost")}
        </p>
        <dl className="border border-border bg-surface font-mono text-xs">
          {isMismatch && event.knownKeys?.length ? (
            // Spec 0005 6.1/6.3: the host has keys of other types only; name each.
            event.knownKeys.map((key) => (
              <div key={key.algorithm} className={rowClass} data-testid="host-key-known-key">
                <dt className={labelClass}>{t("hostKeyDialog.known")}</dt>
                <dd className="break-all text-fg select-text">
                  {key.algorithm} {key.fingerprint}
                </dd>
              </div>
            ))
          ) : isMismatch ? (
            <div className={rowClass}>
              <dt className={labelClass}>{t("hostKeyDialog.known")}</dt>
              <dd className="break-all text-fg select-text">{event.expectedFingerprint}</dd>
            </div>
          ) : null}
          <div className={`${rowClass} ${isMismatch ? "bg-danger-subtle" : ""}`}>
            <dt className={`${labelClass} ${isMismatch ? "text-danger-fg" : ""}`}>
              {t(isMismatch ? "hostKeyDialog.offeredNow" : "hostKeyDialog.offered")}
            </dt>
            <dd className={`break-all select-text ${isMismatch ? "text-danger-fg" : "text-fg"}`}>{event.fingerprint}</dd>
          </div>
          {event.keyType ? (
            <div className={rowClass} data-testid="host-key-type">
              <dt className={labelClass}>{t("hostKeyDialog.keyType")}</dt>
              <dd className="text-fg select-text">{event.keyType}</dd>
            </div>
          ) : null}
        </dl>
      </div>
      <div className="flex shrink-0 flex-wrap justify-end gap-2 border-t border-border bg-surface px-5 py-3 narrow:px-4">
        <Button
          ref={rejectButtonRef}
          variant={isMismatch ? "primary" : "secondary"}
          onClick={() => decide("reject")}
        >
          {rejectLabel}
        </Button>
        <Button
          variant={isMismatch ? "danger" : "primary"}
          onClick={() => decide("trust")}
          disabled={trustEnabledFor !== event}
        >
          {trustLabel}
        </Button>
      </div>
    </DialogFrame>
  );
}
