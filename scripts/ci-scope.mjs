// Issue #1642: decides how much of `community.yml` runs.
//
// `full`      – Windows and macOS test jobs run. True unless the event is a
//               pull request against `develop` that changes none of the
//               toolchain/platform-wide files below.
// `docs_only` – every changed file is documentation (pull requests against
//               `develop` only; an empty diff is never docs-only).
//
// Usage: node scripts/ci-scope.mjs --event <name> --base-ref <branch> \
//          [--changed-files <file>]   (default: changed files from stdin)
// Prints `full=<bool>` and `docs_only=<bool>` lines (GITHUB_OUTPUT format).
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const PLATFORM_WIDE = [
  /^Cargo\.lock$/,
  /^Cargo\.toml$/,
  /^rust-toolchain\.toml$/,
  /^\.cargo\//,
  /(^|\/)build\.rs$/,
  /^\.github\/workflows\/community\.yml$/,
  /^\.github\/actions\//,
];

const DOCS = [/\.md$/, /^docs\//, /^\.github\/ISSUE_TEMPLATE\//];

export function decideScope(event, baseRef, changedFiles) {
  const files = changedFiles.map((f) => f.trim()).filter((f) => f !== "");
  if (event !== "pull_request") return { full: true, docs_only: false };
  // Only pull requests against `develop` may skip jobs; other bases stay full.
  const docsOnly =
    baseRef === "develop" && files.length > 0 && files.every((f) => DOCS.some((re) => re.test(f)));
  const platformWide = files.some((f) => PLATFORM_WIDE.some((re) => re.test(f)));
  return { full: baseRef !== "develop" || platformWide, docs_only: docsOnly };
}

function arg(name) {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : undefined;
}

function main() {
  try {
    const changed = fs.readFileSync(arg("--changed-files") ?? 0, "utf8").split(/\r?\n/);
    const r = decideScope(arg("--event") ?? "", arg("--base-ref") ?? "", changed);
    console.log(`full=${r.full}`);
    console.log(`docs_only=${r.docs_only}`);
  } catch (err) {
    console.error(`ci-scope failed: ${err.stack ?? err}`);
    process.exitCode = 1;
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
