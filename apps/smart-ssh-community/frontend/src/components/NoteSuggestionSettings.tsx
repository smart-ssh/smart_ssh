import { useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { StatusSquare } from "./ui";
import { commandErrorMessage } from "../api/api";
import {
  loadNoteSuggestionOnDisconnect,
  saveNoteSuggestionOnDisconnect,
} from "../settings/noteSuggestionSettings";

/** Issue #2120, Spec 0010 §4: whether closing a tab may ask the AI for a note
 * update. Applies from the next close on. */
export function NoteSuggestionSettings() {
  const { t } = useTranslation();
  const [enabled, setEnabled] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const hintId = useId();

  useEffect(() => {
    loadNoteSuggestionOnDisconnect()
      .then(setEnabled)
      .catch((err) => setError(commandErrorMessage(err)));
  }, []);

  const handleChange = async (value: boolean) => {
    setEnabled(value);
    setError(null);
    try {
      await saveNoteSuggestionOnDisconnect(value);
    } catch (err) {
      setEnabled(!value);
      setError(commandErrorMessage(err));
    }
  };

  return (
    <fieldset className="mt-6 border-t border-border pt-3">
      <legend className="text-label pr-2">{t("noteSuggestionSetting.label")}</legend>
      {error && (
        <p role="alert" className="mb-2 flex items-center gap-2 border border-danger-border bg-danger-subtle px-3 py-2 text-sm text-danger-fg-soft">
          <StatusSquare tone="danger" />{error}
        </p>
      )}
      <label className="flex items-center gap-3 text-sm text-fg-muted narrow:min-h-11">
        <input
          type="checkbox"
          className="switch"
          aria-describedby={hintId}
          checked={enabled}
          onChange={(e) => void handleChange(e.target.checked)}
        />
        {t("noteSuggestionSetting.onDisconnect")}
      </label>
      <p id={hintId} className="mt-1 text-xs text-fg-subtle">{t("noteSuggestionSetting.onDisconnectHint")}</p>
    </fieldset>
  );
}
