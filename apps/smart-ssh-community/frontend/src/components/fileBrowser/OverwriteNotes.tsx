import { useTranslation } from "react-i18next";
import type { ConfirmedOverwriteDto } from "../../api/types";

/** Issue #2275: what an overwrite confirmation says beyond the path: the file
 * a link leads to, and that the file is written in place. */
export function OverwriteNotes({ overwrite }: { overwrite: ConfirmedOverwriteDto }) {
  const { t } = useTranslation();
  return (
    <>
      {overwrite.linkTarget !== null && (
        <p className="mb-3 break-all">{t("fileBrowser.overwriteLink", { path: overwrite.linkTarget })}</p>
      )}
      {overwrite.inPlace && <InPlaceNotice />}
    </>
  );
}

/** `several`: above a list of files, of which some are written in place. */
export function InPlaceNotice({ several = false }: { several?: boolean }) {
  const { t } = useTranslation();
  return (
    <p className="mb-3 border border-warning-border bg-warning-subtle px-2 py-1.5 text-xs text-warning-fg-soft">
      {several ? t("fileBrowser.folderUpload.inPlaceNotice") : t("fileBrowser.overwriteInPlace")}
    </p>
  );
}
