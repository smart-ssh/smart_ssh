import type { ReactNode } from "react";
import { escapeHiddenChars } from "../../lib/hiddenChars";
import { withLeftoverPath } from "../../api/errorCodes";
import type { TranslationKey } from "../../i18nTypes";
import { useTranslation } from "react-i18next";
import { sftpCancelTransfer } from "../../api/api";
import { translateErrorCode } from "../../api/errorCodes";
import { formatBytes } from "../../lib/format";
import { formatDuration, formatSpeed } from "../../lib/transferRate";
import { Button, Icon } from "../ui";
import { Spinner } from "../ui/Spinner";
import type { Transfer } from "./shared";
import { StatusSquare, type StatusTone } from "../ui/StatusSquare";

interface TransferListProps {
  transfers: Transfer[];
  sessionId: string;
  /** Removes a finished transfer row. */
  onDismiss: (id: string) => void;
}

/** Full-width 6 px bar; `max` of 0 / unknown totals render no bar at all. */
function ProgressBar({ label, value, max }: { label: string; value: number; max: number }) {
  const now = Math.min(value, max);
  return (
    <div
      // eslint-disable-next-line jsx-a11y/prefer-tag-over-role -- full-width 6 px bar of the design; a native <progress> cannot be styled to it in all webviews
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={max}
      aria-valuenow={now}
      className="h-1.5 w-full bg-surface-raised"
    >
      <div className="h-full bg-accent" style={{ width: `${(now / max) * 100}%` }} />
    </div>
  );
}

/** One transfer block: status square, text, trailing icon button, optional body. */
function Block({
  tone,
  pulse,
  title,
  titleClass,
  wrap = false,
  action,
  children,
}: {
  tone: StatusTone;
  pulse?: boolean;
  title: ReactNode;
  titleClass: string;
  /** Let a long text (an error with its next step) wrap instead of being cut off. */
  wrap?: boolean;
  action: ReactNode;
  children?: ReactNode;
}) {
  return (
    <div className="space-y-1 px-3 py-1.5 text-xs">
      <div className="flex items-center gap-2">
        <StatusSquare tone={tone} pulse={pulse} />
        <span className={`min-w-0 flex-1 ${wrap ? "break-words" : "truncate"} ${titleClass}`}>{title}</span>
        {action}
      </div>
      {children}
    </div>
  );
}

