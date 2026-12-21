#!/usr/bin/env bash
# Build a fresh worktree from upstream/master and apply your two local patches:
#   1) tinyclaw-code.patch      (all source/text customizations; no binaries)
#   2) tinyclaw-binaries.patch  (four PNG icon files only)
set -euo pipefail
cd "$(dirname "$0")/.."
PATCH_DIR="patches/upstream-baseline"
CODE_PATCH="$PATCH_DIR/tinyclaw-code.patch"
BIN_PATCH="$PATCH_DIR/tinyclaw-binaries.patch"
OUT="${1:-../TinyClaw-upstream-rebased}"

[ -f "$CODE_PATCH" ] || { echo "missing $CODE_PATCH" >&2; exit 1; }
[ -f "$BIN_PATCH" ] || { echo "missing $BIN_PATCH" >&2; exit 1; }

echo "[patch] fetching upstream/master ..."
git fetch upstream master
UPSTREAM_SHA="$(git rev-parse upstream/master)"
BASE="$(sed -n 's/^BASE=//p' "$PATCH_DIR/BASE.txt")"
echo "[patch] upstream/master = $UPSTREAM_SHA"
echo "[patch] saved local baseline = $BASE"

rm -rf "$OUT"
git worktree add --detach "$OUT" upstream/master
cd "$OUT"
echo "[patch] applying code patch ..."
git apply --3way "$OLDPWD/$CODE_PATCH"
echo "[patch] applying binary patch ..."
git apply --3way "$OLDPWD/$BIN_PATCH"
echo "[patch] done. New worktree: $OUT"
echo "[patch] next: review files, then commit or rebase as desired."
