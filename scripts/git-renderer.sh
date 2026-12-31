#!/usr/bin/env bash
# Reproducible renderer verification and stock-vs-patched GPUI 0.3.0 comparison helper.
#
# Modes:
#   default (`fast`)   : gpui-fast 0.1.24 (root workspace default)
#   patched `upstream` : vendor/gpui-0.3.0-pr1280 (gpui 0.3.0 + zed-industries/gpui#1280 / 29b8dc47)
#   stock `upstream`   : crates.io gpui 0.3.0 (531fd5df, checksum 92c8921628...) via ephemeral manifest
#
# Always uses rustup toolchain 1.100.0 and a single shared CARGO_TARGET_DIR.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TOOLCHAIN="${GPUI_GRAPH_TOOLCHAIN:-1.100.0}"
STOCK_GPUI_SOURCE="registry+https://github.com/rust-lang/crates.io-index"
STOCK_GPUI_CHECKSUM="92c8921628e3982138048a3f759d156040a440ca299c99977a8472e4c311035c"
VENDOR_DIR="$REPO_ROOT/vendor/gpui-0.3.0-pr1280"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
export RUSTC="${RUSTC:-$(rustup which --toolchain "$TOOLCHAIN" rustc)}"
export RUSTDOC="${RUSTDOC:-$(rustup which --toolchain "$TOOLCHAIN" rustdoc)}"
export PATH="$(dirname "$RUSTC"):$PATH"

run_cargo() {
  rustup run "$TOOLCHAIN" cargo "$@"
}

usage() {
  cat <<'EOF'
Usage: scripts/git-renderer.sh <command> [args...]

Commands:
  verify                     Verify active dependency trees, bench feature hygiene,
                             the PR #1280 patch marker, and the small_quad regression test.
  trees                      Print active dependency trees for default (fast), patched
                             upstream (app + bench), and stock upstream (app + bench).
  stock-app <subcmd> [...]   Run a Cargo command on the root workspace against stock
                             crates.io gpui 0.3.0 without modifying tracked files.
  stock-bench <subcmd> [...] Run a Cargo command on crates/gpui-graph-bench against stock
                             crates.io gpui 0.3.0 without modifying tracked files.
  help                       Show this message.

Examples:
  scripts/git-renderer.sh verify
  scripts/git-renderer.sh trees
  scripts/git-renderer.sh stock-app tree --no-default-features --features upstream -i gpui
  scripts/git-renderer.sh stock-app check --no-default-features --features upstream --bin fleet
  scripts/git-renderer.sh stock-bench tree -i gpui
  scripts/git-renderer.sh stock-bench bench --bench canvas -- pan
EOF
}

strip_patch_and_restore_stock_lock() {
  local src_toml="$1"
  local dst_toml="$2"
  local src_lock="$3"
  local dst_lock="$4"
  local exclude_vendor="${5:-no}"

  python3 - "$src_toml" "$dst_toml" "$src_lock" "$dst_lock" "$STOCK_GPUI_SOURCE" "$STOCK_GPUI_CHECKSUM" "$exclude_vendor" <<'PY'
import re
import sys

src_toml, dst_toml, src_lock, dst_lock, stock_src, stock_sum, exclude_vendor = sys.argv[1:]

with open(src_toml, "r", encoding="utf-8") as f:
    toml_text = f.read()

# Drop the [patch.crates-io] block added for the vendored gpui patch.
lines = toml_text.splitlines(keepends=True)
out = []
in_patch = False
for line in lines:
    stripped = line.strip()
    if stripped == "[patch.crates-io]":
        in_patch = True
        continue
    if in_patch and stripped.startswith("["):
        in_patch = False
    if not in_patch:
        if exclude_vendor == "yes":
            line = line.replace(', "vendor/gpui-0.3.0-pr1280"', "")
        out.append(line)

with open(dst_toml, "w", encoding="utf-8") as f:
    f.writelines(out)

with open(src_lock, "r", encoding="utf-8") as f:
    lock_text = f.read()

pattern = re.compile(
    r'(\[\[package\]\]\nname = "gpui"\nversion = "0\.3\.0"\n)(dependencies = \[)',
    re.MULTILINE,
)
replacement = (
    r'\1source = "' + stock_src + '"\n'
    + 'checksum = "' + stock_sum + '"\n'
    + r'\2'
)
new_lock, count = pattern.subn(replacement, lock_text, count=1)
if count != 1:
    sys.stderr.write(f"error: expected 1 patched gpui 0.3.0 entry in {src_lock}, found {count}\n")
    sys.exit(1)

with open(dst_lock, "w", encoding="utf-8") as f:
    f.write(new_lock)
PY
}

