import { useTranslation } from "react-i18next";
import { Icon } from "./ui";

interface SessionCapabilityPanelProps {
  /** Which half of the session view the server cannot serve. */
  kind: "noShell" | "noSftp";
}

/** Placeholder for the terminal area (server without a shell) or the file
 * browser area (server without SFTP), issue #1668. The pane stays reachable
 * through its toggle/tab so the user sees why it is empty. */
export function SessionCapabilityPanel({ kind }: SessionCapabilityPanelProps) {
  const { t } = useTranslation();
  return (
    <output
      data-testid={`session-capability-${kind}`}
      className="block h-full p-4 text-sm"
    >
      <div className="flex items-start gap-2 border border-warning-border-strong bg-warning-subtle p-3 text-warning-fg-softer">
        <Icon name="warn" className="mt-0.5 shrink-0 text-warning-fg" />
        <div className="min-w-0 space-y-1">
          <p className="break-words font-medium">{t(`session.${kind}.title`)}</p>
          <p className="break-words">{t(`session.${kind}.text`)}</p>
        </div>
      </div>
    </output>
  );
}
