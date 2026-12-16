// @vitest-environment node
//
// Issue #858: `scripts/check-conventions.mjs` rejects new `*_tests.rs` files,
// stale entries in its list of existing ones, and server-specific identifiers
// in the filter/risk code.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { checkConventions, checkShellSyntaxMetadata } from "../../../../scripts/check-conventions.mjs";

const tmp: string[] = [];
afterEach(() => {
  for (const d of tmp.splice(0)) fs.rmSync(d, { recursive: true, force: true });
});

function tree(files: Record<string, string>): string {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "conv-"));
  tmp.push(root);
  for (const [f, content] of Object.entries(files)) {
    const full = path.join(root, f);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, content);
  }
  return root;
}

describe("check-conventions", () => {
  it("passes for the real repository", () => {
    expect(checkConventions()).toEqual([]);
  }, 60_000);

  it("fails for a new *_tests.rs file", () => {
    const root = tree({ "crates/a/src/foo_tests.rs": "" });
    const problems = checkConventions(root, []);
    expect(problems).toHaveLength(1);
    expect(problems[0]).toContain("tests_<topic>.rs");
  });

  it("passes for a listed existing *_tests.rs file", () => {
    const f = "crates/a/src/foo_tests.rs";
    expect(checkConventions(tree({ [f]: "" }), [f])).toEqual([]);
  });

  it("accepts tests.rs and tests_<topic>.rs", () => {
    const root = tree({ "crates/a/src/tests.rs": "", "crates/a/src/foo/tests_bar.rs": "" });
    expect(checkConventions(root, [])).toEqual([]);
  });

  it("fails for a listed file that no longer exists", () => {
    const problems = checkConventions(tree({ "crates/a/src/lib.rs": "" }), ["crates/a/src/gone_tests.rs"]);
    expect(problems).toHaveLength(1);
    expect(problems[0]).toContain("remove it from the list");
  });

  it.each([
    ["crates/core/src/filter/engine.rs", "LOCAL_SERVER_ID"],
    ["crates/core/src/filter/tests.rs", "local_server"],
    ["crates/core/src/risk/nested/x.rs", "if id == LOCAL_SERVER_ID {}"],
  ])("fails for a server-specific identifier in %s", (file, content) => {
    const problems = checkConventions(tree({ [file]: content }), []);
    expect(problems).toHaveLength(1);
    expect(problems[0]).toContain("No special-casing");
  });

  it("allows the identifier outside filter/risk", () => {
    const root = tree({ "crates/app-shell/src/local_server.rs": "LOCAL_SERVER_ID" });
    expect(checkConventions(root, [])).toEqual([]);
  });

  describe("shell-syntax dependency wiring (issue #2064)", () => {
    const R = "/repo";
    type Pkg = { id: string; name: string; manifest_path: string; targets: { name: string; kind: string[] }[] };
    const pkg = (name: string, dir: string, lib = name.replace(/-/g, "_")): Pkg => ({
      id: name,
      name,
      manifest_path: `${R}/${dir}/Cargo.toml`,
      targets: [{ name: lib, kind: ["lib"] }],
    });
    const meta = (extra: Pkg[], deps: [string, string, string][]) => {
      const packages = [pkg("shell-syntax", "crates/shell-syntax"), pkg("core", "crates/core"), ...extra];
      return {
        packages,
        workspace_members: ["shell-syntax", "core"],
        resolve: {
          nodes: packages.map((p) => ({
            id: p.id,
            deps: deps.filter(([from]) => from === p.id).map(([, name, to]) => ({ name, pkg: to })),
          })),
        },
      };
    };
    const good: [string, string, string][] = [["core", "shell_syntax", "shell-syntax"]];

    it("passes when the in-repo crate is linked", () => {
      expect(checkShellSyntaxMetadata(meta([], good), R)).toEqual([]);
    });
    it("fails when the name resolves to another package (path, registry, patch, other key)", () => {
      const evil = pkg("evil", "crates/evil");
      expect(checkShellSyntaxMetadata(meta([evil], [["core", "shell_syntax", "evil"]]), R).length).toBeGreaterThan(0);
    });
    it("fails when another package provides the shell_syntax lib, whatever its name or link", () => {
      const evil = pkg("parser", "crates/parser", "shell_syntax");
      const problems = checkShellSyntaxMetadata(meta([evil], good), R);
      expect(problems).toHaveLength(1);
      expect(problems[0]).toContain("parser");
    });
    it("fails when a dependency is renamed to shell_syntax but resolves elsewhere", () => {
      const other = pkg("other", "crates/other");
      expect(checkShellSyntaxMetadata(meta([other], [["core", "shell_syntax", "other"]]), R)).toHaveLength(1);
    });
    it("fails when a feature-gated dependency is renamed to shell_syntax and points elsewhere", () => {
      const m = meta([], good);
      (m.packages[1] as Pkg & { dependencies?: unknown[] }).dependencies = [
        { name: "evil", rename: "shell_syntax", path: `${R}/crates/evil`, optional: true },
      ];
      expect(checkShellSyntaxMetadata(m, R)).toHaveLength(1);
    });
    it("passes a declared dependency that points at the in-repo crate", () => {
      const m = meta([], good);
      (m.packages[1] as Pkg & { dependencies?: unknown[] }).dependencies = [
        { name: "shell-syntax", path: `${R}/crates/shell-syntax` },
      ];
      expect(checkShellSyntaxMetadata(m, R)).toEqual([]);
    });
    it("fails when a proc-macro target provides the shell_syntax name", () => {
      const evil = pkg("pm", "crates/pm", "shell_syntax");
      evil.targets[0].kind = ["proc-macro"];
      expect(checkShellSyntaxMetadata(meta([evil], good), R)).toHaveLength(1);
    });
    it("fails when the in-repo crate is not a workspace member", () => {
      const m = meta([], good);
      m.workspace_members = ["core"];
      expect(checkShellSyntaxMetadata(m, R)).toHaveLength(1);
    });
  });
});
