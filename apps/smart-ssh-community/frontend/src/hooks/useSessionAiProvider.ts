import { useEffect, useState } from "react";
import { getSessionAiProvider } from "../api/api";

export interface SessionAiProvider {
  displayName: string;
  model: string;
}

/** The AI of a session, fixed at connect (Spec 0007 §8.4): `pending` until the
 * backend has answered, `none` for a session without AI. */
export type SessionAi =
  | { status: "pending" }
  | { status: "none" }
  | { status: "ai"; provider: SessionAiProvider | null };

/** Asks once per session. With `enabled = false` nothing is asked and the
 * answer stays `pending`. A failed request counts as a session with an AI of
 * unknown provider: hiding the chat of a session that has one would be worse
 * than a chat whose sends are refused by the backend. */
export function useSessionAiProvider(sessionId: string, enabled: boolean): SessionAi {
  const [answer, setAnswer] = useState<{ sessionId: string; ai: SessionAi } | null>(null);
  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    getSessionAiProvider(sessionId)
      .then((provider) => {
        if (cancelled) return;
        setAnswer({ sessionId, ai: provider ? { status: "ai", provider } : { status: "none" } });
      })
      .catch((err) => {
        console.warn("get_session_ai_provider failed:", err);
        if (!cancelled) setAnswer({ sessionId, ai: { status: "ai", provider: null } });
      });
    return () => {
      cancelled = true;
    };
  }, [sessionId, enabled]);
  return answer?.sessionId === sessionId ? answer.ai : { status: "pending" };
}
