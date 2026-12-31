import { useTranslation } from "react-i18next";
import { formatBytes } from "../../lib/format";
import { previewReadFailureHint } from "../../lib/previewReadFailure";
import { Button, DialogFrame, Icon } from "../ui";
import { NoteDiffPreview } from "../NoteDiffPreview";
import { DialogRows } from "./DialogRows";
import { OverwriteNotes } from "./OverwriteNotes";
import type { UploadConflict } from "./shared";

interface UploadConflictDialogProps {
  conflict: UploadConflict;
  elevated: boolean;
  elevatedUser: string | null;
  onCancel: () => void;
  onConfirm: () => void;
}

/** Asks before an upload overwrites an existing remote file, with a diff preview. */
export function UploadConflictDialog({ conflict, elevated, elevatedUser, onCancel, onConfirm }: UploadConflictDialogProps) {
  const { t } = useTranslation();
  return (
    <DialogFrame
      layer="sessionTab"
      icon={<Icon name="upload" />}
      title={elevated ? t("fileElevation.overwriteTitle", { user: elevatedUser }) : t("fileBrowser.uploadConflict.title")}
      onClose={() => onCancel()}
      actions={
        <>
          <Button onClick={() => onCancel()}>{t("fileBrowser.cancel")}</Button>
          <Button variant="danger" onClick={onConfirm}>
            {t("fileBrowser.overwrite")}
          </Button>
        </>
      }
    >
      <p className="mb-2 font-mono text-xs break-all text-fg">{conflict.remotePath}</p>
      <p className="mb-3">{t("fileBrowser.uploadConflict.body")}</p>
      <OverwriteNotes overwrite={conflict.overwrite} />
      {conflict.localPreview.text !== null && conflict.remoteText !== null ? (
        <NoteDiffPreview
          previousContent={conflict.remoteText}
          newContent={conflict.localPreview.text}
        />
      ) : (
        <>
          {conflict.remoteReadFailure ? (
            <p className="border border-border bg-surface-sunken px-2 py-1.5 text-xs text-fg-subtle">
              {t(
                previewReadFailureHint(conflict.remoteReadFailure).key,
                previewReadFailureHint(conflict.remoteReadFailure).options,
              )}
            </p>
          ) : (
            <>
              <p className="mb-2 text-xs text-fg-subtle">{t("fileBrowser.noTextDiff")}</p>
              <DialogRows
                rows={[
                  { label: t("fileBrowser.uploadConflict.currentSize"), value: formatBytes(conflict.remoteSize) },
                  { label: t("fileBrowser.uploadConflict.newSize"), value: formatBytes(conflict.localPreview.size) },
                ]}
              />
            </>
          )}
        </>
      )}
    </DialogFrame>
  );
}
