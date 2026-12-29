import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../api/api", async () => (await import("../test/apiMock")).createApiMock({}));

describe("registerBuiltinExtensions", () => {
  beforeEach(() => {
    vi.resetModules();
  });

  it("registers the built-in settings categories with their real components", async () => {
    const { listSettingsSections } = await import("./registry");
    await import("./registerBuiltinExtensions");
    const { SessionsAndDataSettings } = await import("../components/SessionsAndDataSettings");
    const { McpServerSettings } = await import("../components/McpServerSettings");

    const byId = new Map(listSettingsSections().map((section) => [section.id, section]));
    expect(byId.get("chat-retention")?.component).toBe(SessionsAndDataSettings);
    expect(byId.get("mcp-server")?.component).toBe(McpServerSettings);
  });
});
