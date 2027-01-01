import type { TranslationKey } from "../../i18nTypes";
import { useTranslation } from "react-i18next";
import { commandErrorCode, commandErrorMessage, sftpElevationStatus } from "../../api/api";
import { translateErrorCode, withLeftoverPath, commandErrorLeftoverPath } from "../../api/errorCodes";
import { isMacLike, isWindowsLike } from "../../lib/platform";
import { showToast } from "../../buses/toastBus";

/** „Im Finder/Explorer zeigen“ — Beschriftung passend zum Betriebssystem. */
function revealLabelKey(): TranslationKey {
  if (isMacLike()) return "fileToasts.revealFinder";
  if (isWindowsLike()) return "fileToasts.revealExplorer";
  return "fileToasts.revealFileManager";
}

/** Shows a success toast (`modeSuffix` appended); `action` adds a "reveal in file manager" button. */
export type NotifyOk = (key: TranslationKey, options: Record<string, unknown>, action?: () => void) => void;
/** Shows an error toast for a failed action on `name`; ends elevated mode visibly if its channel is gone. */
export type NotifyFailed = (key: TranslationKey, name: string, err: unknown) => void;

const TRANSLATED_CODES = new Set<string | null | undefined>([
  "SSH_SFTP_TREE_CHANGED",
  "SFTP_UPLOAD_FOLDER_NOT_PRIVATE",
  "EDIT_COPY_PROGRAM_REFUSED",
  "EDIT_COPY_PROGRAM_TYPE",
  "EDIT_COPY_NO_PROGRAM",
  "SFTP_FILE_NAME_CONTROL_CHAR",
  "SFTP_UNSAFE_FILE_NAME",
  // Issue #2275: an upload that replaces an existing file.
  "SFTP_REPLACE_LINK_UNRESOLVED",
  "SFTP_REPLACE_LINK_CHANGED",
  "SFTP_REPLACE_NOT_A_FILE",
  "SFTP_REPLACE_IN_PLACE_UNCONFIRMED",
  "SFTP_REPLACE_ELEVATED_NOT_POSSIBLE",
  "SFTP_REPLACE_ATTRIBUTES_FAILED",
  "SFTP_REPLACE_RENAME_FAILED",
  "SFTP_REPLACE_TEMP_LEFT",
  "SFTP_REPLACE_TARGET_CHANGED",
  "SFTP_REPLACE_TEMP_NOT_PRIVATE",
]);

/**
 * Spec 0067, Teil B: every file action reports its result as a toast. Only
 * names/paths, never file contents.
 */
export function useFileNotify(
  sessionId: string,
  elevated: boolean,
  elevatedUser: string | null,
  updateElevation: (user: null) => void,
) {
  const { t } = useTranslation();
  const modeSuffix = elevated ? t("fileToasts.asElevated", { user: elevatedUser }) : "";

  const notifyOk: NotifyOk = (key, options, action) =>
    showToast({
      kind: "success",
      message: t(key, options) + modeSuffix,
      action: action ? { label: t(revealLabelKey()), onClick: action } : undefined,
    });
  const notifyFailed: NotifyFailed = (key, name, err) => {
    // A stopped operation is not an error — its row shows the state.
    if (commandErrorCode(err) === "FILE_OPERATION_STOPPED") return;
    // Spec 0054: the codes in TRANSLATED_CODES (stopped tree, refused upload or
    // replacement, refused program, refused file name) are shown in the user's
    // language; other errors by the backend's message.
    const code = commandErrorCode(err);
    const text = TRANSLATED_CODES.has(code)
      ? translateErrorCode(t, code, commandErrorMessage(err))
      : commandErrorMessage(err);
    const reason = withLeftoverPath(t, text, code, commandErrorLeftoverPath(err));
    showToast({
      kind: "error",
      // These refusals advise uploading without elevated rights, so the
      // "(as root)" suffix would contradict them.
      message:
        t(key, { name, reason }) +
        (code === "SFTP_UPLOAD_FOLDER_NOT_PRIVATE" || code === "SFTP_REPLACE_ELEVATED_NOT_POSSIBLE" ? "" : modeSuffix),
    });
    // Spec 0067, A5: ist der erhöhte Kanal inzwischen weg (z. B. nach einem
    // Verbindungsabbruch), wird der Modus sichtbar beendet statt weiter
    // "aktiv" anzuzeigen.
    if (elevated) {
      sftpElevationStatus(sessionId)
        .then((user) => {
          if (user === null) {
            updateElevation(null);
            showToast({ kind: "error", message: t("fileElevation.channelLost") });
          }
        })
        .catch(() => {});
    }
  };
  return { modeSuffix, notifyOk, notifyFailed };
}
