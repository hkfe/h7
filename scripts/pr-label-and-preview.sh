#!/usr/bin/env bash
# Labels a pull request from its title and changed paths and, when it
# changes the terminal UI, renders preview images of the UI at the PR head
# and puts them in a "## UI preview" section of the PR body.
#
#   scripts/pr-label-and-preview.sh [--labels-only] <pr-number>
#
# Labels are only ever added. The type label (type:*) is added only when the
# PR has none, so a type set by hand stays. Previews are made for open PRs
# only: the images are committed to the orphan branch `pr-assets` under
# pr-<n>/<short-sha>/ and linked from the PR body. Running it again is safe:
# an unchanged picture makes no commit and an unchanged body no edit.
#
# Needs: git, gh (authenticated, or GH_TOKEN set), cargo for previews, and an
# `origin` remote on GitHub. Runs in Git Bash and on Linux.

set -euo pipefail

usage() {
    echo "usage: $0 [--labels-only] <pr-number>" >&2
    exit 2
}

labels_only=false
pr=""
while [ $# -gt 0 ]; do
    case "$1" in
        --labels-only) labels_only=true ;;
        -h | --help) usage ;;
        *) [ -z "$pr" ] || usage; pr="$1" ;;
    esac
    shift
done
case "$pr" in '' | *[!0-9]*) usage ;; esac

repo="${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner -q .nameWithOwner)}"
root="$(git rev-parse --show-toplevel)"
cd "$root"

tmp="$(mktemp -d)"
cleanup() {
    if [ -n "${head_tree:-}" ] && [ -d "$head_tree" ]; then
        git worktree remove --force "$head_tree" >/dev/null 2>&1 || true
    fi
    rm -rf "$tmp"
}
trap cleanup EXIT

# ----- facts about the PR -----

title="$(gh pr view "$pr" -R "$repo" --json title -q .title)"
state="$(gh pr view "$pr" -R "$repo" --json state -q .state)"
sha="$(gh pr view "$pr" -R "$repo" --json headRefOid -q .headRefOid)"
existing="$(gh pr view "$pr" -R "$repo" --json labels -q '.labels[].name')"
gh api --paginate "repos/$repo/pulls/$pr/files" --jq '.[].filename' >"$tmp/files"

# ----- labels -----

labels=()
add() {
    local label
    for label in "${labels[@]}"; do [ "$label" = "$1" ] && return 0; done
    labels+=("$1")
}

