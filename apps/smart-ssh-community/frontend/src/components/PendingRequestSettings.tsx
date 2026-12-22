import { useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { StatusSquare } from "./ui";
import { commandErrorMessage } from "../api/api";
import { usePlatform, platformCapabilities } from "../lib/platform";
import {
  loadPendingRequestSetting,
  savePendingRequestSetting,
  type PendingRequestSetting,
} from "../settings/pendingRequestSettings";

function SettingToggle({
  settingKey,
  label,
  hint,
  onError,
}: {
  settingKey: PendingRequestSetting;
  label: string;
  hint: string;
  onError: (message: string | null) => void;
}) {
  const [enabled, setEnabled] = useState(true);
  const hintId = useId();

  useEffect(() => {
    loadPendingRequestSetting(settingKey)
      .then(setEnabled)
      .catch((err) => onError(commandErrorMessage(err)));
  }, [settingKey, onError]);

  const handleChange = async (value: boolean) => {
    setEnabled(value);
    onError(null);
    try {
      await savePendingRequestSetting(settingKey, value);
    } catch (err) {
      setEnabled(!value);
      onError(commandErrorMessage(err));
    }
  };

  return (
    <div className="mb-3 last:mb-0">
      <label className="flex items-center gap-3 text-sm text-fg-muted narrow:min-h-11">
        <input
          type="checkbox"
          className="switch"
          aria-describedby={hintId}
          checked={enabled}
          onChange={(e) => void handleChange(e.target.checked)}
        />
        {label}
      </label>
      <p id={hintId} className="mt-1 text-xs text-fg-subtle">{hint}</p>
    </div>
  );
}

/** Issue #1709: notification and attention request for a request that waits
 * for the user while the window is in the background. The attention switch is
 * hidden where the platform has no such request (Android). */
export function PendingRequestSettings() {
  const { t } = useTranslation();
  const platform = usePlatform();
  const [error, setError] = useState<string | null>(null);

  return (
    <fieldset className="mt-6 border-t border-border pt-3">
      <legend className="text-label pr-2">{t("pendingRequests.label")}</legend>
      {error && (
        <p role="alert" className="mb-2 flex items-center gap-2 border border-danger-border bg-danger-subtle px-3 py-2 text-sm text-danger-fg-soft">
          <StatusSquare tone="danger" />{error}
        </p>
      )}
      <SettingToggle
        settingKey="notifyPendingRequests"
        label={t("pendingRequests.notify")}
        hint={t("pendingRequests.notifyHint")}
        onError={setError}
      />
      {platformCapabilities(platform).windowAttention && (
        <SettingToggle
          settingKey="attentionOnPendingRequests"
          label={t("pendingRequests.attention")}
          hint={t("pendingRequests.attentionHint")}
          onError={setError}
        />
      )}
    </fieldset>
  );
}
