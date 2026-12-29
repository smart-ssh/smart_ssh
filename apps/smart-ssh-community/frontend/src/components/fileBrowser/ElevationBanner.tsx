import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { Button, Icon } from "../ui";
import { ElevationNotice } from "./ElevationNotice";

interface ElevationBannerProps {
  /** Target user of the elevated session; `null` while unknown. */
  elevatedUser: string | null;
  /** Path of an unsafe `sftp-server` binary; shows the extra warning when set. */
  warningPath: string | null | undefined;
  /** Issue #1192: `sftp-server` logs each request to the server's auth log. */
  serverLogging?: boolean;
  /** Issue #1195: for the one-time notice; without it no notice is shown. */
  serverId?: string;
  /** Issue #1195: sudo needed no password (`sudo_auth` = `nopasswd`). */
  passwordless?: boolean;
  onToggleOff: () => void;
}

/** Spec 0067: banner while the elevated mode is on (with the switch-off button),
 * the one-time `ElevationNotice`, and the unsafe-server warning. */
export function ElevationBanner({ elevatedUser, warningPath, serverLogging = false, serverId, passwordless = false, onToggleOff }: ElevationBannerProps) {
  const { t } = useTranslation();
  const toggleOffRef = useRef<HTMLButtonElement>(null);
  // The banner appears only because the user just started the elevated mode, which removes the "Elevated rights" button they used (and, after "Start anyway", the dialog that returned focus there). Without this the focus would fall back to the page body (issue #2059), but a focus the user placed elsewhere stays.
  useEffect(() => {
    // Only when the focus was lost: the user may have moved it elsewhere while the check ran.
    const active = document.activeElement;
    if (!active || active === document.body) toggleOffRef.current?.focus();
  }, []);
  return (
    <>
      <div
        role="alert"
        className="text-label flex items-center gap-2 border-b border-warning-strong bg-warning px-3 py-1.5 !text-surface-sunken"
      >
        <span className="flex-1"><Icon name="warn" className="mr-1 inline align-text-bottom" /> {t("fileElevation.banner", { user: elevatedUser })}
          {serverLogging && ` ${t("fileElevation.bannerLogged")}`}
        </span>
        <Button variant="bare"
          ref={toggleOffRef}
          type="button"
          onClick={onToggleOff}
          // The focus lands here while the user may still hold Enter from "Start anyway" in the dialog; a repeated key must not end the mode again at once (issue #2059). The A5 guard only covers dialogs.
          onKeyDown={(event) => {
            if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault();
          }}
          className="min-h-11 border border-surface-sunken/40 px-3 py-0.5 narrow:min-h-11 hover:bg-warning-strong focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-surface-sunken"
        >
          {t("fileElevation.toggleOff")}
        </Button>
      </div>
      <ElevationNotice
        key={elevatedUser ?? ""}
        serverId={serverId}
        elevatedUser={elevatedUser ?? ""}
        serverLogging={serverLogging}
        passwordless={passwordless}
      />
      {warningPath && (
        <div role="alert" className="border-b border-danger-border bg-danger-subtle px-3 py-1.5 text-xs text-danger-fg-softer">
          {t("fileElevation.failure.sftpServerUnsafe", { path: warningPath })}
        </div>
      )}
    </>
  );
}
