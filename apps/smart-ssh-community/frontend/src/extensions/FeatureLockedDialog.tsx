import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { tierLabel } from "./tiers";

import type { FeatureLockedPayload } from "./entitlements";
import { subscribeFeatureLocked } from "./featureLockedBus";
import { Button, DialogFrame, Icon } from "../components/ui";

/** Notice dialog for `FeatureLocked` errors (Spec 0038, section 4): mounted
 * once in `App.tsx`, subscribes to `featureLockedBus` and shows the most
 * recently reported lock (feature and the tier that unlocks it). It is only a
 * notice, not an upgrade flow. `layer="app"` portals the backdrop to
 * `document.body`; otherwise the dialog would vanish together with the hidden
 * main screen when a session tab is active, which is exactly when most
 * gated commands fail. */
export function FeatureLockedDialog() {
  const { t } = useTranslation();
  const [locked, setLocked] = useState<FeatureLockedPayload | null>(null);
  const closeRef = useRef<HTMLButtonElement>(null);

  useEffect(() => subscribeFeatureLocked(setLocked), []);

  if (!locked) return null;

  return (
    <DialogFrame
      layer="app"
      size="sm"
      icon={<Icon name="lock" />}
      title={t("featureLocked.title")}
      onClose={() => setLocked(null)}
      initialFocusRef={closeRef}
      actions={
        <Button ref={closeRef} variant="secondary" onClick={() => setLocked(null)}>
          {t("featureLocked.close")}
        </Button>
      }
    >
      <p>{t("featureLocked.body", { feature: locked.feature, tier: tierLabel(locked.tier, t) })}</p>
    </DialogFrame>
  );
}
