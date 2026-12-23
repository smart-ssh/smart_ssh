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

# Spec 0084, A3/T4: `app-logic` must not contain tauri/tauri-*/wry/tao/rfd in
# its whole dependency tree (any kind, any feature). `-p app-logic`: the tree of
# `app-shell` itself contains `tauri` by design. `--prefix none` gives one
# `name vX.Y.Z` per line so `^` anchors on the package name. The tree goes into
# a variable first so a failing `cargo tree` has its own explicit error path
# (a pipeline into grep would let it pass silently).
stage_boundary() {
  step "app-logic is Tauri-free (Spec 0084, A3)"
  local tree_output
  if ! tree_output="$(cargo tree -p app-logic -e normal,build,dev --all-features --locked --prefix none)"; then
    echo "::error::cargo tree -p app-logic failed - boundary check (Spec 0084 A3) could not run"
    exit 1
  fi
  if echo "$tree_output" | grep -E '^(tauri|tauri-[a-zA-Z0-9_-]*|wry|tao|rfd)( |$)'; then
    echo "::error::app-logic depends on tauri/tauri-*/wry/tao/rfd (Spec 0084, A3) - see line(s) above"
    exit 1
  fi

  # ADR 0176: `shell-syntax` has no normal dependency at all (allow list: none).
  # Same pattern as above: the tree goes into a variable so a failing `cargo tree`
  # has its own error path. The first line is `shell-syntax` itself; every other
  # line fails, whatever its name, source (path, git, registry) or OS, so neither a
  # workspace crate nor a third-party crate pulled in by feature unification can
  # slip in. All features and all targets, so a feature-gated or target-specific
  # dependency is seen too. Dev-dependencies (criterion) are not in `-e normal`.
  step "shell-syntax has no normal dependency (ADR 0176)"
  if ! tree_output="$(cargo tree -p shell-syntax -e normal --all-features --target all --locked --prefix none)"; then
    echo "::error::cargo tree -p shell-syntax failed - boundary check (ADR 0176) could not run"
    exit 1
  fi
  if echo "$tree_output" | grep -vE '^shell-syntax ' | grep -E '.'; then
    echo "::error::shell-syntax has a normal dependency (ADR 0176 allows none) - see line(s) above"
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

  # ADR 0176: no compile-time file or environment access. Decided from rustc's
  # dep-info, so it does not depend on how the macro is spelled or nested.
  step "shell-syntax reads no file or environment variable at compile time (ADR 0176)"
  # The success line is required, so a check that did nothing cannot pass.
  io_output="$(node scripts/check-shell-syntax-io.mjs)"
  printf '%s\n' "$io_output"
  if ! printf '%s\n' "$io_output" | grep -q '^shell-syntax: [0-9][0-9]* dep-info file(s) checked, no environment or file dependency\.$'; then
    echo "::error::the compile-time I/O check printed no success line (ADR 0176)"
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
