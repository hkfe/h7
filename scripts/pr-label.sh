#!/usr/bin/env bash
# Labels a pull request from its title and changed paths.
#
#   scripts/pr-label.sh [--labels-only] <pr-number>
#
# Labels are only ever added. The type label (type:*) is added only when the
# PR has none, so a type set by hand stays. `--labels-only` is accepted for
# the workflow's edit events and changes nothing: labelling is all it does.
#
# Needs: git, gh (authenticated, or GH_TOKEN set), and an `origin` remote on
# GitHub. Runs in Git Bash and on Linux.

set -euo pipefail

usage() {
    echo "usage: $0 [--labels-only] <pr-number>" >&2
    exit 2
}

pr=""
while [ $# -gt 0 ]; do
    case "$1" in
        --labels-only) ;;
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
trap 'rm -rf "$tmp"' EXIT

# ----- facts about the PR -----

title="$(gh pr view "$pr" -R "$repo" --json title -q .title)"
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
while IFS= read -r path; do
    case "$path" in
        docs/* | *.md) ;;
        *) docs_only=false ;;
    esac
    case "$path" in
        clients/tui/*) add area:tui ;;
        clients/*) add area:clients ;;
        protocol/*) add area:protocol ;;
        server/h7-lua/* | server/h7-server/src/plugins.rs | server/h7-server/src/builtin.luau | \
            server/h7-server/tests/plugins.rs | plugin-registry/*)
            add area:plugins ;;
        server/h7-server/src/backend/claude* | server/h7-server/tests/fixtures/*claude*)
            add area:backend-claude ;;
        server/h7-server/src/backend/codex* | server/h7-server/tests/fixtures/*codex*)
            add area:backend-codex ;;
        server/h7-server/*) add area:server ;;
        devtools/*) add area:devtools ;;
        packaging/* | HomebrewFormula/*) add area:install ;;
        .github/* | scripts/*) add area:ci ;;
        server/* | Cargo.toml | Cargo.lock | clippy.toml | rustfmt.toml) add area:core ;;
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
