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

export function InPlaceNotice() {
  const { t } = useTranslation();
  return (
    <p className="mb-3 border border-warning-border bg-warning-subtle px-2 py-1.5 text-xs text-warning-fg-soft">
      {t("fileBrowser.overwriteInPlace")}
    </p>
  );
}
