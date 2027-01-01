import type { UnlistenFn } from "@tauri-apps/api/event";
import { useEffect, useReducer, useRef, type Dispatch } from "react";
import { getChatHistory, getChatResync } from "../../api/api";
import { isRetryableAiError } from "../../api/errorCodes";
import { actionItemFromProposed, freshId, historyEntryToItem } from "../../lib/chatResync";
import {
  onActionConfirmationSettled,
  onActionDecisionEscalated,
  onAiBudgetWaiting,
  onChatActionOutput,
  onChatActionProposed,
  onChatActionResult,
  onChatActionWaitingInput,
  onChatAiRequestStarted,
  onChatAiRetrying,
  onChatAutoContinuationLimitReached,
  onChatAutoContinuationStarted,
  onChatContextCompacted,
  onChatContextUsage,
  onChatDocumentGenerated,
  onChatError,
  onChatInjectionCheck,
  onChatProviderActivity,
  onChatProviderConfirmation,
  onChatProviderConfirmationSettled,
  onChatQuestionAsked,
  onChatQueuedMessagesSent,
  onChatResponseCancelled,
  onChatResponseEmpty,
  onChatResponseRefused,
  onChatResponseTruncated,
  onChatTextDelta,
  onChatWebActivity,
  onChatWebResearchUnavailable,
  onRiskAssessmentUpdated,
} from "../../api/events";
import type { InjectionCheckState } from "../../api/types";
import {
  chatTranscriptReducer,
  initialChatTranscriptState,
  type ChatTranscriptAction,
  type ChatTranscriptState,
} from "./chatTranscriptReducer";

export interface UseChatTranscriptOptions {
  /** Read through a ref: changing it never resubscribes the chat events. */
  riskSecondOpinionEnabled: boolean;
  /** Called when the backend settles a confirmation (Spec 0017, Abschnitt 5). */
  onActionSettled: (sessionId: string) => void;
}

/**
 * Subscribes to the chat events of one session and reduces them into the
 * visible transcript (see `chatTranscriptReducer`). Also loads the history of
 * a resumed session, rebuilds the transcript when the app becomes visible
 * again, and drives the wait/retry clocks. The event subscription effect
 * depends only on `sessionId`.
 */
