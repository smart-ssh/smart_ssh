import { useEffect, useRef } from "react";
import { onConnectionStatusChanged } from "../../api/events";

/** Connection lost / restored handling of the file browser: a lost connection ends elevated mode, a restored one reloads the directory. */
export function useConnectionLoss(
  sessionId: string,
  updateElevation: (next: null) => void,
  reloadAfterReconnect: () => void,
) {
  const connectionLostRef = useRef(false);

  // Connection lost: the elevated channel lives only in the session and is
  // gone. After a reconnect the previous directory is reloaded (the caller
  // falls back to home if it no longer exists) in normal mode, since the
  // elevated channel does not come back.
  useEffect(() => {
    const unlisten = onConnectionStatusChanged((event) => {
      if (event.sessionId !== sessionId) return;
      if (event.status !== "connected") {
        connectionLostRef.current = true;
        updateElevation(null);
      } else if (connectionLostRef.current) {
        connectionLostRef.current = false;
        reloadAfterReconnect();
      }
    });
    return () => {
      unlisten.then((fn) => fn());
    };
    // `updateElevation` only uses refs, state setters and `sessionId`.
    // eslint-disable-next-line react-hooks/exhaustive-deps -- listener is re-registered per session only
  }, [sessionId]);
}
