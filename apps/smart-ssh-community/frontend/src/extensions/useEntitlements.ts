/** Spec 0038, Abschnitt 4: liest den Entitlement-Stand per `get_entitlements`
 * einmalig beim Mount, abonniert danach `entitlements:changed`
 * (emitted from the setup task in `crates/app-shell/src/lib.rs`) für spätere
 * Änderungen. Für `FixedEntitlements` (Community Edition, aktuell die
 * einzige) feuert das Event nie — der Hook liefert dann dauerhaft den beim
 * Start gelesenen Stand, was korrekt ist (er ändert sich ja tatsächlich
 * nie). `enabled: false` überspringt das Laden (für Aufrufer, die die
 * Entitlements nur unter einer Bedingung brauchen). */

import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

import type { Entitlements } from "./entitlements";
import { EVENT } from "../api/eventNames";
import { listenTyped } from "../api/listenTyped";

export interface UseEntitlementsResult {
  entitlements: Entitlements | null;
  loading: boolean;
}

/** Current entitlements (`null` until the first read) and whether that read is still pending.
 * `enabled: false` skips the read. */
export function useEntitlements(enabled = true): UseEntitlementsResult {
  const [entitlements, setEntitlements] = useState<Entitlements | null>(null);
  const [loading, setLoading] = useState(enabled);

  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;

    invoke<Entitlements>("get_entitlements")
      .then((value) => {
        if (!cancelled) setEntitlements(value);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });

    const unlistenPromise = listenTyped(EVENT.ENTITLEMENTS_CHANGED, (payload) => {
      if (!cancelled) setEntitlements(payload);
    });

    return () => {
      cancelled = true;
      unlistenPromise.then((unlisten) => unlisten());
    };
  }, [enabled]);

  return { entitlements, loading };
}
