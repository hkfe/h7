#!/usr/bin/env bash
# Check that relative links in Markdown files point at files that exist.
#
# Usage: check-md-links.sh [FILE.md...]   (no arguments: every tracked *.md)
#
# Only relative links are checked: URLs (http:, https:, mailto:, ...) and pure
# anchors (#section) are skipped, and so is anything inside code (fenced
# blocks and `inline code`). Exits 1 and lists the broken links if any.
set -euo pipefail

if [ "$#" -eq 0 ]; then
  mapfile -t files < <(git ls-files '*.md')
else
  files=("$@")
fi

# Print "LINE<TAB>TARGET" for every link in a Markdown file, skipping code.
links() {
  awk '
    /^ ? ? ?(```|~~~)/ { fence = !fence; next }
    fence { next }
    {
      line = $0
      gsub(/`+[^`]*`+/, "", line)
      # [text](target), ![alt](target), [text](<target with spaces>)
      rest = line
      while (match(rest, /\]\([ \t]*(<[^>]*>|[^) \t]+)/)) {
        target = substr(rest, RSTART + 2, RLENGTH - 2)
        rest = substr(rest, RSTART + RLENGTH)
        sub(/^[ \t]+/, "", target)
        print NR "\t" unbracket(target)
      }
      # [label]: target
      if (match(line, /^ ? ? ?\[[^]]+\]:[ \t]*(<[^>]*>|[^ \t]+)/)) {
        target = substr(line, RSTART, RLENGTH)
        sub(/^ ? ? ?\[[^]]+\]:[ \t]*/, "", target)
        print NR "\t" unbracket(target)
      }
    }
    function unbracket(s) {
      if (s ~ /^<.*>$/) return substr(s, 2, length(s) - 2)
      return s
    }
  ' "$1"
}

failures=0
checked=0
for file in "${files[@]}"; do
  [ -f "$file" ] || continue # deleted by the change
  checked=$((checked + 1))
  dir=$(dirname "$file")
  while IFS=$'\t' read -r line target; do
    case "$target" in
      '#'* | [a-zA-Z]*:*) continue ;; # anchor or URL scheme
    esac
    path=${target%%#*}
    path=${path%%\?*}
    [ -n "$path" ] || continue
    case "$path" in
      /*) resolved=${path#/} ;;
      *) resolved="$dir/$path" ;;
    esac
    if [ ! -e "$resolved" ]; then
      echo "$file:$line: broken relative link: $target"
      failures=$((failures + 1))
    fi
  done < <(links "$file")
done

if [ "$failures" -gt 0 ]; then
  echo "$failures broken relative link(s)"
  exit 1
fi
echo "checked $checked file(s): relative links ok"
