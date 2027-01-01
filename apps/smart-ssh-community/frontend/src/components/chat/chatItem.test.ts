// File-action labels carry the action's path as it is; `FilePath` makes it
// readable (Spec 0002 §4 item 4).
import { describe, expect, it } from "vitest";
import type { AiAction } from "../../api/types";
import type { TranslateFn } from "../../i18nTypes";
import { describeAction } from "./chatItem";

// Echoes the key, so the test does not depend on a language.
const t = ((key: string) => key) as unknown as TranslateFn;

describe("describeAction file labels", () => {
  it("passes a read path on unchanged", () => {
    expect(describeAction(t, { ReadRemoteFile: { path: "/etc/a\u200bb" } }, null)).toEqual({
      label: "actionCard.readFile",
      path: "/etc/a\u200bb",
    });
  });

  it("passes a write path on unchanged and leaves the action untouched", () => {
    const action: AiAction = { WriteRemoteFile: { path: "/tmp/a\rb", content: "x" } };
    expect(describeAction(t, action, null)).toEqual({ label: "actionCard.writeFile", path: "/tmp/a\rb" });
    expect(action).toEqual({ WriteRemoteFile: { path: "/tmp/a\rb", content: "x" } });
  });
});
