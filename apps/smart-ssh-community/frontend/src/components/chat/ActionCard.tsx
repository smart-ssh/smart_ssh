import { type ChatItem, describeAction, splitInjectionReason, formatReason, truncateMcpClientName, decisionBadge } from "./chatItem";
import { SegmentRules, useRuleStaging } from "./RuleStaging";
import { CommandBlock } from "./CommandBlock";
import { RiskBadges, RiskHintFootnote } from "./RiskBadges";
import { useEffect, useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { cancelRunningCommand, takeChatContentIntoNote } from "../../api/api";
import { translateErrorCode } from "../../api/errorCodes";
import { type LiveOutput } from "../../lib/liveOutput";
import { LiveCommandOutput } from "../LiveCommandOutput";
import { formatBytes } from "../../lib/format";
import type { ActionResultPayload, ActionUserDecision, InjectionCheckState } from "../../api/types";
import { NoteDiffPreview } from "../NoteDiffPreview";
import { Button, Icon } from "../ui";
import { AutoExecRulesLine } from "../AutoExecRulesLine";
import { InjectionCheckStatus } from "../InjectionCheckStatus";
import { TECHNICAL_INPUT_PROPS } from "../../lib/technicalInputProps";
import { StatusSquare } from "../ui/StatusSquare";
import { CommandText } from "./CommandText";
import { escapeHiddenChars, HIDDEN_CHARS, hiddenCharEscape } from "../../lib/hiddenChars";

/** Card for an AI-proposed or MCP-submitted action: command, risk and decision badges, confirmation form, live and final result. */
export function ActionCard({
  item,
  liveOutput,
  waitingForInput = false,
  injectionCheck,
  onRespond,
  serverId,
  sessionId,
}: {
  item: Extract<ChatItem, { type: "action" }>;
  liveOutput?: LiveOutput;
  waitingForInput?: boolean;
  injectionCheck?: InjectionCheckState;
  onRespond: (actionId: string, decision: ActionUserDecision) => void;
  serverId: string;
  sessionId: string;
}) {
  const { t } = useTranslation();
  const { label, command, path } = describeAction(t, item.action, item.targetName);
  // Spec 0021, Abschnitt 6: a rejected action stays visible. `item.decision`
  // stays the filter engine's `Confirm{reason}`, not the user's choice, so the
  // rejection is detected via `userDecision` and overlays its own badge
  // instead of "confirmation needed".
  const rejectedByUser = item.responded && item.userDecision === "deny";
  const settled = item.settled;
  const blockedByFilter = typeof item.decision === "object" && "Deny" in item.decision;
  const badge = settled
    ? { text: t("actionCard.expired"), className: "text-danger-fg", icon: "x" as const }
    : rejectedByUser
    ? { text: t("actionCard.rejected"), className: "text-danger-fg", icon: "x" as const }
    : decisionBadge(t, item.decision);
  // An auto-executed card shows how the command ran in its header (bolt,
  // "Ran automatically", rules, exit code); other states keep their status
  // colour in the header label and icon, with a neutral frame.
  const autoExecHeader = item.decision === "AutoExec" && !settled && !rejectedByUser;
  const exitCode =
    item.result && item.result.kind !== "noteUpdate" && item.result.kind !== "fileRead" &&
    item.result.kind !== "fileWrite" && !item.result.cancelled
      ? (item.result.exitCode ?? "—")
      : null;
  // Issue #2123: the proposal's preview describes the proposed text only.
  const [commandEdited, setCommandEdited] = useState(false);
  const needsConfirmation = !item.responded && typeof item.decision === "object" && "Confirm" in item.decision;

  return (
    <div className="border border-border bg-surface-sunken text-sm">
      {/* Spec 0029, Abschnitt 2: Label — Lücke — Risiko-Badges —
       * Entscheidungs-Badge, alle in derselben Zeile, der rechte Cluster
       * rechtsbündig ans Zeilenende (`ml-auto`). Der Ursprungs-Badge (Spec
       * 0028) ist in der Positionierungs-Spec nicht erwähnt, reiht sich
       * aber sinngemäß vor die Risiko-Badges ein — der Entscheidungs-Badge
       * bleibt so, wie von der Spec verlangt, das letzte Element. */}
      <div className="flex flex-wrap items-center gap-2 border-b border-border px-3 py-2">
        {autoExecHeader ? (
          <AutoExecRulesLine rules={item.autoExecRules ?? []} />
        ) : (
          <>
            <span className="text-label text-fg">{label}</span>
            {path !== undefined && (
              // The path in its own element: letter case and spaces stay as
              // they are, hidden characters show as escapes, and a
              // right-to-left path cannot reorder the text around it.
              <bdi
                dir="ltr"
                data-testid="action-path"
                className="min-w-0 whitespace-pre-wrap break-all font-mono text-xs text-fg"
              >
                {path}
              </bdi>
            )}
          </>
        )}
        <div className="ml-auto flex flex-wrap items-center justify-end gap-1.5">
          {item.origin.kind === "mcp" && (
            <span
              className="font-heading bg-mcp-subtle px-2 py-0.5 text-xs font-semibold tracking-wide text-mcp-fg"
              title={t("actionCard.mcpOriginHint")}
            >
              {t("actionCard.mcpOrigin", {
                // Spec 0028: `clientName` comes unchecked from the MCP client
                // (handshake `clientInfo.name`); a malicious client could call
                // itself "Internal chat". The fixed "external tool (MCP)" text
                // in the template shows the origin regardless of the name; the
                // truncation keeps an overlong name from breaking the badge.
                name: truncateMcpClientName(
                  item.origin.clientName ?? t("actionCard.mcpOriginGeneric"),
                ),
              })}
            </span>
          )}
          <RiskBadges
            assessment={item.riskAssessment}
            pending={item.riskSecondOpinionPending}
            unavailable={item.secondOpinionUnavailable}
          />
          {!autoExecHeader && (
            <span className={`text-label inline-flex items-center gap-1 ${badge.className}`}>
              <Icon name={badge.icon} />
              {badge.text}
            </span>
          )}
          {autoExecHeader && exitCode !== null && (
            <span className="font-mono text-xs text-fg-subtle">{t("actionCard.exitCode", { code: exitCode })}</span>
          )}
        </div>
      </div>
      <div className="p-3">
      <RiskHintFootnote assessment={item.riskAssessment} />
      {command && (
        <CommandBlock
          command={command}
          struck={Boolean(settled || rejectedByUser || blockedByFilter)}
        />
      )}
      {item.outgoingPreview != null && !commandEdited && !settled && (needsConfirmation || item.decision === "AutoExec") && (
        // Issue #1855: the text the user confirms is the one with the
        // substitutions applied; both are evaluated by the filter. While the
        // card waits for the answer and on an automatic run (issue #2123);
        // after a confirmation the original is the record. Hidden while the
        // field holds an edit: the form then shows the edit's own preview.
        <div className="mt-2" data-testid="outgoing-preview">
          <p className="text-label text-fg-subtle">{t("actionCard.outgoingPreview")}</p>
          <PreviewText text={item.outgoingPreview} />
        </div>
      )}
      {item.usesStoredSudoPassword && (
        // Spec 0068, Teil 3: beim Schreiben ist Sudo ein möglicher
        // Fallback nach einem Rechte-Fehler — vorab angekündigt, nie still.
        <p className="mt-1 text-xs text-warning-fg-soft">
          <Icon name="key" className="mr-1 inline align-text-bottom" />
          {"WriteRemoteFile" in item.action
            ? t("actionCard.writeMayUseStoredSudoPassword")
            : t("actionCard.usesStoredSudoPassword")}
        </p>
      )}
      {"ProposeNoteUpdate" in item.action && (
        <div className="mt-2">
          <NoteDiffPreview
            previousContent={item.previousNoteContent}
            newContent={item.action.ProposeNoteUpdate.new_content}
          />
        </div>
      )}
      {/* Spec 0020, Abschnitt 4.2, Punkt 5: dieselbe Diff-Komponente wie bei
       * `ProposeNoteUpdate` — außer bei einer Binärdatei oder einer Datei über
       * der Vorschau-Grenze: dort ein Hinweis statt eines (sinnlosen) Text-Diffs. */}
      {"WriteRemoteFile" in item.action && (
        <div className="mt-2">
          {item.previousFile?.kind === "tooLarge" ? (
            <FileTooLargeHint newContent={item.action.WriteRemoteFile.content} />
          ) : item.previousFile?.kind === "binary" ? (
            <BinaryFileChangeHint
              oldSize={item.previousFile.size}
              newContent={item.action.WriteRemoteFile.content}
            />
          ) : (
            <NoteDiffPreview
              previousContent={item.previousFile?.content ?? null}
              newContent={item.action.WriteRemoteFile.content}
            />
          )}
        </div>
      )}
      {settled ? (
        <output className="mt-1 block text-xs text-danger-fg-soft">
          {t(
            settled === "reconnect"
              ? "actionCard.discardedAfterReconnect"
              : settled === "timeout"
                ? "actionCard.expiredTimeout"
                : "actionCard.expiredUnknown",
          )}
        </output>
      ) : rejectedByUser ? (
        <p className="mt-1 text-xs text-danger-fg-soft">{t("actionCard.rejectedByUser")}</p>
      ) : (
        <>
          {/* Spec 0024, Abschnitt 5: the stable `code` is translated via
           * `translateErrorCode`; an unknown or missing `code` falls back to
           * the formatted raw reason. */}
          {typeof item.decision === "object" && "Confirm" in item.decision && (
            <p className="mt-1 text-xs text-fg-subtle">
              {(() => {
                // The injection-suspicion confirmation carries the
                // checking AI's reason after a fixed marker; shown as plain text.
                const { text, injectionReason } = splitInjectionReason(
                  item.decision.Confirm.code,
                  item.decision.Confirm.reason,
                );
                return (
                  <>
                    {translateErrorCode(t, item.decision.Confirm.code, formatReason(text))}
                    {injectionReason !== null && (
                      <span className="mt-0.5 block" data-testid="injection-confirm-reason">
                        {t("chat.injectionConfirmReason", { reason: injectionReason })}
                      </span>
                    )}
                  </>
                );
              })()}
            </p>
          )}
          {typeof item.decision === "object" && "Deny" in item.decision && (
            <p className="mt-1 text-xs text-danger-fg-soft">
              {translateErrorCode(t, item.decision.Deny.code, formatReason(item.decision.Deny.reason))}
            </p>
          )}
        </>
      )}

      {needsConfirmation && (
        <ConfirmActionForm
          actionId={item.actionId}
          initialCommand={command}
          onRespond={onRespond}
          onEditedChange={setCommandEdited}
          serverId={serverId}
          sessionId={sessionId}
        />
      )}

      {/* Spec 0027, Abschnitt 2: nur für SuggestCommand relevant —
       * ReadRemoteFile/WriteRemoteFile laufen über SFTP, nicht über den
       * abbrechbaren Exec-Kanal (s. Spec, Abschnitt 5). */}
      {!item.result && "SuggestCommand" in item.action && item.startedAt !== null && (
        <RunningCommandIndicator
          actionId={item.actionId}
          startedAt={item.startedAt}
          waitingForInput={waitingForInput}
        />
      )}
      {!item.result && "SuggestCommand" in item.action && liveOutput && (
        <LiveCommandOutput output={liveOutput} />
      )}

      {item.result && <ActionResultView result={item.result} sessionId={sessionId} exitInHeader={autoExecHeader} />}
      {item.result && <InjectionCheckStatus check={injectionCheck} />}
      </div>
    </div>
  );
}

/** Spec 0027, Abschnitt 2: erscheint erst 5 Sekunden nach `startedAt`, ohne
 * dass bis dahin ein Ergebnis eingetroffen ist — rein clientseitiger
 * Timer, kein Backend-Event nötig. Der Button trennt bewusst nur die
 * Verbindung zu *diesem* Kommando (s. `cancelRunningCommand`), nicht die
 * SSH-Verbindung/Session — deshalb absichtlich nicht "Kommando stoppen"
 * (suggeriert einen garantierten Kill, den es nicht gibt, s. Spec
 * Abschnitt 3, letzter Absatz). */
export function RunningCommandIndicator({
  actionId,
  startedAt,
  waitingForInput,
}: {
  actionId: string;
  startedAt: number;
  waitingForInput: boolean;
}) {
  const { t } = useTranslation();
  const [now, setNow] = useState(() => Date.now());
  const [cancelling, setCancelling] = useState(false);

  useEffect(() => {
    const interval = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(interval);
  }, []);

  const elapsedSeconds = Math.floor((now - startedAt) / 1000);
  // The stop button is available immediately while the command
  // is probably waiting for input.
  if (elapsedSeconds < 5 && !waitingForInput) return null;

  const handleCancel = () => {
    setCancelling(true);
    cancelRunningCommand(actionId).catch(() => setCancelling(false));
  };

  return (
    <div className="mt-2 flex items-center gap-2 border border-border bg-surface-sunken px-2 py-1.5 text-xs text-fg-subtle">
      <StatusSquare tone="warning" pulse />
      <span className="flex-1">
        {waitingForInput
          ? t("actionCard.waitingForInputHint")
          : t("actionCard.runningSince", { seconds: elapsedSeconds })}
      </span>
      <Button size="sm" className="shrink-0" onClick={handleCancel} disabled={cancelling}>
        {cancelling ? t("actionCard.cancellingCommand") : t("actionCard.cancelCommand")}
      </Button>
    </div>
  );
}

/** The text a transform would send. An empty one is shown as such: hiding it
 * would leave the card looking as if it had no preview. */
function PreviewText({ text }: { text: string }) {
  const { t } = useTranslation();
  if (text === "") {
    return <p className="text-xs text-fg-subtle italic">{t("actionCard.outgoingPreviewEmpty")}</p>;
  }
  return <CommandBlock command={text} struck={false} />;
}

/** Confirmation form of a pending action: editable command (with staged filter rules) and Deny/Execute; calls `onRespond` with `deny`, `approve` or `editThenApprove`. */
export function ConfirmActionForm({
  actionId,
  initialCommand,
  onRespond,
  onEditedChange,
  serverId,
  sessionId,
}: {
  actionId: string;
  sessionId: string;
  initialCommand?: string;
  /** Told whether the field differs from the proposed command. */
  onEditedChange?: (edited: boolean) => void;
  onRespond: (actionId: string, decision: ActionUserDecision) => void;
  serverId: string;
}) {
  const { t } = useTranslation();
  // The field shows hidden characters as escapes (`\r`), like the card: a
  // textarea would draw a carriage return as a line break. Unchanged, the
  // original command is approved; an edit sends the text as shown, unless it still
  // holds a hidden character or a leftover escape (then Execute is blocked).
  const shownCommand = escapeHiddenChars(initialCommand ?? "");
  const [edited, setEdited] = useState(shownCommand);
  const command = initialCommand !== undefined && edited === shownCommand ? initialCommand : edited;
  // The hint stays while the field still holds an escape made from a hidden
  // character: an edited command that still holds one cannot be run.
  const hiddenEscapes = [...(initialCommand ?? "").matchAll(HIDDEN_CHARS)].map((m) => hiddenCharEscape(m[0]));
  const showsHiddenEscapes = hiddenEscapes.some((escape) => edited.includes(escape));
  // Text typed or pasted later can hold raw hidden characters too. An edited
  // command with either is not sent: what runs must be what the user sees.
  const editedShown = escapeHiddenChars(edited);
  const hasRawHidden = editedShown !== edited;
  const isEdited = initialCommand !== undefined && command !== initialCommand;
  const blocked = isEdited && (hasRawHidden || showsHiddenEscapes);
  // The escapes still in the field, named in the text beside Execute.
  const leftoverEscapes = blocked
    ? [
        ...new Set([
          ...hiddenEscapes.filter((escape) => edited.includes(escape)),
          ...[...edited.matchAll(HIDDEN_CHARS)].map((m) => hiddenCharEscape(m[0])),
        ]),
      ]
    : [];
  const hintId = useId();
  const blockedId = useId();
  const staging = useRuleStaging(sessionId, command, initialCommand !== undefined);
  useEffect(() => {
    onEditedChange?.(isEdited);
  }, [isEdited, onEditedChange]);
  // Issue #2123: the preview of the edited text, once it has been explained.
  const editedExplanation = isEdited && staging.explainedCommand === command ? staging.explanation : null;
  const editedPreview = editedExplanation?.outgoingPreview ?? null;
  // The edit is confirmed against the preview shown for it: until it has been
  // computed (or when that failed) there is nothing to confirm yet.
  const previewUnsettled = isEdited && staging.explainedCommand !== command;

  const handleApprove = () => {
    if (blocked || previewUnsettled) return;

    if (initialCommand !== undefined && command !== initialCommand) {
      onRespond(actionId, {
        decision: "editThenApprove",
        command,
        shownPreviewToken: editedExplanation?.outgoingPreviewToken ?? null,
      });
    } else {
      onRespond(actionId, { decision: "approve" });
    }
  };

  const canSaveRules =
    initialCommand !== undefined &&
    (staging.explanation?.segments.some((s) => s.state === "needsRule") ?? false);
  return (
    <div className="mt-3 space-y-3">
      {initialCommand !== undefined && (
        // A `label`, not a `div` — the caption is the field's
        // accessible name (without it screen readers announce an unnamed
        // text field in the confirmation dialog).
        <label className="flex flex-col gap-1">
          <span className="text-label text-fg-subtle">
            {t("confirmDialog.editableCommand")}
          </span>
          <textarea
            {...TECHNICAL_INPUT_PROPS}
            value={edited}
            onChange={(e) => setEdited(e.target.value)}
            rows={2}
            aria-describedby={showsHiddenEscapes || hasRawHidden ? hintId : undefined}
            className="w-full border border-warning-border-strong/50 bg-surface-sunken px-3 py-2 font-mono text-sm break-all text-fg"
          />
        </label>
      )}
      {/* The live region exists before its text does, so a screen reader
       * announces the text when it appears. Only the shown lines pull up
       * towards the field, so an empty region adds no gap. */}
      {initialCommand !== undefined && (
        <output id={hintId} className="block">
          {(showsHiddenEscapes || hasRawHidden) && (
            <div className="-mt-2 space-y-1">
              <p className="text-xs text-warning-fg-soft">{t("confirmDialog.hiddenCharsHint")}</p>
              {hasRawHidden && (
                <p
                  data-testid="edited-command-escaped"
                  className="font-mono text-xs break-all text-fg"
                >
                  <CommandText text={edited} />
                </p>
              )}
            </div>
          )}
        </output>
      )}
      {editedPreview !== null && (
        <div data-testid="edited-outgoing-preview">
          <p className="text-label text-fg-subtle">{t("actionCard.outgoingPreview")}</p>
          <PreviewText text={editedPreview} />
        </div>
      )}
      {previewUnsettled && staging.failed && (
        // The lookup of the edit's preview failed: Execute stays disabled, so
        // the card says what to do instead of leaving the user guessing.
        <p role="alert" data-testid="edited-outgoing-preview-failed" className="text-xs text-warning-fg-soft">
          {t("actionCard.outgoingPreviewFailed")}
        </p>
      )}
      {previewUnsettled && !staging.failed && (
        <output data-testid="edited-outgoing-preview-pending" className="block text-xs text-fg-subtle">
          {t("actionCard.outgoingPreviewPending")}
        </output>
      )}
      {initialCommand !== undefined && (
        <SegmentRules staging={staging} sessionId={sessionId} command={command} serverId={serverId} />
      )}
      <div className="flex flex-wrap items-center gap-2 border-t border-border pt-3">
        {blocked && (
          <p id={blockedId} role="alert" className="w-full text-xs text-warning-fg-soft">
            {t("confirmDialog.hiddenCharsBlocked", { escapes: leftoverEscapes.join(" ") })}
          </p>
        )}
        {canSaveRules && (
          <Button
            size="sm"
            className="narrow:min-h-11"
            disabled={staging.unsavedCount < 1 || staging.saving}
            onClick={staging.save}
          >
            <Icon name="shield" className="mr-1 inline align-text-bottom" />
            {t("confirmDialog.explain.saveRules", { count: staging.unsavedCount })}
          </Button>
        )}
        {/* Unsaved staged rules are only a hint; Execute does
         * not save them, Deny and Execute discard them. */}
        {staging.unsavedCount > 0 && (
          <span className="text-xs text-warning-fg-soft">
            {t("confirmDialog.explain.unsavedHint", { count: staging.unsavedCount })}
          </span>
        )}
        <div className="ml-auto flex flex-wrap items-center gap-2">
          <Button
            variant="danger"
            size="sm"
            className="px-4 py-1.5 narrow:min-h-11"
            onClick={() => onRespond(actionId, { decision: "deny" })}
          >
            <Icon name="x" className="mr-1 inline align-text-bottom" />
            {t("confirmDialog.deny")}
          </Button>
          {/* Allow colour (Spec 0009): no shared variant, so the policy-decision
           * look stays hand-written; the focus ring is the shared one. */}
          <Button variant="bare"
            type="button"
            onClick={handleApprove}
            disabled={blocked || previewUnsettled}
            aria-describedby={blocked ? blockedId : undefined}
            className="text-label bg-success px-4 py-1.5 narrow:min-h-11 text-success-subtle hover:bg-success-strong focus-ring disabled:cursor-not-allowed disabled:opacity-50"
          >
            <Icon name="play" className="mr-1 inline align-text-bottom" />
            {t("confirmDialog.execute")}
          </Button>
        </div>
      </div>
    </div>
  );
}

/** Größenvergleich statt eines Text-Diffs für eine binäre Zieldatei (Spec
 * 0020, Abschnitt 4.2, Punkt 5, letzter Satz) — Byte-Länge in UTF-8, analog
 * zur serverseitigen Größenermittlung (dort ebenfalls Byte-, nicht
 * Zeichenlänge). */
export function BinaryFileChangeHint({ oldSize, newContent }: { oldSize: number; newContent: string }) {
  const { t } = useTranslation();
  const newSize = new TextEncoder().encode(newContent).length;
  return (
    <p className="border border-border bg-surface-sunken px-2 py-1.5 text-xs text-fg-subtle">
      <Icon name="warn" className="mr-1 inline align-text-bottom" />
      {t("confirmDialog.binaryFileHint", {
        oldSize: formatBytes(oldSize),
        newSize: formatBytes(newSize),
      })}
    </p>
  );
}

/** Preview cap of the existing target file (mirrors `MAX_PREVIEW_FILE_BYTES` in app-logic). */
const PREVIEW_FILE_LIMIT_LABEL = "1 MiB";

/** The existing target file is over the preview cap (not binary, real size unknown). */
export function FileTooLargeHint({ newContent }: { newContent: string }) {
  const { t } = useTranslation();
  const newSize = new TextEncoder().encode(newContent).length;
  return (
    <p className="border border-border bg-surface-sunken px-2 py-1.5 text-xs text-fg-subtle">
      <Icon name="warn" className="mr-1 inline align-text-bottom" />
      {t("confirmDialog.fileTooLargeHint", {
        limit: PREVIEW_FILE_LIMIT_LABEL,
        newSize: formatBytes(newSize),
      })}
    </p>
  );
}

/** Finished output longer than this many lines is shown as a preview. */
export const OUTPUT_PREVIEW_LINES = 8;

/** Output block with an 8-line preview and a per-card "Show all" toggle (not persisted). */
export function CollapsibleOutput({ text, className, cut = false }: { text: string; className: string; cut?: boolean }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  // Real output ends with a newline; it is not an extra line.
  const body = text.endsWith("\n") ? text.slice(0, -1) : text;
  const lines = body.split("\n");
  const hidden = lines.length - OUTPUT_PREVIEW_LINES;
  const cutNotice = cut ? <p className="text-fg-subtle">… {t("chat.outputTruncated")}</p> : null;
  if (hidden <= 0) {
    return (
      <div>
        <pre className={`whitespace-pre-wrap ${className}`}>{body}</pre>
        {cutNotice}
      </div>
    );
  }
  return (
    <div>
      <pre className={`whitespace-pre-wrap ${className}`}>
        {expanded ? body : lines.slice(0, OUTPUT_PREVIEW_LINES).join("\n")}
      </pre>
      {(expanded || hidden > 0) && cutNotice}
      {!expanded && <p className="text-fg-subtle">{t("chat.outputMoreLines", { count: hidden })}</p>}
      <Button size="sm" aria-expanded={expanded} onClick={() => setExpanded((v) => !v)}>
        {expanded ? t("chat.outputShowLess") : t("chat.outputShowAll")}
      </Button>
    </div>
  );
}

/** Result of a finished action: note summary, file read/write outcome or command output with exit code (in the header when `exitInHeader`). */
export function ActionResultView({
  result,
  sessionId,
  exitInHeader = false,
}: {
  result: ActionResultPayload;
  sessionId: string;
  exitInHeader?: boolean;
}) {
  const { t } = useTranslation();
  if (result.kind === "noteUpdate") {
    return <p className="mt-2 text-xs text-success-fg-soft">{result.summary}</p>;
  }
  const truncate = (s: string, max = 2000) =>
    s.length > max ? `${s.slice(0, max)}\n… ${t("chat.outputTruncated")}` : s;
  const cap = (s: string, max = 2000) => s.slice(0, max);
  if (result.kind === "fileRead") {
    return (
      <div className="mt-2 space-y-1 border-t border-border pt-2 font-mono text-xs">
        <div className="flex items-start justify-between gap-2 font-sans">
          <TakeIntoNoteButton sessionId={sessionId} content={result.content} />
        </div>
        <pre className="whitespace-pre-wrap text-fg-muted">{truncate(result.content)}</pre>
      </div>
    );
  }
  if (result.kind === "fileWrite") {
    return (
      <div className="mt-2 space-y-1 text-xs text-success-fg-soft">
        <p><Icon name="check" className="mr-1 inline align-text-bottom" /> {t("chat.fileWritten", { path: result.path })}</p>
        {result.backupPath && <p className="text-fg-subtle">Backup: {result.backupPath}</p>}
        {result.usedSudoPassword && (
          <p className="text-warning-fg-soft"><Icon name="key" className="mr-1 inline align-text-bottom" /> {t("chat.writtenWithSudoPassword")}</p>
        )}
      </div>
    );
  }
  const noteContent = [result.stdout, result.stderr].filter(Boolean).join("\n");
  return (
    <div className="mt-2 space-y-1 border-t border-border pt-2 font-mono text-xs">
      {/* Spec 0027, Abschnitt 4: bei Abbruch statt "exit code: —" ein
       * expliziter Hinweis — ein fehlender Exit-Code allein sähe sonst wie
       * eine Störung statt eines bewussten Nutzer-Abbruchs aus. */}
      {result.cancelled ? (
        <p className="font-sans text-warning-fg-soft"><Icon name="warn" className="mr-1 inline align-text-bottom" />{t("actionCard.commandCancelledNotice")}</p>
      ) : null}
      {result.truncated ? (
        <p className="font-sans text-warning-fg-soft"><Icon name="warn" className="mr-1 inline align-text-bottom" />{t("actionCard.commandTruncatedNotice")}</p>
      ) : null}
      {noteContent && (
        <div className="flex items-start justify-between gap-2 font-sans">
          <TakeIntoNoteButton sessionId={sessionId} content={noteContent} />
        </div>
      )}
      {result.stdout && (
        <CollapsibleOutput text={cap(result.stdout)} cut={result.stdout.length > 2000} className="text-fg-subtle" />
      )}
      {result.stderr && (
        <CollapsibleOutput text={cap(result.stderr)} cut={result.stderr.length > 2000} className="text-danger-fg-soft" />
      )}
      {!result.cancelled && !exitInHeader && <p className="text-fg-subtle">{t("actionCard.exitCode", { code: result.exitCode ?? "—" })}</p>}
    </div>
  );
}

/** Spec 0040, Abschnitt 6: "In Notiz übernehmen" — startet über
 * `takeChatContentIntoNote` denselben `ProposeNoteUpdate`-Bestätigungsablauf
 * wie ein KI-Vorschlag (inkl. Diff-Vorschau), vorbefüllt mit `content`
 * dieser einen Zeile. Der neu vorgeschlagene Eintrag erscheint wie jeder
 * andere `chat-action-proposed`-Eintrag als eigene Karte im Chat-Verlauf
 * (`onChatActionProposed` in `useChatTranscript`) — dieser Button selbst zeigt
 * keinen eigenen Dialog, nur einen kurzen Sende-/Fehler-Zustand. */
export function TakeIntoNoteButton({
  sessionId,
  content,
  onStateChange,
}: {
  sessionId: string;
  content: string;
  /** Optional: lets `AssistantMessageView` keep its hover-hidden action bar
   * visible during a running or failed attempt; callers whose button is always
   * visible omit it. */
  onStateChange?: (state: "idle" | "sending" | "error") => void;
}) {
  const { t } = useTranslation();
  const [state, setState] = useState<"idle" | "sending" | "error">("idle");

  const handleClick = () => {
    setState("sending");
    onStateChange?.("sending");
    takeChatContentIntoNote(sessionId, content)
      .then(() => {
        setState("idle");
        onStateChange?.("idle");
      })
      .catch(() => {
        setState("error");
        onStateChange?.("error");
      });
  };

  return (
    <Button
      size="sm"
      className="shrink-0"
      onClick={handleClick}
      disabled={state === "sending"}
      title={t("actionCard.takeIntoNote")}
    >
      {state === "error" ? t("actionCard.takeIntoNoteFailed") : t("actionCard.takeIntoNote")}
    </Button>
  );
}

