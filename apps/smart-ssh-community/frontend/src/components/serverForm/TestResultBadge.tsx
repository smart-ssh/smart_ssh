import { useTranslation } from "react-i18next";
import { Badge, Icon, type BadgeTone } from "../ui";
import { translateErrorCode } from "../../api/errorCodes";
import type { ConnectStepRecord, TestConnectionResult } from "../../api/types";

/** Badge for the outcome of a connection test (shown in the form and in the
 * test dialog). A `networkError` with a known error code shows the translated
 * message (Spec 0069, A5); a successful result shows the summed step duration
 * when `steps` carries measurements. */
export function TestResultBadge({ result }: { result: TestConnectionResult & { steps?: ConnectStepRecord[] } }) {
  const { t } = useTranslation();
  let tone: BadgeTone = "danger";
  let icon: "check" | "x" | "warn" = "x";
  let text: string;
  switch (result.kind) {
    case "success": {
      tone = "success";
      icon = "check";
      // Sum of the step durations; without any measured step the plain
      // success text stays.
      const timed = (result.steps ?? []).filter((s) => s.durationMs !== null);
      text =
        timed.length > 0
          ? t("serverForm.testResult.successTimed", {
              ms: timed.reduce((sum, s) => sum + (s.durationMs ?? 0), 0),
            })
          : t("serverForm.testResult.success");
      break;
    }
    case "authenticationFailed":
      text = t("serverForm.testResult.authFailed");
      break;
    case "hostKeyUnknown":
      tone = "warning";
      icon = "warn";
      text = t("serverForm.testResult.hostKeyUnknown");
      break;
    case "hostKeyMismatch":
      icon = "warn";
      text = t("serverForm.testResult.hostKeyMismatch");
      break;
    case "networkError":
      // Known code: translated message; a missing or unknown code shows
      // "Network error: <backend message>".
      text = translateErrorCode(
        t,
        result.code,
        t("serverForm.testResult.networkError", { message: result.message }),
      );
      break;
    case "timeout":
      text = t("serverForm.testResult.timeout");
      break;
  }
  return (
    <Badge
      tone={tone}
      square
      className="h-auto! min-h-5 py-0.5 text-left normal-case! tracking-normal!"
    >
      <Icon name={icon} className="mr-1 inline align-text-bottom" />
      {text}
    </Badge>
  );
}
