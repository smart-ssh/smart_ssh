import {
  getRedRiskAlwaysConfirm,
  getRiskSecondOpinionSettings,
  setRedRiskAlwaysConfirm,
  setRiskSecondOpinionSettings,
} from "../api/api";

/** Issue #1719 (Spec 0101, A12.1): the risk switches live in the encrypted
 * database, not in `settings.json`. The webview reads and writes them only
 * through backend commands. */

export interface RiskClassifierSettings {
  enabled: boolean;
  providerId: string | null;
}

export async function loadRiskClassifierSettings(): Promise<RiskClassifierSettings> {
  const { enabled, providerId } = await getRiskSecondOpinionSettings();
  return { enabled, providerId };
}

/** Spec 0026, Abschnitt 3, Punkt 1: erst bei der nächsten `connect()`
 * wirksam (s. `Session::risk_second_opinion_provider`-Doc-Kommentar im
 * Backend) — kein "Wirkung sofort" wie bei der Sprache (Spec 0024), das
 * hier absichtlich anders gehandhabt wird, da eine laufende Session einen
 * bereits aufgebauten `AiProvider` fest referenziert. */
export async function saveRiskClassifierSettings(settings: RiskClassifierSettings): Promise<void> {
  // Issue #856: written by the backend, which validates the provider id.
  await setRiskSecondOpinionSettings(settings.enabled, settings.providerId);
}

/** Spec 0092, A1.2/A1.4: „Bei rotem Risiko immer nachfragen". The fail-safe
 * (missing or non-boolean value means "on") is applied by the backend
 * (`red_risk_always_confirm_from_stored`); a read error rejects. */
export async function loadRedRiskAlwaysConfirm(): Promise<boolean> {
  return getRedRiskAlwaysConfirm();
}

/** Spec 0092, A1.3: wie bei der Zweitmeinung wirkt eine Änderung erst ab
 * der nächsten Verbindung (das Backend liest den Wert einmalig in
 * `connect()`) — trotzdem sofort gespeichert, damit nichts verloren geht. */
export async function saveRedRiskAlwaysConfirm(value: boolean): Promise<void> {
  // Issue #856: written by the backend, never by the webview directly.
  await setRedRiskAlwaysConfirm(value);
}
