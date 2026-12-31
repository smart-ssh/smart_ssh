#!/usr/bin/env bash
# The one definition of the gate. Contributors and CI (community.yml, `test`
# job) run the same stages from here.
#
# Usage: scripts/gate.sh [--ci] [rust|boundary|frontend ...]
#   no stage  = all stages, in this order
#   --ci      = CI mode: `npm ci` always, SMART_SSH_REQUIRE_CLIPBOARD_TESTS=1,
#               and on Linux the tests run under `xvfb-run -a` (cargo-nextest,
#               profile `ci`, required in this mode)
#
# Every Cargo build/test/clippy/tree call uses `--locked`: the checked-in
# Cargo.lock is what gets tested, a stale lockfile fails instead of being
# re-resolved silently.
#
# Windows CI keeps its Cargo steps inline in the default shell (Git Bash's perl
# cannot build the vendored OpenSSL); keep those commands identical to rust below.
set -euo pipefail

usage() {
  echo "usage: scripts/gate.sh [--ci] [rust|boundary|frontend ...]" >&2
}

cd "$(dirname "${BASH_SOURCE[0]}")/.."
ROOT="$(pwd)"

ci=0
stages=()
for arg in "$@"; do
  case "$arg" in
    --ci) ci=1 ;;
    rust|boundary|frontend) stages+=("$arg") ;;
    *) echo "unknown argument: $arg" >&2; usage; exit 2 ;;
  esac