has_locked_flag() {
  local arg
  for arg in "$@"; do
    if [[ "$arg" == "--locked" ]]; then
      return 0
    fi
    if [[ "$arg" == "--" ]]; then
      return 1
    fi
  done
  return 1
}

run_stock_app() {
  if [[ $# -lt 1 ]]; then
    echo "error: stock-app requires a Cargo subcommand (e.g. tree, check, build)" >&2
    exit 2
  fi
  local subcmd="$1"
  shift

  local tmp
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/gpui-graph-stock-app.XXXXXX")"
  trap 'rm -rf "'"$tmp"'"' RETURN

  ln -s "$REPO_ROOT/src" "$tmp/src"
  ln -s "$REPO_ROOT/tests" "$tmp/tests"
  ln -s "$REPO_ROOT/crates" "$tmp/crates"

  strip_patch_and_restore_stock_lock \
    "$REPO_ROOT/Cargo.toml" "$tmp/Cargo.toml" \
    "$REPO_ROOT/Cargo.lock" "$tmp/Cargo.lock" \
    "yes"

  if has_locked_flag "$@"; then
    run_cargo "$subcmd" --manifest-path "$tmp/Cargo.toml" "$@"
  else
    run_cargo "$subcmd" --manifest-path "$tmp/Cargo.toml" --locked "$@"
  fi
}

run_stock_bench() {
  if [[ $# -lt 1 ]]; then
    echo "error: stock-bench requires a Cargo subcommand (e.g. tree, test, bench)" >&2
    exit 2
  fi
  local subcmd="$1"
  shift

  local tmp
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/gpui-graph-stock-bench.XXXXXX")"
  trap 'rm -rf "'"$tmp"'"' RETURN

  ln -s "$REPO_ROOT/crates/gpui-graph-bench/src" "$tmp/src"
  ln -s "$REPO_ROOT/crates/gpui-graph-bench/benches" "$tmp/benches"

  strip_patch_and_restore_stock_lock \
    "$REPO_ROOT/crates/gpui-graph-bench/Cargo.toml" "$tmp/Cargo.toml" \
    "$REPO_ROOT/crates/gpui-graph-bench/Cargo.lock" "$tmp/Cargo.lock" \
    "no"

  python3 - "$tmp/Cargo.toml" "$REPO_ROOT" <<'PY'
import sys
toml_path, repo_root = sys.argv[1:]
with open(toml_path, "r", encoding="utf-8") as f:
    text = f.read()
text = text.replace('path = "../gpui-graph"', f'path = "{repo_root}/crates/gpui-graph"')
text = text.replace('path = "../gpui-graph-canvas"', f'path = "{repo_root}/crates/gpui-graph-canvas"')
with open(toml_path, "w", encoding="utf-8") as f:
    f.write(text)
PY

  if has_locked_flag "$@"; then
    run_cargo "$subcmd" --manifest-path "$tmp/Cargo.toml" "$@"
  else
    run_cargo "$subcmd" --manifest-path "$tmp/Cargo.toml" --locked "$@"
  fi
}

cmd_trees() {
  echo "=== 1. Root default (fast) -> gpui-fast ==="
  run_cargo tree --locked --manifest-path "$REPO_ROOT/Cargo.toml" -i gpui-fast
  echo ""
  echo "=== 2. Root patched upstream -> gpui ==="
  run_cargo tree --locked --manifest-path "$REPO_ROOT/Cargo.toml" --no-default-features --features upstream -i gpui
  echo ""
  echo "=== 3. Root stock upstream (crates.io 0.3.0) -> gpui ==="
  run_stock_app tree --no-default-features --features upstream -i gpui
  echo ""
  echo "=== 4. Benchmark patched upstream -> gpui ==="
  run_cargo tree --locked --manifest-path "$REPO_ROOT/crates/gpui-graph-bench/Cargo.toml" -i gpui
  echo ""
  echo "=== 5. Benchmark stock upstream (crates.io 0.3.0) -> gpui ==="
  run_stock_bench tree -i gpui
}

cmd_verify() {
  echo "[1/6] Checking root default (fast) active renderer..."
  local fast_tree
  fast_tree="$(run_cargo tree --locked --manifest-path "$REPO_ROOT/Cargo.toml" -i gpui-fast)"
  grep -F 'gpui-fast v0.1.24' <<<"$fast_tree" >/dev/null
  local fast_gpui
  fast_gpui="$(run_cargo tree --locked --manifest-path "$REPO_ROOT/Cargo.toml" -i gpui 2>&1 || true)"
  if grep -F 'gpui v0.3.0' <<<"$fast_gpui" >/dev/null; then
    echo "FAIL: default fast build unexpectedly activates gpui" >&2
    exit 1
  fi
  echo "  OK: default fast build activates gpui-fast v0.1.24 and excludes gpui."

  echo "[2/6] Checking root upstream (patched) active renderer..."
  local up_tree
  up_tree="$(run_cargo tree --locked --manifest-path "$REPO_ROOT/Cargo.toml" --no-default-features --features upstream -i gpui)"
  grep -F "gpui v0.3.0 ($VENDOR_DIR)" <<<"$up_tree" >/dev/null
  grep -F 'fleet v1.0.0' <<<"$up_tree" >/dev/null
  grep -F 'gpui_platform v0.3.0' <<<"$up_tree" >/dev/null
  local up_fast
  up_fast="$(run_cargo tree --locked --manifest-path "$REPO_ROOT/Cargo.toml" --no-default-features --features upstream -i gpui-fast 2>&1 || true)"
  if grep -F 'gpui-fast v' <<<"$up_fast" >/dev/null; then
    echo "FAIL: upstream build unexpectedly activates gpui-fast" >&2
    exit 1
  fi
  echo "  OK: root upstream build routes fleet -> gpui-kit -> vendor/gpui-0.3.0-pr1280 with coherent 0.3.0 platform."

  echo "[3/6] Checking benchmark workspace (patched) active renderer and feature hygiene..."
  local bench_tree
  bench_tree="$(run_cargo tree --locked --manifest-path "$REPO_ROOT/crates/gpui-graph-bench/Cargo.toml" -i gpui)"
  grep -F "gpui v0.3.0 ($VENDOR_DIR)" <<<"$bench_tree" >/dev/null
  grep -F 'gpui-graph-bench v1.0.0' <<<"$bench_tree" >/dev/null
  grep -F 'gpui_platform v0.3.0' <<<"$bench_tree" >/dev/null
  local bench_metrics_tree
  bench_metrics_tree="$(run_cargo tree --locked --manifest-path "$REPO_ROOT/crates/gpui-graph-bench/Cargo.toml" -i gpui_bench_metrics)"
  grep -F 'gpui_bench_metrics v0.3.0' <<<"$bench_metrics_tree" >/dev/null
  rustup run "$TOOLCHAIN" "$REPO_ROOT/crates/gpui-graph-bench/check-features.sh"

  echo "[4/6] Checking stock crates.io gpui 0.3.0 comparison route..."
  local stock_app_tree
  stock_app_tree="$(run_stock_app tree --no-default-features --features upstream -i gpui)"
  if grep -F "$VENDOR_DIR" <<<"$stock_app_tree" >/dev/null; then
    echo "FAIL: stock-app unexpectedly resolved vendored gpui" >&2
    exit 1
  fi
  grep -E '^gpui v0\.3\.0$' <<<"$stock_app_tree" >/dev/null
  local stock_bench_tree
  stock_bench_tree="$(run_stock_bench tree -i gpui)"
  if grep -F "$VENDOR_DIR" <<<"$stock_bench_tree" >/dev/null; then
    echo "FAIL: stock-bench unexpectedly resolved vendored gpui" >&2
    exit 1
  fi
  grep -E '^gpui v0\.3\.0$' <<<"$stock_bench_tree" >/dev/null
  echo "  OK: stock-app and stock-bench resolve pure crates.io gpui v0.3.0."

  echo "[5/6] Confirming PR #1280 small-quad fast path in vendored gpui..."
  grep -F 'const MIN_SPLIT_AREA: f32 = 1024.;' "$VENDOR_DIR/src/window.rs" >/dev/null
  echo "  OK: MIN_SPLIT_AREA = 1024. present in vendor/gpui-0.3.0-pr1280/src/window.rs."

  echo "[6/6] Running PR #1280 small_quad regression test across 5 backing scales..."
  run_cargo test --locked --manifest-path "$VENDOR_DIR/Cargo.toml" --features test-support --test small_quad

  echo "ALL RENDERER CHECKS PASSED."
}

case "${1:-help}" in
  verify)
    shift
    cmd_verify "$@"
    ;;
  trees)
    shift
    cmd_trees "$@"
    ;;
  stock-app)
    shift
    run_stock_app "$@"
    ;;
  stock-bench)
    shift
    run_stock_bench "$@"
    ;;
  help|-h|--help)
    usage
    ;;
  *)
    echo "Unknown command: $1" >&2
    usage >&2
    exit 2
    ;;
esac
