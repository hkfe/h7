#!/usr/bin/env bash
# shots.sh MESSAGE COMMAND...: runs COMMAND in a fresh shallow clone of the
# $BRANCH branch of $REPO and pushes what it changed as one commit called
# MESSAGE. A push that loses a race is retried from a new clone, so a
# commit another writer pushed first is never lost and nothing is ever
# force-pushed. The first time, the branch is made with no history.
set -euo pipefail
message="$1"
shift
url="https://github.com/$REPO.git"
for try in 1 2 3 4 5; do
  shots=$(mktemp -d)
  if git ls-remote --exit-code --heads "$url" "$BRANCH" > /dev/null; then
    git clone --quiet --depth 1 --branch "$BRANCH" "$url" "$shots"
  else
    git init --quiet "$shots"
    git -C "$shots" checkout --quiet --orphan "$BRANCH"
    printf '%s\n' "# h7-snapshots" "" \
      "Pictures for the UI snapshot comments on pull requests (snap-comment.yml)." \
      "Only ever appended to; folders of closed pull requests are removed by ordinary commits." \
      > "$shots/README.md"
    git -C "$shots" remote add origin "$url"
  fi
  git -C "$shots" config user.name "github-actions[bot]"
  git -C "$shots" config user.email "41898282+github-actions[bot]@users.noreply.github.com"
  (cd "$shots" && "$@")
  git -C "$shots" add -A
  if git -C "$shots" diff --cached --quiet; then
    echo "Nothing to change."
    exit 0
  fi
  git -C "$shots" commit --quiet -m "$message"
  # A new branch is made only if nobody made it meanwhile; an existing one
  # only moves forward from the commit cloned.
  if git -C "$shots" push --quiet origin "HEAD:refs/heads/$BRANCH"; then
    exit 0
  fi
  echo "Push $try lost a race: trying again from a new clone."
  rm -rf "$shots"
  sleep $((try * 3 + RANDOM % 5))
done
echo "shots.sh: could not push after 5 tries" >&2
exit 1
