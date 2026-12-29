import { describe, expect, it } from "vitest";
import { isTestFile } from "../../../../scripts/test-files.mjs";

describe("shared isTestFile (issue #2019)", () => {
  const cases: [string, boolean][] = [
    ["crates/x/tests/integration.rs", true],
    ["crates/x/tests/fixtures/a.json", true],
    ["crates/core/src/filter/tests.rs", true],
    ["crates/core/src/filter/tests_x.rs", true],
    ["crates/x/src/x_tests.rs", true],
    ["crates/x/src/test_support.rs", true],
    ["crates/x/src/test_keys.rs", true],
    ["f/src/A.test.ts", true],
    ["f/src/A.test.tsx", true],
    ["f/src/A.spec.ts", true],
    ["f/src/A.spec.tsx", true],
    ["crates/x/src/test_events.rs", true],
    ["crates/x/src/test_server.rs", true],
    ["f/e2e/tests/a.ts", true],
    ["f/e2e/support/layout.ts", true],
    ["crates/app-logic/src/test_connection.rs", false],
    ["crates/x/src/lib.rs", false],
    ["crates/x/src/attests.rs", false],
    ["f/src/contest.ts", false],
    ["f/src/components/Foo.tsx", false],
    ["scripts/check-file-size.mjs", false],
  ];
  it.each(cases)("%s -> %s", (p, expected) => {
    expect(isTestFile(p)).toBe(expected);
  });
});
