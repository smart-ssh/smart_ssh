import type { TFunction } from "i18next";
import type { McpStartFailure } from "../api/types";

/** Spec 0028, §8a: what failed and what that means for the token. */
export function mcpStartFailureText(t: TFunction, failure: McpStartFailure): string {
  const what = failure.portInUse ? t("mcpServer.startFailedPortInUse") : t("mcpServer.startFailed");
  const token = failure.tokenRenewed
    ? t("mcpServer.tokenRenewedAfterFailure")
    : t("mcpServer.tokenNotRenewedAfterFailure");
  return `${what} ${token}`;
}

/** Error codes of a failed MCP server start (`start_failure_code` in
 * `app_shell::mcp_settings`; a Rust test checks both stay in step). */
export function mcpStartFailureFromCode(code: string | null): McpStartFailure | null {
  switch (code) {
    case "mcp_start_port_in_use":
      return { portInUse: true, tokenRenewed: true };
    case "mcp_start_failed":
      return { portInUse: false, tokenRenewed: true };
    case "mcp_start_port_in_use_token_not_renewed":
      return { portInUse: true, tokenRenewed: false };
    case "mcp_start_token_not_renewed":
      return { portInUse: false, tokenRenewed: false };
    default:
      return null;
  }
}
