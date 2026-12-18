#!/usr/bin/env bash
# still-head.sh PR: succeeds when pull request PR is open in $REPO (not a
# pull request of another repository with the same number) and its head
# is $HEAD_SHA. Used by snap-comment.yml before each write.
set -euo pipefail
pr="$1"
case "$pr" in '' | *[!0-9]*) echo "still-head.sh: not a pull request number" >&2; exit 2 ;; esac
state=$(gh api "repos/$REPO/pulls/$pr" --jq '[.state, .head.sha, .base.repo.full_name] | join(" ")')
if [ "$state" != "open $HEAD_SHA $REPO" ]; then
  echo "#$pr is not open with $HEAD_SHA as its head ($state): a newer run will comment."
  exit 1
fi
