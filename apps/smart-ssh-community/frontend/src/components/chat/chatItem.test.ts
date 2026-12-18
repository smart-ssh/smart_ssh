// File-action labels show hidden characters in the path as visible escapes
// (Spec 0002 §4 item 4); the action itself keeps the original path.
import { describe, expect, it } from "vitest";
import type { AiAction } from "../../api/types";
import type { TranslateFn } from "../../i18nTypes";
import { describeAction } from "./chatItem";

// Echoes key and path, so the test does not depend on a language.
const t = ((key: string, opts?: { path?: string }) => `${key}:${opts?.path ?? ""}`) as unknown as TranslateFn;

describe("describeAction file labels", () => {
  it("escapes a zero-width space in a read path", () => {
    const action: AiAction = { ReadRemoteFile: { path: "/etc/a​b" } };
    expect(describeAction(t, action, null).label).toBe("actionCard.readFile:/etc/a\\u200bb");
  });

  it("escapes a carriage return in a write path and leaves the action untouched", () => {
    const action: AiAction = { WriteRemoteFile: { path: "/tmp/a\rb", content: "x" } };
    expect(describeAction(t, action, null).label).toBe("actionCard.writeFile:/tmp/a\\rb");
    expect(action).toEqual({ WriteRemoteFile: { path: "/tmp/a\rb", content: "x" } });
  });

  it("keeps a plain path unchanged", () => {
    expect(describeAction(t, { ReadRemoteFile: { path: "/etc/hosts" } }, null).label).toBe("actionCard.readFile:/etc/hosts");
    expect(describeAction(t, { WriteRemoteFile: { path: "/tmp/ü file.txt", content: "" } }, null).label).toBe(
      "actionCard.writeFile:/tmp/ü file.txt",
    );
  });
});
