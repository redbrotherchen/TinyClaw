#!/usr/bin/env bash
# Alternative: build a fresh worktree from upstream/master and apply our single
# consolidated local patch. Useful when verifying that all customizations apply
# cleanly onto a newer upstream.
set -euo pipefail
cd "$(dirname "$0")/.."
PATCH_DIR="patches/upstream-baseline"
PATCH_FILE="$PATCH_DIR/tinyclaw-local.patch"
OUT="${1:-../TinyClaw-upstream-rebased}"

[ -f "$PATCH_FILE" ] || { echo "missing $PATCH_FILE" >&2; exit 1; }
echo "[patch] fetching upstream/master ..."
git fetch upstream master
UPSTREAM_SHA="$(git rev-parse upstream/master)"
BASE="$(sed -n 's/^BASE=//p' "$PATCH_DIR/BASE.txt")"
echo "[patch] upstream/master = $UPSTREAM_SHA"
echo "[patch] saved local baseline = $BASE"

rm -rf "$OUT"
git worktree add --detach "$OUT" upstream/master
cd "$OUT"
echo "[patch] applying consolidated patch: $PATCH_FILE"
git apply --3way "$OLDPWD/$PATCH_FILE"
echo "[patch] done. New worktree: $OUT"
echo "[patch] verify: git -C \"$OUT\" log --oneline ${UPSTREAM_SHA}..HEAD"
