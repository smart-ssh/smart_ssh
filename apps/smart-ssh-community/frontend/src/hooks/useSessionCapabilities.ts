import { useEffect, useState } from "react";
import { sessionCapabilities } from "../api/api";
import { onSessionCapabilitiesChanged } from "../api/events";
import type { SessionCapabilitiesDto } from "../api/types";

/** What the session view assumes when the backend cannot say: terminal and
 * file browser both available, so it behaves as before. (The backend's own
 * assumption differs: it does not count on SFTP until a probe says so.) */
const ASSUMED: SessionCapabilitiesDto = { shell: "unknown", exec: true, sftp: true, sftpViaExec: false, fileTransferOnly: false };

/** Issue #1668: what this session offers (server capabilities plus the profile
 * choice "File transfer only") — fetched once and
 * kept current through `session-capabilities-changed`. `null` until the first
 * answer, so the caller does not start a terminal or a listing that the answer
 * would have ruled out. */
export function useSessionCapabilities(sessionId: string): SessionCapabilitiesDto | null {
  const [capabilities, setCapabilities] = useState<SessionCapabilitiesDto | null>(null);
  useEffect(() => {
    let cancelled = false;
    // An event that arrives before the fetch answers is newer than the answer.
    let eventSeen = false;
    const unlisten = onSessionCapabilitiesChanged((payload) => {
      if (payload.sessionId !== sessionId) return;
      eventSeen = true;
      setCapabilities(payload.capabilities);
    });
    // The query starts only once the listener exists, so no event can fall
    // between the backend read and the registration.
    const ready = unlisten.then(() => {
      if (cancelled) return;
      return sessionCapabilities(sessionId)
        .then((value) => {
          if (!cancelled && !eventSeen) setCapabilities(value);
        })
        .catch((err) => {
          console.warn("session_capabilities failed:", err);
          if (!cancelled && !eventSeen) setCapabilities(ASSUMED);
        });
    });
    ready.catch((err) => {
      console.warn("session-capabilities-changed listener failed:", err);
      if (!cancelled) setCapabilities(ASSUMED);
    });
    return () => {
      cancelled = true;
      void unlisten.then((fn) => fn(), () => {});
    };
  }, [sessionId]);
  return capabilities;
}
