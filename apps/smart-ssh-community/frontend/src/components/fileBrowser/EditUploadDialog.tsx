import { useTranslation } from "react-i18next";
import { previewReadFailureHint } from "../../lib/previewReadFailure";
import { formatBytes } from "../../lib/format";
import { escapeHiddenChars } from "../../lib/hiddenChars";
import type { UploadOffer } from "../../hooks/useLocalEditSession";
import { NoteDiffPreview } from "../NoteDiffPreview";
import { DialogRows } from "./DialogRows";
import { OverwriteNotes } from "./OverwriteNotes";
import { Button, DialogFrame, Icon } from "../ui";

interface EditUploadDialogProps {
  offer: UploadOffer;
  /** The remote path the copy is uploaded to. */
  remotePath: string;
  /** Identity chosen by "Upload as <user>"; `null` = no explicit choice (the
   * edit session's own identity applies, see `sessionElevatedUser`). */
  uploadAs: { user: string | null } | null;
  sessionElevatedUser: string | null | undefined;
  onCancel: () => void;
  onConfirm: () => void;
}

/** Spec 0054, Teil 4: confirmation before an edited copy is uploaded: a diff
 * of remote vs. local text, or the new size / a read-failure hint when no
 * diff is possible; warns if the remote file changed since the download. */
export function EditUploadDialog({
  offer,
  remotePath,
  uploadAs,
  sessionElevatedUser,
  onCancel,
  onConfirm,
}: EditUploadDialogProps) {
  const { t } = useTranslation();
  const user = uploadAs ? uploadAs.user : sessionElevatedUser;
  return (
    <DialogFrame
      layer="sessionTab"
      icon={<Icon name="upload" />}
      title={
        user ? t("fileElevation.editUploadTitle", { user }) : t("fileBrowser.localEdit.uploadTitle")
      }
      onClose={onCancel}
      actions={
        <>
          <Button onClick={onCancel}>{t("fileBrowser.cancel")}</Button>
          <Button variant="primary" onClick={onConfirm}>
            {t("fileBrowser.upload")}
          </Button>
        </>
      }
    >
      {offer.remoteChangedSinceDownload && (
        <p className="mb-3 border border-danger-border-strong/50 bg-danger-subtle/40 px-2 py-1.5 text-xs text-danger-fg-soft">
          {t("fileBrowser.localEdit.remoteChanged")}
        </p>
      )}
      <p className="mb-3 font-mono text-xs break-all text-fg">{escapeHiddenChars(remotePath)}</p>
      <OverwriteNotes overwrite={offer.overwrite} />
      {offer.localText !== null && offer.remoteText !== null ? (
        <NoteDiffPreview previousContent={offer.remoteText} newContent={offer.localText} />
      ) : (
        <>
          {offer.remoteReadFailure ? (
            <p className="border border-border bg-surface-sunken px-2 py-1.5 text-xs text-fg-subtle">
              {t(
                previewReadFailureHint(offer.remoteReadFailure).key,
                previewReadFailureHint(offer.remoteReadFailure).options,
              )}
            </p>
          ) : (
            <>
              <p className="mb-2 text-xs text-fg-subtle">{t("fileBrowser.noTextDiff")}</p>
              <DialogRows
                rows={[{ label: t("fileBrowser.uploadConflict.newSize"), value: formatBytes(offer.localSize) }]}
              />
            </>
          )}
        </>
      )}
    </DialogFrame>
  );
}
