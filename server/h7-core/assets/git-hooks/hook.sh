#!/bin/sh
# H7's git hook, written read-only under every hook name by h7-server on
# start. A thread's git finds it through core.hooksPath (GIT_CONFIG_*
# in the thread's environment). It runs the repository's own hook of the
# same name, with the same arguments and input, and prepare-commit-msg then
# adds H7's co-author trailer.
name=${0##*/}

# The repository's own hooks folder: its last core.hooksPath that is not
# H7's, else <git common dir>/hooks. A relative one is from here, where
# git runs hooks.
repo_hooks() {
	git config --type=path --get-all core.hooksPath 2>/dev/null |
		grep -vxF "${H7_GIT_HOOKS:-}" | tail -n 1
}
dir=$(repo_hooks)
[ -n "$dir" ] || dir="$(git rev-parse --git-common-dir)/hooks"
hook=
# Git for Windows also runs <name>.exe: its sh finds that as <name> too.
# Never H7's own hook again (a repository pointing at H7's folder).
if [ -f "$dir/$name" ] && [ -x "$dir/$name" ] &&
	[ "$(cd "$dir" && pwd -P)" != "$(cd "${0%/*}" && pwd -P)" ]; then
	hook="$dir/$name"
fi

if [ "$name" != prepare-commit-msg ]; then
	[ -n "$hook" ] || exit 0
	exec "$hook" "$@"
fi

# prepare-commit-msg <file> [<source> [<commit>]]: the repository's hook
# first, so a hook that rewrites the message keeps the trailer.
if [ -n "$hook" ]; then
	"$hook" "$@" || exit $?
fi
[ "${H7_COAUTHOR:-1}" != 0 ] && [ -n "${H7_COAUTHOR_TRAILER:-}" ] || exit 0
case "${2:-}" in
merge | squash) exit 0 ;;
esac
# A merge finished by "git commit" after a conflict comes as "message"
# (with -m) or with no source: MERGE_HEAD tells.
git rev-parse -q --verify MERGE_HEAD >/dev/null && exit 0
first=
IFS= read -r first <"$1" || true
case "$first" in
"fixup! "* | "squash! "* | "amend! "*) exit 0 ;;
esac
# A message with no text yet (an editor opens next) stays empty: an
# unedited one must still abort the commit. With -v the diff below the
# scissors line is not text. A -m, -F, -c or -C message keeps its "#"
# lines (git cleans it up as whitespace), so they count as text there.
strip=
case "${2:-}" in
"" | template) strip=--strip-comments ;;
esac
[ -n "$(sed '/^. -\{24\} >8 -\{24\}$/,$d' "$1" |
	git stripspace $strip)" ] || exit 0
# --no-divider: a "---" line in the body is text, not the end of the
# message, so the trailer still goes at the end.
git interpret-trailers --in-place --no-divider --if-exists addIfDifferent \
	--trailer "$H7_COAUTHOR_TRAILER" "$1" || true
exit 0
