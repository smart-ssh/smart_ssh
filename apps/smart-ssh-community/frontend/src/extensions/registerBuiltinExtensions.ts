/** Registers the built-in settings sections (sessions and data, MCP server)
 * through the extension registry (Spec 0038, section 4; Spec 0037/0028). Must
 * be imported before the first render of the settings screen; that happens as a
 * module side effect of the import in `components/SettingsScreen.tsx`. */

import { McpServerSettings } from "../components/McpServerSettings";
import { SessionsAndDataSettings } from "../components/SessionsAndDataSettings";
import { registerSettingsSection } from "./registry";

// `label` is an i18n key, not display text: `resolveSectionLabel`
// (`lib/resolveSectionLabel.ts`) recognises it via `i18next.exists()`. The
// registry itself stays i18n-independent (see `registry.ts`).
registerSettingsSection({
  id: "chat-retention",
  label: "settings.categories.chatRetention",
  icon: "chat",
  component: SessionsAndDataSettings,
});
registerSettingsSection({
  id: "mcp-server",
  label: "settings.categories.mcpServer",
  icon: "plug",
  component: McpServerSettings,
});
