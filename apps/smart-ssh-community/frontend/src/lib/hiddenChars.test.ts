import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { escapeHiddenChars, HIDDEN_CHARS } from "./hiddenChars";

const LIST = resolve(
  import.meta.dirname,
  "../../../../../crates/core/tests/fixtures/hidden_code_points.txt",
);

function listed(): Array<[number, number]> {
  return readFileSync(LIST, "utf8")
    .split("\n")
    .filter((l) => l.trim() && !l.startsWith("#"))
    .map((l) => {
      const [a, b] = l.trim().split("-");
      return [parseInt(a, 16), parseInt(b ?? a, 16)];
    });
}

describe("HIDDEN_CHARS", () => {
  it("equals the list shared with the filter (non-ASCII)", () => {
    const ranges = listed();
    for (let cp = 0x80; cp <= 0x10ffff; cp++) {
      if (cp >= 0xd800 && cp <= 0xdfff) continue;
      const inList = ranges.some(([a, b]) => cp >= a && cp <= b);
      HIDDEN_CHARS.lastIndex = 0;
      const hit = HIDDEN_CHARS.test(String.fromCodePoint(cp));
      HIDDEN_CHARS.lastIndex = 0;
      if (hit !== inList)
        throw new Error(
          `U+${cp.toString(16).toUpperCase()}: display ${hit}, list ${inList}`,
        );
    }
  }, 60_000);

  it("shows the newly added code points as escapes", () => {
    expect(
      escapeHiddenChars("a\u2800b\ufffcc\u{1bca0}\u{1bca3}\u{16fe4}\u{1d159}"),
    ).toBe("a\\u2800b\\ufffcc\\u{1bca0}\\u{1bca3}\\u{16fe4}\\u{1d159}");
  });
});
