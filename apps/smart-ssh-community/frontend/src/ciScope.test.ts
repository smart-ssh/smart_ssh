// @vitest-environment node
//
// Issue #1642: `scripts/ci-scope.mjs` decides which CI jobs run on a pull request.
import { describe, expect, it } from "vitest";
import { decideScope } from "../../../../scripts/ci-scope.mjs";

const pr = (files: string[], base = "develop") => decideScope("pull_request", base, files);

describe("ci-scope", () => {
  it("source only: not full, not docs-only", () => {
    expect(pr(["crates/core/src/lib.rs"])).toEqual({ full: false, docs_only: false });
  });

  it.each([
    "Cargo.lock",
    "Cargo.toml",
    "rust-toolchain.toml",
    ".cargo/config.toml",
    "crates/app-shell/build.rs",
    "build.rs",
    ".github/workflows/community.yml",
    ".github/actions/linux-deps/action.yml",
  ])("toolchain/platform change %s: full", (f) => {
    expect(pr(["crates/core/src/lib.rs", f]).full).toBe(true);
  });

  it("a nested Cargo.toml is not platform-wide", () => {
    expect(pr(["crates/core/Cargo.toml"]).full).toBe(false);
  });

  it("docs only: not full, docs-only", () => {
    expect(pr(["docs/specs/0001-x.md", "README.md", "crates/core/README.md", ".github/ISSUE_TEMPLATE/a.yml"])).toEqual({
      full: false,
      docs_only: true,
    });
  });

  it("mixed docs + source is not docs-only", () => {
    expect(pr(["docs/specs/0001-x.md", "crates/core/src/lib.rs"]).docs_only).toBe(false);
  });

  it("a non-markdown file under docs/ counts as documentation", () => {
    expect(pr(["docs/img/a.png"]).docs_only).toBe(true);
  });

  it("empty diff is not docs-only", () => {
    expect(pr([])).toEqual({ full: false, docs_only: false });
    expect(pr(["", "  "]).docs_only).toBe(false);
  });

  it("pull request against release/** is full, even docs-only", () => {
    expect(pr(["crates/core/src/lib.rs"], "release/0.8.0").full).toBe(true);
    expect(pr(["docs/a.md"], "release/0.8.0")).toEqual({ full: true, docs_only: false });
  });

  it.each(["push", "schedule", "workflow_dispatch"])("%s is full, never docs-only", (ev) => {
    expect(decideScope(ev, "", ["docs/a.md"])).toEqual({ full: true, docs_only: false });
    expect(decideScope(ev, "develop", [])).toEqual({ full: true, docs_only: false });
  });
});