docs_only=true
ui=false
while IFS= read -r path; do
    case "$path" in
        docs/* | *.md) ;;
        *) docs_only=false ;;
    esac
    case "$path" in
        crates/h7/src/tui/* | crates/h7/src/render.rs) ui=true ;;
    esac
    case "$path" in
        crates/h7/src/tui/* | crates/h7/src/render.rs | crates/h7/src/screensaver/* | crates/h7/src/palette.rs)
            add area:tui ;;
        crates/h7-protocol/*) add area:protocol ;;
        crates/h7-plugin/* | crates/h7-server/src/plugins.rs | crates/h7-server/tests/plugin_host.rs | \
            crates/h7/src/cmd/plugin.rs | crates/h7/src/cmd/mcp_bridge.rs)
            add area:plugins ;;
        crates/h7-server/src/backend/claude* | crates/h7-server/tests/fixtures/*claude*)
            add area:backend-claude ;;
        crates/h7-server/src/backend/codex* | crates/h7-server/tests/fixtures/*codex*)
            add area:backend-codex ;;
        crates/h7-server/*) add area:server ;;
        .github/* | scripts/*) add area:ci ;;
        crates/* | Cargo.toml | Cargo.lock | clippy.toml | rustfmt.toml) add area:core ;;
    esac
done <"$tmp/files"
[ -s "$tmp/files" ] || docs_only=false

if [[ "$title" =~ ^(M|Milestone\ )([5-9])([^0-9]|$) ]]; then
    add "M${BASH_REMATCH[2]}"
fi

if ! grep -q '^type:' <<<"$existing"; then
    if [[ "$title" =~ ^Release ]]; then
        add type:release
    elif grep -Eq '(^|[^[:alnum:]])[Ff]ix' <<<"$title"; then
        add type:fix
    elif $docs_only; then
        add type:docs
    else
        add type:feature
    fi
fi

preview=false
if $ui && ! $labels_only && [ "$state" = OPEN ]; then
    preview=true
fi

missing=()
for label in "${labels[@]}"; do
    grep -qxF "$label" <<<"$existing" || missing+=("$label")
done
if [ ${#missing[@]} -gt 0 ]; then
    gh pr edit "$pr" -R "$repo" --add-label "$(IFS=,; echo "${missing[*]}")" >/dev/null
    echo "#$pr: added labels ${missing[*]}"
else
    echo "#$pr: labels up to date (${labels[*]:-none})"
fi

$preview || exit 0

# ----- previews -----

short="${sha:0:7}"
dir="pr-$pr/$short"
out="$tmp/out"
head_tree="$tmp/head"

git fetch -q origin "+refs/pull/$pr/head:refs/remotes/origin/pr-head-$pr"
git worktree add -q --detach "$head_tree" "$sha"
(
    cd "$head_tree"
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
    H7_SNAPSHOT_DIR="$out" cargo test -q -p h7 --bin h7 \
        tui::snapshot::tests::write_snapshots -- --ignored --exact >&2
)
if [ ! -s "$out/scenes.tsv" ]; then
    echo "#$pr: the PR head has no snapshot tool; no preview" >&2
    exit 0
fi

# Commit the pictures to pr-assets without a checkout: a tree built in a
# private index on top of the branch's last commit. A rejected push (someone
# else pushed meanwhile) is retried on the new tip.
: "${GIT_AUTHOR_NAME:=$(git config user.name || echo pr-preview)}"
: "${GIT_AUTHOR_EMAIL:=$(git config user.email || echo pr-preview@users.noreply.github.com)}"
export GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL
export GIT_COMMITTER_NAME="${GIT_COMMITTER_NAME:-$GIT_AUTHOR_NAME}"
export GIT_COMMITTER_EMAIL="${GIT_COMMITTER_EMAIL:-$GIT_AUTHOR_EMAIL}"

pushed=false
for attempt in 1 2 3; do
    parent=""
    if git fetch -q origin "+refs/heads/pr-assets:refs/remotes/origin/pr-assets" 2>/dev/null; then
        parent="$(git rev-parse refs/remotes/origin/pr-assets)"
    fi
    export GIT_INDEX_FILE="$tmp/index"
    rm -f "$GIT_INDEX_FILE"
    if [ -n "$parent" ]; then
        git read-tree "$parent"
        git rm -q -r --cached --ignore-unmatch -- "$dir" >/dev/null
    else
        git read-tree --empty
    fi
    while IFS=$'\t' read -r scene _; do
        blob="$(git hash-object -w --no-filters "$out/$scene.svg")"
        git update-index --add --cacheinfo "100644,$blob,$dir/$scene.svg"
    done <"$out/scenes.tsv"
    tree="$(git write-tree)"
    unset GIT_INDEX_FILE
    if [ -n "$parent" ] && [ "$tree" = "$(git rev-parse "$parent^{tree}")" ]; then
        echo "#$pr: previews for $short already on pr-assets"
        pushed=true
        break
    fi
    commit="$(git commit-tree "$tree" ${parent:+-p "$parent"} -m "Previews for #$pr at $short")"
    if git push -q origin "$commit:refs/heads/pr-assets"; then
        echo "#$pr: pushed previews for $short to pr-assets"
        pushed=true
        break
    fi
    echo "#$pr: push to pr-assets rejected (attempt $attempt), retrying" >&2
done
$pushed || { echo "#$pr: could not push previews" >&2; exit 1; }

# ----- PR body -----

{
    echo "## UI preview"
    echo
    echo "<!-- Filled in by scripts/pr-label-and-preview.sh; edits here are replaced. -->"
    echo "Rendered at $short: the real view and theme on a 100x30 test terminal."
    while IFS=$'\t' read -r scene caption; do
        echo
        echo "**$scene**: $caption"
        echo
        echo "![$scene](https://github.com/$repo/blob/pr-assets/$dir/$scene.svg?raw=true)"
    done <"$out/scenes.tsv"
} >"$tmp/section"

# Drops trailing blank lines.
trim() {
    awk '{ line[NR] = $0 } END { n = NR; while (n > 0 && line[n] ~ /^[[:space:]]*$/) n--; for (i = 1; i <= n; i++) print line[i] }'
}

gh pr view "$pr" -R "$repo" --json body -q .body | tr -d '\r' >"$tmp/body"
# Replace the section (up to the next "## " heading), or append it.
awk -v section="$tmp/section" '
    function emit(   line) { while ((getline line < section) > 0) print line; close(section); done = 1 }
    /^## UI preview[[:space:]]*$/ { emit(); skipping = 1; next }
    skipping && /^## / { skipping = 0; print "" }
    !skipping { print }
    END { if (!done) { print ""; emit() } }
' "$tmp/body" | trim >"$tmp/new-body"

if cmp -s <(trim <"$tmp/body") "$tmp/new-body"; then
    echo "#$pr: UI preview section up to date"
else
    gh pr edit "$pr" -R "$repo" --body-file "$tmp/new-body" >/dev/null
    echo "#$pr: updated the UI preview section"
fi

if ! grep -qxF ui-preview <<<"$existing"; then
    gh pr edit "$pr" -R "$repo" --add-label ui-preview >/dev/null
    echo "#$pr: added label ui-preview"
fi
