/** Central entry point for `FeatureLocked` errors (Spec 0038, section 4):
 * the `invokeCommand` wrapper in `api/api.ts` publishes every rejected call
 * that carries a `feature_locked` payload here, whichever call site raised
 * it. The single `<FeatureLockedDialog />` (mounted once in `App.tsx`)
 * subscribes and shows the notice, so individual components need not inspect
 * `feature_locked` themselves. */

import { createBus } from "../buses/createBus";
import type { FeatureLockedPayload } from "./entitlements";

type Listener = (payload: FeatureLockedPayload) => void;

// Replays the last payload raised while nobody was subscribed, i.e. before `FeatureLockedDialog` mounted.
const bus = createBus<FeatureLockedPayload>({ replayLast: true });

/** Reports a lock to the subscribed dialog (kept for the next subscriber if there is none yet). */
export function publishFeatureLocked(payload: FeatureLockedPayload): void {
  bus.publish(payload);
}

/** Returns the unsubscribe function (usable directly as a `useEffect` cleanup). */
export function subscribeFeatureLocked(listener: Listener): () => void {
  return bus.subscribe(listener);
}