export function useChatTranscript(
  sessionId: string,
  options: UseChatTranscriptOptions,
): { state: ChatTranscriptState; dispatch: Dispatch<ChatTranscriptAction> } {
  const [state, dispatch] = useReducer(chatTranscriptReducer, undefined, () =>
    initialChatTranscriptState(),
  );
  const optionsRef = useRef(options);
  useEffect(() => {
    optionsRef.current = options;
  });

  // Tick the "waiting" / "retry" lines while they are shown.
  const waiting = state.aiWait !== null;
  const retrying = state.retrying !== null;
  useEffect(() => {
    if (!waiting) return;
    const id = window.setInterval(() => dispatch({ type: "waitTick", now: Date.now() }), 1000);
    return () => window.clearInterval(id);
  }, [waiting]);
  useEffect(() => {
    if (!retrying) return;
    const id = window.setInterval(() => dispatch({ type: "retryTick", now: Date.now() }), 250);
    return () => window.clearInterval(id);
  }, [retrying]);

  // Spec 0034, Abschnitt 6/8: seeds the history of a resumed session.
  useEffect(() => {
    getChatHistory(sessionId)
      .then((entries) => {
        if (entries.length === 0) return;
        dispatch({ type: "historyLoaded", entries: entries.map(historyEntryToItem) });
      })
      .catch(() => {
        // Best-effort: start without the old history rather than unusable.
      });
  }, [sessionId]);

  // Issue #1020, Spec 0114 §4: rebuild the chat after the app returns from
  // the background (events may have been missed).
  useEffect(() => {
    let cancelled = false;
    const onVisible = () => {
      if (document.visibilityState !== "visible") return;
      // Taken when the request is sent, not when the answer arrives (issue #1823).
      const token = freshId();
      dispatch({ type: "resyncRequested", token });
      getChatResync(sessionId)
        .then((resync) => {
          if (cancelled) return;
          const rebuilt = resync.history.map(historyEntryToItem);
          const pending = resync.pendingProposal;
          if (pending) {
            rebuilt.push(actionItemFromProposed(pending, optionsRef.current.riskSecondOpinionEnabled));
          }
          dispatch({
            type: "resynced",
            token,
            rebuilt,
            pendingActionId: pending?.actionId ?? null,
            openProviderConfirmations: resync.openProviderConfirmations,
          });
        })
        .catch(() => {
          dispatch({ type: "resyncFailed", token });
          // Best-effort like the initial history load: keep what is shown.
        });
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      cancelled = true;
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, [sessionId]);

  useEffect(() => {
    // Spec 0061: timers for removing the `aiBudgetWaiting` card must
    // not outlive the session / unmount.
    const pendingBudgetTimers: number[] = [];
    // Every chat event carries its session; events of other sessions are dropped.
    const onSession = <E extends { sessionId: string }>(
      subscribe: (handler: (payload: E) => void) => Promise<UnlistenFn>,
      handler: (payload: E) => void,
    ) =>
      subscribe((payload) => {
        if (payload.sessionId !== sessionId) return;
        handler(payload);
      });
    const unlisten = [
      onSession(onChatAiRequestStarted, (e) => {
        dispatch({ type: "aiRequestStarted", provider: e.providerName, now: Date.now() });
      }),
      onSession(onChatTextDelta, (e) => {
        dispatch({ type: "textDelta", delta: e.delta, now: Date.now(), newId: freshId() });
      }),
      onSession(onChatActionProposed, (e) => {
        dispatch({
          type: "actionProposed",
          item: actionItemFromProposed(e, optionsRef.current.riskSecondOpinionEnabled),
        });
      }),
      onSession(onRiskAssessmentUpdated, (e) => {
        dispatch({
          type: "riskAssessmentUpdated",
          actionId: e.actionId,
          dataRisk: e.dataRisk,
          reason: e.reason,
          secondOpinionUnavailable: e.secondOpinionUnavailable,
        });
      }),
      onSession(onActionDecisionEscalated, (e) => {
        dispatch({
          type: "decisionEscalated",
          actionId: e.actionId,
          reason: e.reason,
          code: e.code,
          denied: e.denied,
        });
      }),
      onSession(onChatActionOutput, (e) => {
        dispatch({ type: "actionOutput", actionId: e.actionId, event: e });
      }),
      onSession(onChatActionWaitingInput, (e) => {
        dispatch({ type: "actionWaitingInput", actionId: e.actionId, waiting: e.waiting });
      }),
      onSession(onActionConfirmationSettled, (e) => {
        dispatch({ type: "confirmationSettled", actionId: e.actionId, reason: e.reason });
        optionsRef.current.onActionSettled(sessionId);
      }),
      onSession(onChatActionResult, (e) => {
        dispatch({ type: "actionResult", actionId: e.actionId, result: e.result });
      }),
      onSession(onChatError, (e) => {
        dispatch({
          type: "error",
          id: freshId(),
          message: e.message,
          code: e.code ?? null,
          details: {
            providerErrorType: e.providerErrorType,
            httpStatus: e.httpStatus,
            providerMessage: e.providerMessage,
            providerName: e.providerName,
            timeoutSecs: e.timeoutSecs,
            accessReturns: e.accessReturns,
            leftoverPaths: e.leftoverPaths,
          },
          isRetryableCode: isRetryableAiError(e.code),
        });
      }),
      onSession(onChatAiRetrying, (e) => {
        const now = Date.now();
        dispatch({
          type: "aiRetrying",
          attempt: e.attempt,
          max: e.maxAttempts,
          deadline: now + e.delaySecs * 1000,
          now,
        });
      }),
      onSession(onChatResponseTruncated, () => {
        dispatch({ type: "responseTruncated", newId: freshId() });
      }),
      onSession(onChatInjectionCheck, (e) => {
        const { sessionId: _s, itemId, ...rest } = e;
        dispatch({ type: "injectionCheck", itemId, state: rest as InjectionCheckState });
      }),
      onSession(onChatWebActivity, (e) => {
        dispatch({ type: "webActivity", id: freshId(), activity: e.activity, activityId: e.activityId });
      }),
      onSession(onChatProviderActivity, (e) => {
        dispatch({ type: "providerActivity", activity: e.activity });
      }),
      onSession(onChatProviderConfirmation, (e) => {
        dispatch({
          type: "providerConfirmationAsked",
          confirmation: { key: e.key, title: e.title, detail: e.detail, options: e.options },
        });
      }),
      onSession(onChatProviderConfirmationSettled, (e) => {
        dispatch({
          type: "providerConfirmationSettled",
          key: e.key,
          chosenOptionId: e.chosenOptionId,
        });
      }),
      onSession(onChatResponseEmpty, () => {
        dispatch({ type: "responseEmpty", id: freshId() });
      }),
      onSession(onChatResponseRefused, () => {
        dispatch({ type: "responseRefused", id: freshId() });
      }),
      onSession(onChatWebResearchUnavailable, () => {
        dispatch({ type: "webResearchUnavailable", id: freshId() });
      }),
      onSession(onChatQueuedMessagesSent, () => {
        dispatch({ type: "queuedMessagesSent" });
      }),
      onSession(onChatContextUsage, (e) => {
        dispatch({ type: "contextUsage", inputTokens: e.inputTokens, windowTokens: e.windowTokens });
      }),
      onSession(onChatContextCompacted, () => {
        dispatch({ type: "contextCompacted", id: freshId() });
      }),
      onSession(onChatResponseCancelled, () => {
        dispatch({ type: "responseCancelled", id: freshId() });
      }),
      onSession(onChatAutoContinuationLimitReached, (e) => {
        dispatch({ type: "autoContinuationLimitReached", id: freshId(), limit: e.limit });
      }),
      onSession(onChatAutoContinuationStarted, () => {
        dispatch({ type: "autoContinuationStarted" });
      }),
      onSession(onAiBudgetWaiting, (e) => {
        const id = freshId();
        dispatch({ type: "aiBudgetWaiting", id, waitSeconds: e.waitSeconds });
        // Spec 0061 §4: the card vanishes once the request goes out. There is
        // no backend "wait over" event (ADR 0054), so a client-side timer
        // approximates it from the known wait time.
        pendingBudgetTimers.push(
          window.setTimeout(() => dispatch({ type: "itemRemoved", id }), Math.max(e.waitSeconds, 1) * 1000),
        );
      }),
      onSession(onChatQuestionAsked, (e) => {
        dispatch({
          type: "questionAsked",
          id: freshId(),
          questionId: e.questionId,
          question: e.question,
          options: e.options,
          multiSelect: e.multiSelect,
        });
      }),
      onSession(onChatDocumentGenerated, (e) => {
        dispatch({
          type: "documentGenerated",
          id: freshId(),
          title: e.title,
          contentMarkdown: e.contentMarkdown,
        });
      }),
    ];

    return () => {
      unlisten.forEach((p) => p.then((unlistenFn) => unlistenFn()));
      pendingBudgetTimers.forEach((id) => window.clearTimeout(id));
    };
  }, [sessionId]);

  return { state, dispatch };
}
