import { translateErrorCode } from "../../api/errorCodes";
import type { TranslateFn } from "../../i18nTypes";

/** Backend reason codes as a translated, de-duplicated, `"; "`-joined string;
 * unknown codes fall back to the generic "other reason" text. */
export function reasonList(t: TranslateFn, codes: string[]): string {
  return [...new Set(codes)]
    .map((code) => translateErrorCode(t, code, t("confirmDialog.explain.reasonOther")))
    .join("; ");
}
