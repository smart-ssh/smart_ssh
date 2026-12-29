// File-action labels show hidden characters in the path as visible escapes
// (Spec 0002 §4 item 4); the action itself keeps the original path.
import { describe, expect, it } from "vitest";
import type { AiAction } from "../../api/types";
import type { TranslateFn } from "../../i18nTypes";
import { describeAction } from "./chatItem";

// Echoes the key, so the test does not depend on a language.
const t = ((key: string) => key) as unknown as TranslateFn;

describe("describeAction file labels", () => {
  it("escapes a zero-width space in a read path", () => {
    const action: AiAction = { ReadRemoteFile: { path: "/etc/a​b" } };
    expect(describeAction(t, action, null).path).toBe("/etc/a\\u200bb");
  });

  it("escapes a carriage return in a write path and leaves the action untouched", () => {
    const action: AiAction = { WriteRemoteFile: { path: "/tmp/a\rb", content: "x" } };
    expect(describeAction(t, action, null).path).toBe("/tmp/a\\rb");
    expect(action).toEqual({ WriteRemoteFile: { path: "/tmp/a\rb", content: "x" } });
  });

  it("keeps a plain path unchanged", () => {
    expect(describeAction(t, { ReadRemoteFile: { path: "/etc/Hosts" } }, null)).toEqual({
      label: "actionCard.readFile",
      path: "/etc/Hosts",
    });
    expect(describeAction(t, { WriteRemoteFile: { path: "/tmp/ü file.txt", content: "" } }, null)).toEqual({
      label: "actionCard.writeFile",
      path: "/tmp/ü file.txt",
    });
  });
});
