import { isRealDir } from "../../lib/remotePath";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { type RemoteEntryDto } from "../../api/types";
import { Button, DialogFrame, Field, FIELD_CONTROL_CLASS, Icon } from "../ui";
import { TECHNICAL_INPUT_PROPS } from "../../lib/technicalInputProps";

/** Rows of the chmod checkbox matrix: owner/group/other, each with one bit
 * mask per column (r/w/x). Plain Unix permission bits, `0o755` style (Spec 0020). */
const CHMOD_ROWS: { key: "owner" | "group" | "other"; read: number; write: number; execute: number }[] = [
  { key: "owner", read: 0o400, write: 0o200, execute: 0o100 },
  { key: "group", read: 0o040, write: 0o020, execute: 0o010 },
  { key: "other", read: 0o004, write: 0o002, execute: 0o001 },
];

/** Spec 0054, Teil 3: chmod dialog. A checkbox matrix (owner/group/other x
 * r/w/x), the special bits (setuid/setgid/sticky) and a numeric octal input
 * edit the same `mode` state, so there is one source of truth: a checkbox
 * flips one bit (XOR), the numeric input re-parses the whole value. The
 * "recursive" option is shown for real directories only, in a warning tone.
 * `onConfirm` also reports whether the special bits differ from the entry's. */
export function ChmodDialog({
  entry,
  modeNote,
  onCancel,
  onConfirm,
}: {
  entry: RemoteEntryDto;
  /** Spec 0067, A5: note shown in elevated mode (e.g. that the mode is set as
   * root); `null` outside it. */
  modeNote: string | null;
  onCancel: () => void;
  onConfirm: (mode: number, recursive: boolean, applySpecialBits: boolean) => void;
}) {
  const { t } = useTranslation();
  const [mode, setMode] = useState(entry.permissionsOctal);
  // Always four octal digits (leading zero for plain modes, e.g. "0644"):
  // `permissionsOctal` carries the special bits (`& 0o7777`), and with only
  // three digits retyping "755" over a setuid "4755" would silently drop the
  // setuid bit, unlike the checkbox matrix.
  const [numericInput, setNumericInput] = useState(mode.toString(8).padStart(4, "0"));
  const [recursive, setRecursive] = useState(false);

  const applyMode = (next: number) => {
    setMode(next);
    setNumericInput(next.toString(8).padStart(4, "0"));
  };

  const toggleBit = (bit: number) => applyMode(mode ^ bit);

  // A recursive apply only touches folders' special bits when the user
  // changed them here (issue #624).
  const specialChanged = (mode & 0o7000) !== (entry.permissionsOctal & 0o7000);
  const fileBits = mode & 0o777;
  const folderBits = fileBits | ((fileBits & 0o444) >> 2);

  const handleNumericChange = (value: string) => {
    setNumericInput(value);
    if (/^[0-7]{1,4}$/.test(value)) {
      setMode(Number.parseInt(value, 8));
    }
  };

  return (
    <DialogFrame
      layer="sessionTab"
      icon={<Icon name="lock" />}
      size="sm"
      title={t("fileBrowser.chmod.title")}
      onClose={onCancel}
      onSubmit={(e) => {
        e.preventDefault();
        onConfirm(mode, recursive, specialChanged);
      }}
      actions={
        <>
          <Button onClick={onCancel}>{t("fileBrowser.cancel")}</Button>
          <Button type="submit" variant="primary">
            {t("fileBrowser.apply")}
          </Button>
        </>
      }
    >
      <p className="mb-3 font-mono text-xs break-all text-fg-subtle">{entry.path}</p>
      {modeNote && (
        <p className="mb-3 border border-warning/60 bg-warning-subtle/40 px-2 py-1 text-xs text-warning-fg-soft">
          <Icon name="warn" className="mr-1 inline align-text-bottom" /> {modeNote}
        </p>
      )}

      <table className="mb-3 w-full font-mono text-sm text-fg-muted" data-testid="chmod-grid">
        <thead>
          <tr className="text-fg-subtle">
            <th className="text-left font-normal">
              <span className="sr-only">{t("fileBrowser.chmodClassColumn")}</span>
            </th>
            <th className="font-normal">{t("fileBrowser.chmod.read")}</th>
            <th className="font-normal">{t("fileBrowser.chmod.write")}</th>
            <th className="font-normal">{t("fileBrowser.chmod.execute")}</th>
          </tr>
        </thead>
        <tbody>
          {CHMOD_ROWS.map((row) => (
            <tr key={row.key}>
              <td>{t(`fileBrowser.chmod.${row.key}`)}</td>
              {(
                [
                  [row.read, "read"],
                  [row.write, "write"],
                  [row.execute, "execute"],
                ] as const
              ).map(([bit, key]) => (
                <td key={bit} className="text-center">
                  <input
                    type="checkbox"
                    checked={(mode & bit) !== 0}
                    onChange={() => toggleBit(bit)}
                    aria-label={`${t(`fileBrowser.chmod.${row.key}`)}: ${t(`fileBrowser.chmod.${key}`)}`}
                    className="focus-ring-flush"
                  />
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>

      <fieldset className="mb-3 text-sm text-fg-muted">
        <legend className="sr-only">{t("fileBrowser.chmod.special")}</legend>
        <div className="flex flex-wrap gap-x-4 gap-y-1">
          {(
            [
              [0o4000, "setuid"],
              [0o2000, "setgid"],
              [0o1000, "sticky"],
            ] as const
          ).map(([bit, key]) => (
            <label key={key} className="flex items-center gap-1">
              <input
                type="checkbox"
                checked={(mode & bit) !== 0}
                onChange={() => toggleBit(bit)}
                className="focus-ring-flush"
              />
              {t(`fileBrowser.chmod.${key}`)}
            </label>
          ))}
        </div>
        <p className="mt-1 text-xs text-fg-subtle">{t("fileBrowser.chmod.specialHint")}</p>
      </fieldset>

      <Field label={t("fileBrowser.chmod.numeric")} className="mb-3">
        {(control) => (
          <input
            {...TECHNICAL_INPUT_PROPS}
            {...control}
            value={numericInput}
            onChange={(e) => handleNumericChange(e.target.value)}
            maxLength={4}
            className={`${FIELD_CONTROL_CLASS} w-24 font-mono`}
          />
        )}
      </Field>

      {isRealDir(entry) && (
        <label className="flex items-start gap-2 text-sm text-warning-fg-soft">
          <input
            type="checkbox"
            checked={recursive}
            onChange={(e) => setRecursive(e.target.checked)}
            className="mt-1 focus-ring-flush"
          />
          <span>
            <strong>{t("fileBrowser.chmod.recursive")}</strong>{" "}
            {t("fileBrowser.chmod.recursiveWarning")}
          </span>
        </label>
      )}
      {isRealDir(entry) && recursive && (
        <p className="mt-2 text-xs text-fg-muted">
          {t("fileBrowser.chmod.recursiveSummary", {
            folders: folderBits.toString(8).padStart(3, "0"),
            files: fileBits.toString(8).padStart(3, "0"),
          })}
        </p>
      )}
    </DialogFrame>
  );
}
