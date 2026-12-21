#!/usr/bin/env bash
# Rebase our local TinyClaw customizations onto the latest upstream/master.
# Upstream remote: CoFuture/TinyClaw (git remote name: upstream)
# Our branch: master (fork origin: redbrotherchen/TinyClaw)
#
# Safe flow:
#   1. fetch upstream/master
#   2. create a backup branch of current HEAD
#   3. rebase current branch onto upstream/master
#   4. if conflicts: stop and tell you to resolve + git rebase --continue
set -euo pipefail
cd "$(dirname "$0")/.."
BRANCH="$(git symbolic-ref --short HEAD)"
UPSTREAM="${UPSTREAM_REF:-upstream/master}"
BACKUP="backup/${BRANCH}-before-upstream-$(date +%Y%m%d-%H%M%S)"

echo "[upstream] current branch: $BRANCH"
echo "[upstream] fetching $UPSTREAM ..."
git fetch upstream master

echo "[upstream] creating backup branch: $BACKUP"
git branch "$BACKUP" HEAD

echo "[upstream] local commits to replay: $(git rev-list --count ${UPSTREAM}..HEAD)"
echo "[upstream] rebasing $BRANCH onto $UPSTREAM ..."
if git rebase "$UPSTREAM"; then
  echo "[upstream] rebase succeeded. Backup branch kept: $BACKUP"
  echo "[upstream] review: git log --oneline ${UPSTREAM}..HEAD"
else
  echo "[upstream] rebase stopped with conflicts." >&2
  echo "[upstream] resolve conflicts, then: git rebase --continue" >&2
  echo "[upstream] abort and restore: git rebase --abort; git reset --hard $BACKUP" >&2
  exit 1
fi
