import { dynamicKey } from "../../i18nTypes";
import { useTranslation } from "react-i18next";
import type { FolderUploadSummaryDto } from "../../api/types";
import { DialogRows } from "./DialogRows";
import { translateErrorCode, withLeftoverPath } from "../../api/errorCodes";
import { Button, DialogFrame, Icon } from "../ui";

interface FolderSummaryDialogProps {
  folderSummary: FolderUploadSummaryDto;
  onClose: () => void;
}

/** Result of a folder upload: counts plus the failed and skipped entries. */
export function FolderSummaryDialog({ folderSummary, onClose }: FolderSummaryDialogProps) {
  const { t } = useTranslation();
  return (
    <DialogFrame
      layer="sessionTab"
      icon={<Icon name="folder" />}
      title={t("fileBrowser.folderUpload.summaryTitle", { name: folderSummary.folderName })}
      onClose={() => onClose()}
      actions={
        <Button variant="primary" onClick={() => onClose()}>
          {t("fileBrowser.folderUpload.close")}
        </Button>
      }
    >
      <DialogRows
        rows={[
          { label: t("fileBrowser.folderUpload.uploaded"), value: String(folderSummary.filesUploaded) },
          { label: t("fileBrowser.folderUpload.skipped"), value: String(folderSummary.skipped.length) },
          { label: t("fileBrowser.folderUpload.failed"), value: String(folderSummary.failed.length) },
        ]}
      />
      {folderSummary.notAttempted > 0 && (
        <p className="mb-3 text-warning-fg-soft">
          {t("fileBrowser.folderUpload.notAttempted", { count: folderSummary.notAttempted })}
        </p>
      )}
      <ul className="max-h-60 overflow-y-auto border border-border bg-surface-sunken px-2 py-1.5 text-xs text-fg-muted">
        {folderSummary.failed.map((f) => (
          <li key={"f:" + f.path} className="break-all">
            <span className="text-danger-fg">{t("fileBrowser.folderUpload.failed")}:</span>{" "}
            <span className="font-mono">{f.path}</span> —{" "}
            {f.errorCode === "SFTP_UPLOAD_FOLDER_NOT_PRIVATE"
              ? t("fileBrowser.folderUpload.notPrivateEntry")
              : withLeftoverPath(t, translateErrorCode(t, f.errorCode, f.error), f.errorCode, f.leftoverPath)}
          </li>
        ))}
        {folderSummary.skipped.map((e) => (
          <li key={"s:" + e.path} className="break-all">
            <span className="text-warning-fg-soft">{t("fileBrowser.folderUpload.skipped")}:</span>{" "}
            <span className="font-mono">{e.path}</span> —{" "}
            {t(dynamicKey("fileBrowser.folderUpload.reason." + e.reason))}
          </li>
        ))}
      </ul>
    </DialogFrame>
  );
}
