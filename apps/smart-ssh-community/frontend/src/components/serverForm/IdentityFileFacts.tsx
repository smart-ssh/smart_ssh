import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { translateErrorCode } from "../../api/errorCodes";
import type { KeyFileFactsDto } from "../../api/types";
import { Icon, type IconName } from "../ui";

/** One finding line with its status icon (check / warn / info). */
function Finding({ icon, className, children }: { icon: IconName; className: string; children: ReactNode }) {
  return (
    <li className={`flex items-start gap-1.5 ${className}`}>
      <Icon name={icon} size={14} className="mt-0.5 shrink-0" />
      <span>{children}</span>
    </li>
  );
}

/** Spec 0076, B-3: zeigt den Vorab-Befund über eine Schlüsseldatei —
 * existiert sie, passen die Rechte, sieht sie wie ein OpenSSH-Schlüssel
 * aus, ist sie verschlüsselt. Ein Fehlbefund (`facts.problem`) hindert das
 * Speichern nicht, er wird nur angezeigt (B-3, letzter Satz). Eigene
 * Komponente statt Inline-JSX, damit `ServerForm` nicht noch länger wird —
 * reiner Anzeige-Baustein ohne eigenen Zustand. */
export function IdentityFileFacts({
  loading,
  facts,
  error,
  emptyPath,
  path,
}: {
  path: string;
  loading: boolean;
  facts: KeyFileFactsDto | null;
  /** The `inspect_key_file` call itself failed (e.g. an IPC error); without
   * this flag that would look like "not checked yet" and show nothing. */
  error: boolean;
  emptyPath: boolean;
}) {
  const { t } = useTranslation();
  if (emptyPath) return null;
  if (error) {
    return <ul className="mt-1 text-xs"><Finding icon="warn" className="text-warning-fg">{t("serverForm.identityFile.checkFailed")}</Finding></ul>;
  }
  if (facts === null) {
    return loading ? (
      <ul className="mt-1 text-xs"><Finding icon="info" className="text-fg-subtle">{t("serverForm.identityFile.checking")}</Finding></ul>
    ) : null;
  }

  const problemLine = facts.problem ? (
    <Finding icon="warn" className="text-warning-fg">
      {/* Issue #667 / Spec 0109 C3: the file is missing on this device. */}
      {facts.problem.code === "KEY_FILE_NOT_FOUND"
        ? `${t("errors.KEY_FILE_NOT_FOUND_ON_DEVICE")}: ${path}`
        : translateErrorCode(t, facts.problem.code, facts.problem.message)}
    </Finding>
  ) : (
    <Finding icon="check" className="text-success-fg">{t("serverForm.identityFile.looksValid")}</Finding>
  );

  // B-3 verlangt Existenz, Rechte, Gültigkeit UND Verschlüsselung — auch
  // wenn die Datei einen ungültigen Schlüssel enthält. Ohne `exists` ist
  // über Rechte oder Verschlüsselung nichts bekannt — dann bleibt es bei
  // der einen Zeile.
  if (!facts.exists) {
    return <ul className="mt-1 space-y-0.5 text-xs">{problemLine}</ul>;
  }

  // `permissions_too_open` is only reliably measured in
  // `OsKeyFileReader::inspect` (`key_files.rs`) when there is no problem at
  // all or the problem is `KEY_FILE_INVALID_KEY` — the only code that provably
  // arises after the permission check (it comes solely from
  // `read_and_classify`, which presupposes a successful `Probe`). For
  // `NotARegularFile` the check is never reached; for `NotReadable`/`TooLarge`
  // the DTO does not say whether they arose before or after it. Claiming
  // "permissions ok" there would assert a value that was never measured.
  const permissionsAreKnown = !facts.problem || facts.problem.code === "KEY_FILE_INVALID_KEY";

  return (
    <ul className="mt-1 space-y-0.5 text-xs">
      {problemLine}
      {permissionsAreKnown &&
        (facts.permissionsTooOpen ? (
          <Finding icon="warn" className="text-warning-fg">{t("serverForm.identityFile.permissionsTooOpen")}</Finding>
        ) : (
          <Finding icon="check" className="text-fg-subtle">{t("serverForm.identityFile.permissionsOk")}</Finding>
        ))}
      {/* `encrypted` ist nur aussagekräftig, wenn der Schlüssel überhaupt
       * gültig ist (bei einem Problem steht das Feld immer auf `false`,
       * s. `crate::dto::KeyFileFactsDto::from`). */}
      {!facts.problem && (
        <Finding icon="info" className="text-fg-subtle">
          {facts.encrypted
            ? t("serverForm.identityFile.encrypted")
            : t("serverForm.identityFile.notEncrypted")}
        </Finding>
      )}
    </ul>
  );
}
