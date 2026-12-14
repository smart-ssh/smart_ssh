import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { commandErrorMessage, largeNoteDialogThresholdChars, requestNoteShrink } from "../api/api";
import { commandErrorText } from "../api/errorCodes";

export interface LargeNote {
  /** `true` once the threshold is loaded and `text` has reached it. */
  isLarge: boolean;
  /** An AI shrink request for the server's note is in flight. */
  requesting: boolean;
  /** Translated error of the last failed shrink request. */
  error: string | null;
  /** `true` when a shrink flow exists for the target (servers, not groups);
   * callers render the "summarise now" button on it. */
  canSummarize: boolean;
  /** Starts the AI shrink flow (confirmation happens in the app-wide
   * `NoteSuggestionToast`). */
  summarizeNow: () => Promise<void>;
}

/**
 * Large-note hint and "summarise now" logic (Spec 0058, part 1; Spec 0079,
 * A4), shared by `NotesPanel` and the local pseudo-server form. The callers
 * keep their own editor, save call and markup.
 *
 * `serverId` is `null` for targets without a shrink flow (group notes):
 * `isLarge` still works, `summarizeNow` does nothing.
 */
export function useLargeNote(serverId: string | null, text: string): LargeNote {
  const { t } = useTranslation();
  // `null` until loaded: the hint stays hidden meanwhile (no flash of
  // "not large enough").
  const [threshold, setThreshold] = useState<number | null>(null);
  const [requesting, setRequesting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    largeNoteDialogThresholdChars()
      .then(setThreshold)
      .catch((err) => console.error(commandErrorMessage(err)));
  }, []);

  const summarizeNow = useCallback(async () => {
    if (serverId === null) return;
    setRequesting(true);
    setError(null);
    try {
      await requestNoteShrink(serverId);
    } catch (err) {
      setError(commandErrorText(t, err));
    } finally {
      setRequesting(false);
    }
  }, [serverId, t]);

  // Unicode scalar values (`[...text].length`), not UTF-16 code units: code
  // points outside the BMP (e.g. emoji) would count twice.
  const isLarge = threshold !== null && [...text].length >= threshold;

  return { isLarge, canSummarize: serverId !== null, requesting, error, summarizeNow };
}
