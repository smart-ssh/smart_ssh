import { useRef } from "react";
import { useTranslation } from "react-i18next";
import { Button, DialogFrame, Icon } from "../ui";

interface UnsafeSftpServerDialogProps {
  /** The `sftp-server` path the safety check reported. */
  path: string;
  onCancel: () => void;
  onConfirm: () => void;
}

/** Spec 0067, A3: asked before the elevated mode starts although the ownership/permission check of `sftp-server` failed. "Cancel" is focused and is what Escape does; the consent covers this one start. */
export function UnsafeSftpServerDialog({ path, onCancel, onConfirm }: UnsafeSftpServerDialogProps) {
  const { t } = useTranslation();
  const cancelRef = useRef<HTMLButtonElement>(null);
  return (
    <DialogFrame
      layer="sessionTab"
      icon={<Icon name="warn" />}
      size="md"
      role="alertdialog"
      title={t("fileElevation.unsafeStartTitle")}
      onClose={onCancel}
      initialFocusRef={cancelRef}
      actions={
        <>
          <Button ref={cancelRef} onClick={onCancel}>
            {t("fileBrowser.cancel")}
          </Button>
          <Button variant="danger" onClick={onConfirm}>
            {t("fileElevation.unsafeStartConfirm")}
          </Button>
        </>
      }
    >
      <p>{t("fileElevation.unsafeStartBody", { path })}</p>
      <code
        className="mt-2 block break-all rounded border border-border-strong bg-surface-sunken px-2 py-1.5 font-mono text-xs text-fg"
        data-testid="unsafe-sftp-server-path"
      >
        {path}
      </code>
    </DialogFrame>
  );
}
