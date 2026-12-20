import { useTranslation } from "react-i18next";
import { Icon } from "./ui";

interface SessionCapabilityPanelProps {
  /** Which half of the session view has no content (the server cannot serve it, or the profile turned the shell off). */
  kind: "noShell" | "noSftp";
  /** `noShell` only: the shell is off because the profile is set to "File
   * transfer only", not because the server refuses it. */
  fileTransferOnly?: boolean;
}

/** Placeholder for the terminal area (server without a shell, or a profile set to "File transfer only") or the file
 * browser area (server without SFTP), issue #1668. The pane stays reachable
 * through its toggle/tab so the user sees why it is empty. */
export function SessionCapabilityPanel({ kind, fileTransferOnly = false }: SessionCapabilityPanelProps) {
  const { t } = useTranslation();
  const key = kind === "noShell" && fileTransferOnly ? "noShellByChoice" : kind;
  const setting = t("serverForm.fileTransferOnlyLabel");
  return (
    <output
      data-testid={`session-capability-${kind}`}
      className="block h-full p-4 text-sm"
    >
      <div className="flex items-start gap-2 border border-warning-border-strong bg-warning-subtle p-3 text-warning-fg-softer">
        <Icon name="warn" className="mt-0.5 shrink-0 text-warning-fg" />
        <div className="min-w-0 space-y-1">
          <p className="break-words font-medium">{t(`session.${key}.title`)}</p>
          <p className="break-words">{t(`session.${key}.text`, { setting })}</p>
        </div>
      </div>
    </output>
  );
}
