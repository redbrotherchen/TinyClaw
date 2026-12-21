#!/usr/bin/env bash
# Alternative: build a fresh worktree from upstream/master and apply our saved patches.
# Useful when the current branch is messy or when verifying that all local changes
# are captured as patches (including binary files).
set -euo pipefail
cd "$(dirname "$0")/.."
PATCH_DIR="patches/upstream-baseline"
OUT="${1:-../TinyClaw-upstream-rebased}"
BASE="$(sed -n 's/^BASE=//p' "$PATCH_DIR/BASE.txt")"

echo "[patch] fetching upstream/master ..."
git fetch upstream master
UPSTREAM_SHA="$(git rev-parse upstream/master)"
echo "[patch] upstream/master = $UPSTREAM_SHA"
echo "[patch] saved local baseline = $BASE"

rm -rf "$OUT"
git worktree add --detach "$OUT" upstream/master
cd "$OUT"
echo "[patch] applying local patches ..."
for p in "$OLDPWD/$PATCH_DIR"/*.patch; do
  echo "  $(basename "$p")"
  git am --3way "$p"
done
echo "[patch] done. New worktree: $OUT"
echo "[patch] verify: git -C \"$OUT\" log --oneline ${UPSTREAM_SHA}..HEAD"