/** One row, by state: finished with elevation ended, stopped, failed, or running. */
function TransferRow({
  transfer,
  sessionId,
  onDismiss,
}: {
  transfer: Transfer;
  sessionId: string;
  onDismiss: (id: string) => void;
}) {
  const { t } = useTranslation();
  const dismissButton = (
    <Button
      size="sm"
      variant="ghost"
      iconOnly
      onClick={() => onDismiss(transfer.id)}
      aria-label={t("common.close")}
      title={t("common.close")}
    >
      <Icon name="x" />
    </Button>
  );
  if (transfer.doneElevationEnded) {
    return (
      <Block
        tone="success"
        titleClass="text-fg-muted"
        title={
          <>
            {t("fileBrowser.transferDone", { name: transfer.fileName })}{" "}
            <span className="text-fg-subtle">{t("fileBrowser.transferElevationEnded")}</span>
          </>
        }
        action={dismissButton}
      />
    );
  }
  if (transfer.stopped) {
    return (
      <Block
        tone="warning"
        titleClass="text-fg-muted"
        // The path of a kept partial file comes last and must stay readable.
        wrap={transfer.incompleteRemotePath !== undefined}
        title={
          <>
            {t(
              transfer.stopped === "cancelled"
                ? "fileBrowser.transferCancelled"
                : "fileBrowser.transferStopped",
              { name: transfer.fileName },
            )}
            {transfer.entriesDone !== undefined && (
              <span className="text-fg-subtle">
                {" — "}
                {t("fileBrowser.entriesChanged", { count: transfer.entriesDone })}
              </span>
            )}
            {transfer.incompleteRemotePath && (
              <span className="text-warning-fg-soft">
                {" "}
                {t("fileBrowser.transferIncomplete", { path: escapeHiddenChars(transfer.incompleteRemotePath) })}
              </span>
            )}
          </>
        }
        action={dismissButton}
      />
    );
  }
  if (transfer.error) {
    return (
      <Block
        tone="danger"
        titleClass="text-danger-fg-soft"
        wrap
        title={
          <>
            {transfer.fileName}: {failureText(t, transfer)}
            {transfer.entriesDone !== undefined &&
              ` — ${t("fileBrowser.entriesChanged", { count: transfer.entriesDone })}`}
            {transfer.incompleteRemotePath && !namesTempFile(transfer.errorCode) && (
              <span className="text-warning-fg-soft">
                {" "}
                {t("fileBrowser.transferIncomplete", { path: escapeHiddenChars(transfer.incompleteRemotePath) })}
              </span>
            )}
          </>
        }
        action={dismissButton}
      />
    );
  }
  const countKind =
    transfer.kind === "delete" || transfer.kind === "chmod" || transfer.kind === "chown";
  // Spec 0054, part 3: one command on the server — no counts, no cancel.
  const onServer = countKind && transfer.entries?.onServer === true;
  const bar = countKind
    ? transfer.entries?.total != null && transfer.entries.total > 0
      ? { value: transfer.entries.done, max: transfer.entries.total }
      : null
    : transfer.totalBytes !== null && transfer.totalBytes > 0
      ? { value: transfer.bytesDone ?? 0, max: transfer.totalBytes }
      : null;
  return (
    <Block
      tone="accent"
      pulse
      titleClass="text-fg-muted"
      title={
        <>
          {t(
            ({
              upload: "fileBrowser.transferUpload",
              download: "fileBrowser.transferDownload",
              delete: "fileBrowser.transferDelete",
              chmod: "fileBrowser.transferChmod",
              chown: "fileBrowser.transferChown",
            } satisfies Record<typeof transfer.kind, TranslationKey>)[transfer.kind],
            { name: transfer.fileName },
          )}
          {transfer.totalBytes !== null && ` (${formatBytes(transfer.totalBytes)})`}
          {transfer.folder &&
            ` — ${t("fileBrowser.transferFiles", {
              done: transfer.folder.filesDone,
              total: transfer.folder.filesTotal,
            })}`}
        </>
      }
      action={
        onServer ? null : (
          <Button
            size="sm"
            variant="ghost"
            iconOnly
            onClick={() =>
              sftpCancelTransfer(sessionId, transfer.id).catch((err) =>
                console.warn("Could not cancel transfer:", err),
              )
            }
            aria-label={t("fileBrowser.transferCancel")}
            title={t("fileBrowser.transferCancel")}
          >
            <Icon name="x" />
          </Button>
        )
      }
    >
      {bar && !onServer && <ProgressBar label={transfer.fileName} value={bar.value} max={bar.max} />}
      <div className="flex flex-wrap justify-between gap-x-3 font-mono tabular-nums text-fg-subtle">
        {onServer ? (
          <output className="flex items-center gap-1.5 font-sans">
            <Spinner className="h-3 w-3" />
            {t("fileBrowser.onServerRunning")}
          </output>
        ) : countKind ? (
          <span>
            {transfer.entries?.total != null
              ? t("fileBrowser.entriesProgress", {
                  done: transfer.entries.done,
                  total: transfer.entries.total,
                })
              : (transfer.entries?.done ?? 0)}
          </span>
        ) : (
          <>
            <span className="inline-block min-w-[9rem]">
              {formatBytes(transfer.bytesDone ?? 0)}
              {transfer.totalBytes !== null && ` / ${formatBytes(transfer.totalBytes)}`}
            </span>
            <span className="inline-block min-w-[5.5rem]">{formatSpeed(transfer.rate?.speed ?? null)}</span>
            <span className="inline-block min-w-[6.5rem]">
              {transfer.rate?.etaSeconds != null
                ? t("fileBrowser.transferRemaining", { time: formatDuration(transfer.rate.etaSeconds) })
                : formatDuration(null)}
            </span>
          </>
        )}
      </div>
    </Block>
  );
}

/** Running and finished transfers with progress, cancel and result display. */
/** Issue #2275: these errors speak of a temporary file, so the row names it
 * with the error and not as an incomplete file. */
function namesTempFile(code: string | undefined): boolean {
  return code === "SFTP_REPLACE_RENAME_FAILED" || code === "SFTP_REPLACE_TEMP_LEFT";
}

function failureText(
  t: Parameters<typeof translateErrorCode>[0],
  row: { error?: string | null; errorCode?: string; incompleteRemotePath?: string },
): string {
  const text = translateErrorCode(t, row.errorCode, row.error ?? "");
  return namesTempFile(row.errorCode) ? withLeftoverPath(t, text, row.errorCode, row.incompleteRemotePath) : text;
}

export function TransferList({ transfers, sessionId, onDismiss }: TransferListProps) {
  return (
    <div className="divide-y divide-border border-b border-border bg-surface-sunken/60">
      {transfers.map((transfer) => (
        <TransferRow key={transfer.id} transfer={transfer} sessionId={sessionId} onDismiss={onDismiss} />
      ))}
    </div>
  );
}
