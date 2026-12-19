#!/usr/bin/env bash
# Replaces a rolling pre-release (nightly, preview-pr-<N>) with the files in
# a folder, so that it never holds two builds and a failed upload leaves
# the old one in place:
#
#   rolling-release.sh TAG TITLE COMMIT NOTES_FILE DIR
#
# 1. Uploads everything to a new draft (drafts are invisible to the
#    unauthenticated API that h7 update and the installers use).
# 2. Deletes the old release and its tag (the tag even when no release
#    holds it, as an earlier run that stopped half-way can leave).
# 3. Publishes the draft as TAG at COMMIT: a pre-release, never Latest.
#    If GitHub refuses that tag (a GITHUB_TOKEN may not create a ref to a
#    commit that changes workflows), it tags FALLBACK_TARGET instead, when
#    set; manifest.json still names the commit that was built.
#    If publishing fails after the old release is gone, the draft is kept:
#    it is the only copy of the build left, and a person can publish it
#    (gh release edit DRAFT --tag TAG --draft=false --prerelease).
#
# Needs gh, signed in with contents: write, and GH_REPO.

set -euo pipefail

if [ $# -ne 5 ]; then
    echo "usage: rolling-release.sh TAG TITLE COMMIT NOTES_FILE DIR" >&2
    exit 2
fi
tag=$1
title=$2
commit=$3
notes=$4
dir=$5
: "${GH_REPO:?GH_REPO names the repository}"
draft="$tag-next-${GITHUB_RUN_ID:-local}-${GITHUB_RUN_ATTEMPT:-1}"

drop_draft() {
    gh release delete "$draft" --yes >/dev/null 2>&1 || true
}

if ! gh release create "$draft" "$dir"/* --draft --prerelease --target "$commit" \
    --title "$title" --notes-file "$notes"; then
    drop_draft
    echo "::error::Could not upload the new $tag; the old one is left as it was."
    exit 1
fi

if gh release view "$tag" >/dev/null 2>&1; then
    gh release delete "$tag" --yes
fi
gh api -X DELETE "repos/$GH_REPO/git/refs/tags/$tag" >/dev/null 2>&1 || true

if gh release edit "$draft" --tag "$tag" --draft=false --prerelease --latest=false; then
    echo "Published $tag at $commit."
    exit 0
fi
if [ -n "${FALLBACK_TARGET:-}" ] &&
    gh release edit "$draft" --tag "$tag" --target "$FALLBACK_TARGET" --draft=false --prerelease --latest=false; then
    echo "::warning::GitHub refused the tag $tag at $commit; it points at $FALLBACK_TARGET instead (manifest.json names $commit)."
    exit 0
fi
# The old release is gone already: keep the draft, the only copy left.
echo "::error::Could not publish $tag. The build is kept as the draft $draft: publish it with gh release edit $draft --tag $tag --draft=false --prerelease --latest=false"
exit 1
