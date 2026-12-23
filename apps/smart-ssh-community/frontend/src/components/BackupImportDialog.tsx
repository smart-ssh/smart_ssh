import type { TranslationKey } from "../i18nTypes";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import {
  backupKeyStatus,
  cancelBackupImport,
  commandErrorCode,
  confirmBackupImport,
  pickBackupImportFile,
  pickBackupSafetyDir,
  startBackupImport,
} from "../api/api";
import { translateErrorCode } from "../api/errorCodes";
import type {
  BackupCountsDto,
  BackupImportPreviewDto,
  BackupImportSummaryDto,
  BackupSecurityChangeDto,
} from "../api/api";
import { platformCapabilities, usePlatform } from "../lib/platform";
import { TECHNICAL_INPUT_PROPS } from "../lib/technicalInputProps";
import { Button, DialogFrame, Field, FIELD_CONTROL_CLASS, Icon } from "./ui";
import { BackupKeySetup } from "./BackupKeySetup";

interface Props {
  onClose: () => void;
  /** All views reload after a restore (I8). */
  onRestored: () => void;
}

const ERROR_KEYS: Record<string, TranslationKey> = {
  BACKUP_CANNOT_OPEN: "backup.errors.cannotOpen",
  BACKUP_CODE_TYPO: "backup.errors.typo",
  BACKUP_NOT_A_BACKUP: "backup.errors.notBackup",
  BACKUP_NEWER_VERSION: "backup.errors.newerVersion",
  BACKUP_IMPORT_CHANGED: "backup.errors.importChanged",
};

const COUNT_ROWS: (keyof BackupCountsDto)[] = ["servers", "groups", "rules", "notes", "aiProviders"];

/** Spec 0109, §7: file → code or passphrase → counts confirmation → summary.
 * The secret is sent once and dropped from state right after the call. */