done
if [ ${#stages[@]} -eq 0 ]; then
  stages=(rust boundary frontend)
fi

step() {
  echo
  echo "=== $* ==="
}

stage_rust() {
  step "cargo fmt --all --check"
  cargo fmt --all --check
  step "cargo clippy"
  cargo clippy --workspace --all-targets --locked -- -D warnings
  step "cargo nextest"
  # Issue #358: the clipboard round-trip test needs a display and must not be
  # skipped in CI. Issue #901: CI runs the tests with cargo-nextest (profile
  # `ci`, retries + JUnit report; doctests separately because nextest skips
  # them). Locally without nextest the script falls back to `cargo test`.
  local runner=()
  if [ "$ci" -eq 1 ]; then
    export SMART_SSH_REQUIRE_CLIPBOARD_TESTS=1
    if [ "$(uname -s)" = "Linux" ]; then
      if ! command -v xvfb-run >/dev/null 2>&1; then
        echo "::error::xvfb-run is missing: the clipboard test needs a virtual X server in --ci mode (install xvfb)"
        exit 1
      fi
      runner=(xvfb-run -a)
    fi
    if ! cargo nextest --version >/dev/null 2>&1; then
      echo "::error::cargo-nextest is missing: --ci mode runs the tests with it"
      exit 1
    fi
    ${runner[@]+"${runner[@]}"} cargo nextest run --workspace --locked --profile ci
    ${runner[@]+"${runner[@]}"} cargo test --workspace --locked --doc
  elif cargo nextest --version >/dev/null 2>&1; then
    cargo nextest run --workspace --locked --no-fail-fast
    cargo test --workspace --locked --doc
  else
    echo "cargo-nextest not installed: falling back to cargo test"
    cargo test --workspace --locked --no-fail-fast
  fi
  step "cargo build (without test-support)"
  cargo build --workspace --locked
  # Issue #919: the checked-in frontend/src/generated/ipc.ts must match the
  # Rust IPC types (regenerate with `npm run gen:ipc`).
  step "ipc.ts is up to date (ts-export)"
  cargo test -p app-logic --features ts-export --locked export_bindings
}

# Boundary checks:
#  1. Spec 0084, A3/T4: `app-logic` must not contain tauri/tauri-*/wry/tao/rfd in
#     its whole dependency tree (any kind, any feature). `-p app-logic`: the tree
#     of `app-shell` itself contains `tauri` by design. `--prefix none` gives one
#     `name vX.Y.Z` per line so `^` anchors on the package name.
#  2. ADR 0176: `shell-syntax` has no normal and no build dependency at all
#     (allow list: none; dev-dependencies such as criterion stay allowed), no
#     build script, and for every shipped target no banned I/O call, no unsafe
#     code and no compile-time file or environment access
#     (`scripts/check-shell-syntax-io.mjs`, needs `rust-std` of those targets).
# The tree goes into a variable first so a failing `cargo tree` has its own
# explicit error path (a pipeline into grep would let it pass silently). It is
# printed with `printf`, never `echo`, which may interpret backslashes.
# `grep` exits 1 for "no match" (the good case) and above 1 for an error, which
# must fail the check instead of reading as "nothing found".
stage_boundary() {
  local tree_output found rc ws_manifest root_manifest want first prefix rest
  step "app-logic is Tauri-free (Spec 0084, A3)"
  if ! tree_output="$(cargo tree -p app-logic -e normal,build,dev --all-features --locked --prefix none)"; then
    echo "::error::cargo tree -p app-logic failed - boundary check (Spec 0084 A3) could not run"
    exit 1
  fi
  rc=0
  found="$(printf '%s\n' "$tree_output" | grep -E '^(tauri|tauri-[a-zA-Z0-9_-]*|wry|tao|rfd)( |$)')" || rc=$?
  if [ "$rc" -gt 1 ]; then
    echo "::error::grep failed (exit $rc) - boundary check (Spec 0084 A3) could not run"
    exit 1
  fi
  if [ "$rc" -eq 0 ]; then
    printf '%s\n' "$found"
    echo "::error::app-logic depends on tauri/tauri-*/wry/tao/rfd (Spec 0084, A3) - see line(s) above"
    exit 1
  fi

  # The crate is selected by manifest path, so a renamed package cannot dodge the
  # check; the first line must be exactly `<name> v<version> (<root>/crates/shell-syntax)`
  # (the path is printed with `/` or `\`). Every other line fails, whatever its name, source
  # (path, git, registry) or OS, so neither a workspace crate nor a third-party
  # crate pulled in by feature unification can slip in. All features and all
  # targets, so a feature-gated or target-specific dependency is seen too.
  step "shell-syntax has no normal or build dependency (ADR 0176)"
  if ! tree_output="$(cargo tree --manifest-path crates/shell-syntax/Cargo.toml -e normal,build --all-features --target all --locked --prefix none)"; then
    echo "::error::cargo tree for crates/shell-syntax failed - boundary check (ADR 0176) could not run"
    exit 1
  fi
  # Three values come from cargo itself and are compared as text after turning
  # `\` into `/`: the workspace manifest as seen from inside the crate
  # (`ws_manifest`), the manifest of the directory the gate runs in
  # (`root_manifest`) and the first line of the tree (`first`). The first two
  # must be equal, and `first` must be exactly `<name> v<version> (<root
  # dir>/crates/shell-syntax)`, so a nested `crates/shell-syntax` elsewhere in
  # the repo, or a line with anything else around the path, does not match.
  if ! ws_manifest="$(cd "$ROOT/crates/shell-syntax" && cargo locate-project --workspace --message-format plain --locked)"; then
    echo "::error::cargo locate-project failed - boundary check (ADR 0176) could not run"
    exit 1
  fi
  # The workspace root is not taken on trust from the manifests under review: it
  # must be the manifest of the directory the gate runs in (`$ROOT`, whose
  # `cargo locate-project` answer has no `workspace =` redirect), so a root
  # manifest pointing at another workspace cannot move the expected path.
  if ! root_manifest="$(cd "$ROOT" && cargo locate-project --message-format plain --locked)"; then
    echo "::error::cargo locate-project failed - boundary check (ADR 0176) could not run"
    exit 1
  fi
  if [ "$(printf '%s' "$ws_manifest" | tr '\\' '/')" != "$(printf '%s' "$root_manifest" | tr '\\' '/')" ] \
    || [ "$(basename "$(printf '%s' "$root_manifest" | tr '\\' '/')")" != "Cargo.toml" ]; then
    echo "::error::the workspace root ($ws_manifest) is not the manifest of the repository root ($root_manifest) - boundary check (ADR 0176) could not run"
    exit 1
  fi
  want="${ws_manifest%/Cargo.toml}"
  want="${want%\\Cargo.toml}"
  want="$(printf '%s' "$want" | tr '\\' '/')/crates/shell-syntax"
  first="${tree_output%%$'\n'*}"
  first="$(printf '%s' "$first" | tr '\\' '/')"
  prefix="${first% \($want\)}"
  case "$prefix" in
    *" "*" "* | *"("* | *")"*) prefix="" ;;
  esac
  case "$prefix" in
    [!\ ]*" v"[!\ ]*) [ "$prefix ($want)" = "$first" ] || prefix="" ;;
    *) prefix="" ;;
  esac
  case "$prefix" in
    "")
      echo "::error::first line of the cargo tree is not the workspace crate at crates/shell-syntax ($first) - boundary check (ADR 0176) could not run"
      exit 1
      ;;
  esac
  # Everything after the first line is a dependency. Dropping the line by
  # parameter expansion (not a pipeline stage) keeps a tool failure from reading
  # as "nothing found".
  case "$tree_output" in
    *$'\n'*) rest="${tree_output#*$'\n'}" ;;
    *) rest="" ;;
  esac
  rc=0
  found="$(printf '%s' "$rest" | grep -E '.')" || rc=$?
  if [ "$rc" -gt 1 ]; then
    echo "::error::grep failed (exit $rc) - boundary check (ADR 0176) could not run"
    exit 1
  fi
  if [ "$rc" -eq 0 ]; then
    printf '%s\n' "$found"
    echo "::error::shell-syntax has a normal or build dependency (ADR 0176 allows none) - see line(s) above"
    exit 1
  fi

  # ADR 0176: no build script either (it would run arbitrary code at build time).
  # Decided from the manifest as Cargo reads it (`cargo metadata`), not from the
  # manifest text, so every spelling of the `build` key is seen. A failing
  # `cargo metadata` fails the step (fail closed); `build.rs` is checked as well.
  step "shell-syntax has no build script (ADR 0176)"
  local meta_output
  if ! meta_output="$(cargo metadata --no-deps --format-version 1 --locked)"; then
    echo "::error::cargo metadata failed - build-script check (ADR 0176) could not run"
    exit 1
  fi
  if ! printf '%s' "$meta_output" | node -e '
    let d = "";
    process.stdin.on("data", (c) => (d += c)).on("end", () => {
      const p = JSON.parse(d).packages.find((x) => x.name === "shell-syntax");
      if (!p) process.exit(2);
      process.exit(p.targets.some((t) => t.kind.includes("custom-build")) ? 1 : 0);
    });'; then
    echo "::error::shell-syntax has a build script, or the check could not run (ADR 0176 allows none)"
    exit 1
  fi
  if [ -e crates/shell-syntax/build.rs ]; then
    echo "::error::shell-syntax has a build.rs (ADR 0176 allows none)"
    exit 1
  fi

  # ADR 0176: the I/O lints and the compile-time check for every shipped target.
  # Compile-time access is decided from rustc's dep-info, so it does not depend on
  # how the macro is spelled or nested. Needs `rust-std` of those targets
  # (`rustup target add`).
  step "shell-syntax does no I/O in any shipped build (ADR 0176)"
  # The success line is required, so a check that did nothing cannot pass.
  io_output="$(node scripts/check-shell-syntax-io.mjs)"
  printf '%s\n' "$io_output"
  if ! printf '%s\n' "$io_output" | grep -q '^shell-syntax: [0-9][0-9]* dep-info file(s) checked, no environment or file dependency\.$'; then
    echo "::error::the shell-syntax I/O check printed no success line (ADR 0176)"
    exit 1
  fi
}

stage_frontend() {
  cd "$ROOT/apps/smart-ssh-community/frontend"
  if [ "$ci" -eq 1 ] || [ ! -d node_modules ]; then
    step "npm ci"
    npm ci
  fi
  step "tsc -b"
  npx tsc -b
  step "npm run lint"
  npm run lint
  step "vitest"
  npx vitest run
  step "npm run build"
  npm run build
  cd "$ROOT"
}

ran=()
for s in "${stages[@]}"; do
  "stage_$s"
  ran+=("$s")
done

echo
echo "GATE GREEN: stages ran: ${ran[*]}"
