import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { AutoReconnectSettings } from "./AutoReconnectSettings";
import { ElevatedIdleSettings } from "./ElevatedIdleSettings";
import { FIELD_CONTROL_CLASS, StatusSquare } from "./ui";
import { commandErrorMessage, getChatSessionRetentionDays, setChatSessionRetentionDays } from "../api/api";

/** Spec 0034, Abschnitt 5: optionale Aufbewahrungsdauer für persistente
 * Chat-Sitzungen — Default "nie automatisch löschen" (`null`). Ein Schalter
 * aktiviert die Frist (Startwert 30 Tage), ein Zahlenfeld stellt die Tage
 * frei ein. Rendert zusätzlich `AutoReconnectSettings` und
 * `ElevatedIdleSettings` als Teil der Kategorie "Sitzungen & Daten". */
export function ChatRetentionSettings() {
  const { t } = useTranslation();
  const [days, setDays] = useState<number | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    getChatSessionRetentionDays()
      .then((value) => {
        setDays(value);
        setLoaded(true);
      })
      .catch((err) => setError(commandErrorMessage(err)));
  }, []);

  const handleToggleEnabled = async (enabled: boolean) => {
    setBusy(true);
    setError(null);
    try {
      const next = enabled ? 30 : null;
      await setChatSessionRetentionDays(next);
      setDays(next);
    } catch (err) {
      setError(commandErrorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const handleDaysChange = async (value: number) => {
    if (!Number.isFinite(value) || value < 1) return;
    setBusy(true);
    setError(null);
    try {
      await setChatSessionRetentionDays(value);
      setDays(value);
    } catch (err) {
      setError(commandErrorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  if (!loaded) return null;

  // `SettingsScreen` rendert den Kategorie-Titel selbst; diese Komponente
  // liefert nur den Inhalt, daher keine eigene Überschrift.
  return (
    <div>
      {error && <p role="alert" className="mb-2 flex items-center gap-2 border border-danger-border bg-danger-subtle px-3 py-2 text-sm text-danger-fg-soft"><StatusSquare tone="danger" />{error}</p>}
      {/* Die Legende benennt, wofür Schalter und Tage-Feld gelten. */}
      <fieldset className="border-t border-border pt-3">
      <legend className="text-label pr-2">{t("chatRetention.label")}</legend>
      <label className="mb-2 flex items-center gap-3 text-sm text-fg-muted narrow:min-h-11">
        <input
          type="checkbox"
          className="switch"
          checked={days !== null}
          disabled={busy}
          onChange={(e) => handleToggleEnabled(e.target.checked)}
        />
        {days === null
          ? t("chatRetention.neverDelete")
          : t("chatRetention.days", { count: days })}
      </label>
      {days !== null && (
        <input
          type="number"
          min={1}
          value={days}
          disabled={busy}
          onChange={(e) => handleDaysChange(e.target.valueAsNumber)}
          aria-label={t("chatRetention.label")}
          className={`${FIELD_CONTROL_CLASS} w-24`}
        />
      )}
      <p className="mt-1 text-xs text-fg-subtle">{t("chatRetention.hint")}</p>
      </fieldset>
      <AutoReconnectSettings />
      <ElevatedIdleSettings />
    </div>
  );
}