export function BackupImportDialog({ onClose, onRestored }: Props) {
  const { t } = useTranslation();
  const { folderPicker } = platformCapabilities(usePlatform());
  const [fileName, setFileName] = useState<string | null>(null);
  const [kind, setKind] = useState<"code" | "passphrase">("code");
  const [secret, setSecret] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [preview, setPreview] = useState<BackupImportPreviewDto | null>(null);
  const [summary, setSummary] = useState<BackupImportSummaryDto | null>(null);
  const [needsKey, setNeedsKey] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const finished = useRef(false);
  const mounted = useRef(true);
  // A failed file choice: persistent (not cleared by the code/passphrase
  // switch) and answered by "Choose file again".
  const [pickError, setPickError] = useState<string | null>(null);

  const pick = (initial: boolean) => {
    setPickError(null);
    pickBackupImportFile(t("backup.import.pickTitle"))
      .then((name) => {
        if (!mounted.current) return;
        if (name !== null) setFileName(name);
        else if (initial) onClose();
        else if (fileName === "") setPickError(t("backup.import.pickFailed"));
      })
      .catch(() => {
        if (!mounted.current) return;
        setFileName("");
        setPickError(t("backup.import.pickFailed"));
      });
  };

  useEffect(() => {
    mounted.current = true;
    pick(true);
    return () => {
      mounted.current = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps -- opens the file picker once on mount
  }, []);

  // The names as the settings screens show them; only the local server's
  // tags have a text of their own.
  const settingName = (key: string) => {
    switch (key) {
      case "redRiskAlwaysConfirm":
        return t("aiProvider.redRiskAlwaysConfirmTitle");
      case "riskClassifierEnabled":
        return t("aiProvider.riskClassifierEnable");
      case "riskClassifierProviderId":
        return t("aiProvider.riskClassifierProvider");
      case "elevatedIdleTimeoutMinutes":
        return t("elevatedIdle.label");
      case "mcpServerEnabled":
        return t("mcpServer.enable");
      case "mcpServerConfirmTimeoutSecs":
        return t("mcpServer.confirmTimeoutLabel");
      case "localServerTags":
        return t("backup.confirm.security.keys.localServerTags");
      case "mcpServerAllowedServerIds":
        return t("mcpServer.allowListLabel");
      default:
        return key;
    }
  };

  const settingValue = (c: BackupSecurityChangeDto): ReactNode => {
    switch (c.valueKind) {
      case "bool":
        return t(c.value === "true" ? "backup.confirm.security.on" : "backup.confirm.security.off");
      case "count":
        return t("backup.confirm.security.entries", { count: Number(c.value) });
      case "unknownProvider":
        return t("backup.confirm.security.unknownProvider");
      case "text":
        // A provider name comes from the file: it is shown as data in an
        // element of its own and labelled, so it cannot pass as app text.
        return c.key === "riskClassifierProviderId" ? (
          <>
            <code className="font-mono break-all">{c.value ?? ""}</code>{" "}
            <span>({t("backup.confirm.security.providerNameInFile")})</span>
          </>
        ) : (
          (c.value ?? "")
        );
      case "none":
        return c.key === "riskClassifierProviderId"
          ? t("aiProvider.riskClassifierNoProvider")
          : t("backup.confirm.security.unset");
      default:
        if (c.key === "elevatedIdleTimeoutMinutes") {
          // The value the app acts on: 0 is "never", the rest is selectable.
          const minutes = Number(c.value);
          if (minutes === 0) return t("elevatedIdle.never");
          if (minutes === 5) return t("elevatedIdle.minutes5");
          if (minutes === 30) return t("elevatedIdle.minutes30");
          if (minutes === 60) return t("elevatedIdle.minutes60");
          return t("elevatedIdle.minutes15");
        }
        if (c.key === "mcpServerConfirmTimeoutSecs") {
          return `${Math.max(1, Math.round(Number(c.value) / 60))} ${t("mcpServer.confirmTimeoutUnit")}`;
        }
        return c.value ?? "";
    }
  };

  const describe = (err: unknown) => {
    const code = commandErrorCode(err) ?? "";
    // The safety backup needs the running host-key store; its restart step has its own text.
    if (code === "HOST_KEYS_RESTART_REQUIRED") return translateErrorCode(t, code, "");
    const key = ERROR_KEYS[code];
    return key ? t(key) : t("backup.errors.failed");
  };

  const close = () => {
    if (!finished.current) void cancelBackupImport().catch(() => undefined);
    onClose();
  };

  const open = async () => {
    if (busy || secret.trim() === "") return;
    const sent = secret;
    setBusy(true);
    setError(null);
    setSecret("");
    try {
      const result = await startBackupImport(kind, sent);
      if (result.imported) {
        finished.current = true;
        setSummary(result.imported);
      } else if (result.preview) {
        setPreview(result.preview);
      }
    } catch (err) {
      setError(describe(err));
    } finally {
      setBusy(false);
    }
  };

  const changeSafetyDir = async () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const dir = await pickBackupSafetyDir(t("backup.confirm.pickDirTitle"));
      if (dir !== null && mounted.current) {
        setPreview((p) => (p ? { ...p, safetyBackupDir: dir } : p));
      }
    } catch {
      if (mounted.current) setError(t("backup.confirm.changeSafetyDirFailed"));
    } finally {
      if (mounted.current) setBusy(false);
    }
  };

  const confirm = async () => {
    setBusy(true);
    setError(null);
    try {
      // I4.1: the safety backup needs the device's backup key.
      if (preview?.needsSafetyBackup !== false && !(await backupKeyStatus()).exists) {
        setNeedsKey(true);
        return;
      }
      const done = await confirmBackupImport();
      finished.current = true;
      setSummary(done);
    } catch (err) {
      // The local data changed since the preview and now needs a safety backup.
      const code = commandErrorCode(err);
      if (code === "BACKUP_KEY_REQUIRED") setNeedsKey(true);
      else if (code === "BACKUP_IMPORT_CHANGED") {
        // The pending import is gone: back to the file step, which offers
        // "Choose file again".
        setPreview(null);
        setFileName("");
        setPickError(describe(err));
      } else setError(describe(err));
    } finally {
      setBusy(false);
    }
  };

  if (fileName === null) return null;

  if (needsKey) {
    return (
      <BackupKeySetup
        mode="choose"
        onCancel={() => setNeedsKey(false)}
        onDone={() => {
          setNeedsKey(false);
          void confirm();
        }}
      />
    );
  }

  if (summary) {
    const done = () => {
      onClose();
      onRestored();
    };
    return (
      <DialogFrame
        layer="app"
        icon={<Icon name="file-check" />}
        title={t("backup.summary.title")}
        onClose={done}
        actions={
          <Button variant="primary" onClick={done}>
            {t("backup.summary.done")}
          </Button>
        }
      >
        <div className="space-y-2 break-words">
          <p>{t("backup.summary.counts", { ...summary.counts })}</p>
          {summary.safetyBackup && <p>{t("backup.summary.safety", { path: summary.safetyBackup })}</p>}
          {summary.previousDataFolder && <p>{t("backup.summary.folder", { name: summary.previousDataFolder })}</p>}
          {summary.hostKeysReloadFailed && <p>{t("backup.summary.hostKeysRestart")}</p>}
        </div>
      </DialogFrame>
    );
  }

  if (preview) {
    return (
      <DialogFrame
        layer="app"
        role="alertdialog"
        tone="danger"
        icon={<Icon name="warn" />}
        title={t("backup.confirm.title")}
        onClose={close}
        actions={
          <>
            <Button onClick={close} disabled={busy}>
              {t("common.cancel")}
            </Button>
            <Button variant="danger" onClick={() => void confirm()} disabled={busy}>
              {t("backup.confirm.replace")}
            </Button>
          </>
        }
      >
        <div className="space-y-3 break-words">
          <p>{t("backup.confirm.intro")}</p>
          <table className="w-full text-left">
            <thead>
              <tr>
                <th scope="col" className="font-medium">{t("backup.confirm.what")}</th>
                <th scope="col" className="font-medium">{t("backup.confirm.local")}</th>
                <th scope="col" className="font-medium">{t("backup.confirm.file")}</th>
              </tr>
            </thead>
            <tbody>
              {COUNT_ROWS.map((row) => (
                <tr key={row}>
                  <th scope="row" className="font-normal">{t(`backup.counts.${row}`)}</th>
                  <td>{preview.local[row]}</td>
                  <td>{preview.file[row]}</td>
                </tr>
              ))}
            </tbody>
          </table>
          <p>{t("backup.confirm.sessions", { count: preview.openSessions })}</p>
          {(preview.securityChanges.length > 0 || preview.securityLocalUnreadable) && (
            <div>
              {preview.securityChanges.length > 0 && <p>{t("backup.confirm.security.heading")}</p>}
              {preview.securityLocalUnreadable && (
                <p className="text-danger-fg-soft">{t("backup.confirm.security.unreadable")}</p>
              )}
              <ul className="list-disc pl-5">
                {preview.securityChanges.map((c) => (
                  <li key={c.key} className={c.relaxing ? "text-danger-fg-soft" : undefined}>
                    {settingName(c.key)}: {settingValue(c)}
                    {c.relaxing && <strong> ({t("backup.confirm.security.weaker")})</strong>}
                  </li>
                ))}
              </ul>
            </div>
          )}
          {preview.needsSafetyBackup && <p>{t("backup.confirm.safety", { dir: preview.safetyBackupDir })}</p>}
          {folderPicker && preview.needsSafetyBackup && (
            <Button type="button" onClick={() => void changeSafetyDir()} disabled={busy}>
              {t("backup.confirm.changeSafetyDir")}
            </Button>
          )}
          {error && <p role="alert" className="text-danger-fg-soft">{error}</p>}
        </div>
      </DialogFrame>
    );
  }

  return (
    <DialogFrame
      layer="app"
      icon={<Icon name="import" />}
      title={t("backup.import.title")}
      onClose={close}
      initialFocusRef={inputRef}
      onSubmit={(e) => {
        e.preventDefault();
        void open();
      }}
      actions={
        <>
          <Button type="button" onClick={close}>
            {t("common.cancel")}
          </Button>
          <Button type="submit" variant="primary" disabled={busy || secret.trim() === "" || fileName === ""}>
            {t("backup.import.open")}
          </Button>
        </>
      }
    >
      <div className="space-y-3 break-words">
        {pickError && (
          <div role="alert" className="space-y-2 text-danger-fg-soft">
            <p>{pickError}</p>
            <Button type="button" onClick={() => pick(false)}>
              {t("backup.import.chooseAgain")}
            </Button>
          </div>
        )}
        {fileName !== "" && <p>{t("backup.import.file", { name: fileName })}</p>}
        <fieldset className="grid gap-2 border-t border-border pt-3">
          <legend className="text-label pr-2">{t("backup.import.kind")}</legend>
          {(["code", "passphrase"] as const).map((k) => (
            <label
              key={k}
              className={`flex items-center gap-2 border px-3 py-2 narrow:min-h-11 ${
                kind === k ? "border-accent bg-surface-hover" : "border-border-strong"
              }`}
            >
              <input
                type="radio"
                name="backup-secret-kind"
                checked={kind === k}
                onChange={() => {
                  setKind(k);
                  setSecret("");
                  setError(null);
                }}
              />
              {t(k === "code" ? "backup.import.useCode" : "backup.import.usePassphrase")}
            </label>
          ))}
        </fieldset>
        <Field label={t(kind === "code" ? "backup.import.codeLabel" : "backup.import.passphraseLabel")} error={error ?? undefined}>
          {(p) => (
            <input
              {...p}
              {...TECHNICAL_INPUT_PROPS}
              ref={inputRef}
              type={kind === "code" ? "text" : "password"}
              autoComplete="off"
              className={FIELD_CONTROL_CLASS}
              value={secret}
              onChange={(e) => setSecret(e.target.value)}
            />
          )}
        </Field>
      </div>
    </DialogFrame>
  );
}
