import { useTranslation } from "react-i18next";
import { escapeHiddenChars } from "../../lib/hiddenChars";
import { Button, DialogFrame, Icon } from "../ui";
import { InPlaceNotice } from "./OverwriteNotes";
import type { useSftpTransfers } from "./useSftpTransfers";

type FolderConfirm = NonNullable<ReturnType<typeof useSftpTransfers>["folderConfirm"]>;

/** Confirmation before a folder upload overwrites existing files. */
export function FolderConfirmDialog({
  folderConfirm,
  onCancel,
  onConfirm,
}: {
  folderConfirm: FolderConfirm;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const { t } = useTranslation();
  return (
    <DialogFrame
      layer="sessionTab"
      icon={<Icon name="folder" />}
      title={t("fileBrowser.folderUpload.conflictTitle")}
      onClose={onCancel}
      actions={
        <>
          <Button onClick={onCancel}>{t("fileBrowser.cancel")}</Button>
          <Button variant="danger" onClick={onConfirm}>
            {t("fileBrowser.overwrite")}
          </Button>
        </>
      }
    >
      <p className="mb-3">
        {t("fileBrowser.folderUpload.conflictBody", {
          name: folderConfirm.preview.folderName,
          count: folderConfirm.preview.overwrites.length,
        })}
      </p>
      {folderConfirm.preview.overwrites.some((file) => file.inPlace) && <InPlaceNotice several />}
      <ul className="max-h-48 overflow-y-auto border border-border bg-surface-sunken px-2 py-1.5 font-mono text-xs break-all text-fg-muted">
        {folderConfirm.preview.overwrites.map((file) => (
          <li key={file.path} className="mb-1">
            {escapeHiddenChars(file.path)}
            {file.linkTarget !== null && (
              <span className="block pl-3">
                <span className="block font-sans break-normal">{t("fileBrowser.overwriteLink")}</span>
                {escapeHiddenChars(file.linkTarget)}
              </span>
            )}
            {file.inPlace && (
              <span className="block pl-3 font-sans break-normal text-warning-fg-soft">
                {t("fileBrowser.folderUpload.inPlaceEntry")}
              </span>
            )}
          </li>
        ))}
      </ul>
    </DialogFrame>
  );
}
