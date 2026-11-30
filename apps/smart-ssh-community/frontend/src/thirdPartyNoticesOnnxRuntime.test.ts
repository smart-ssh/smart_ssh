// @vitest-environment node
//
// Issue #1615: ONNX Runtime's license texts (not in any crate source) are
// committed under `licenses/onnxruntime/` and added whenever `ort-sys` is in
// the dependency tree; a version mismatch with `ort-sys` fails the generator.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { collectOnnxRuntimeNotices } from "../../../../scripts/generate-third-party-notices.mjs";

const REPO_ROOT = path.resolve(__dirname, "../../../..");
const COMMITTED = path.join(REPO_ROOT, "licenses/onnxruntime");

let tmp: string | null = null;
afterEach(() => {
  if (tmp) fs.rmSync(tmp, { recursive: true, force: true });
  tmp = null;
});

function fixture(distVersion: string, committedVersion: string) {
  tmp = fs.mkdtempSync(path.join(os.tmpdir(), "onnx-notices-"));
  const crateDir = path.join(tmp, "ort-sys");
  fs.mkdirSync(path.join(crateDir, "build/download"), { recursive: true });
  fs.writeFileSync(
    path.join(crateDir, "build/download/dist.tsv"),
    `x86_64-unknown-linux-gnu\t\thttps://cdn.example/pyke:ort-rs/ms@${distVersion}/a.tar.lzma2\tabc\n`,
  );
  const onnxDir = path.join(tmp, "onnx");
  fs.mkdirSync(onnxDir);
  fs.writeFileSync(path.join(onnxDir, "VERSION"), `${committedVersion}\n`);
  fs.writeFileSync(path.join(onnxDir, "LICENSE"), "MIT LICENSE TEXT");
  fs.writeFileSync(path.join(onnxDir, "ThirdPartyNotices.txt"), "NOTICES TEXT");
  const about = {
    crates: [
      { package: { name: "ort-sys", version: "9.9.9", manifest_path: path.join(crateDir, "Cargo.toml") } },
    ],
  };
  return { about, onnxDir };
}

describe("ONNX Runtime notices (issue #1615)", () => {
  it("committed files match the upstream sha1_git hashes", () => {
    const hash = (f: string) =>
      execFileSync("git", ["hash-object", "--no-filters", path.join(COMMITTED, f)], { encoding: "utf8" }).trim();
    expect(hash("LICENSE")).toBe("48bc6bb4996ac924359e8e28b9ae88970e5ed3fc");
    expect(hash("ThirdPartyNotices.txt")).toBe("75af6ad7e3db5c34e9ff923734ea49056c578d5f");
    expect(fs.readFileSync(path.join(COMMITTED, "VERSION"), "utf8").trim()).toBe("1.31.0");
  });

  it("adds license and third-party notices labelled with the version", () => {
    const { about, onnxDir } = fixture("1.31.0", "1.31.0");
    const notices = collectOnnxRuntimeNotices(about, onnxDir);
    expect(notices).toHaveLength(2);
    expect(notices[0].label).toContain("ONNX Runtime 1.31.0");
    expect(notices[0].content).toBe("MIT LICENSE TEXT");
    expect(notices[1].label).toContain("ONNX Runtime 1.31.0");
    expect(notices[1].content).toBe("NOTICES TEXT");
  });

  it("fails when ort-sys expects another version than the committed one", () => {
    const { about, onnxDir } = fixture("1.32.0", "1.31.0");
    expect(() => collectOnnxRuntimeNotices(about, onnxDir)).toThrow(
      /expects ONNX Runtime 1\.32\.0.*holds 1\.31\.0.*update the committed/s,
    );
  });

  it("adds nothing and requires no files without ort-sys", () => {
    const missing = path.join(os.tmpdir(), "does-not-exist-onnx");
    const about = { crates: [{ package: { name: "serde", version: "1", manifest_path: "/x/Cargo.toml" } }] };
    expect(collectOnnxRuntimeNotices(about, missing)).toEqual([]);
  });
});
