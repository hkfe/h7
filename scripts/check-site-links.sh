#!/usr/bin/env bash
# Checks that every relative link and asset reference in the landing page
# (site/, served as is by Vercel: see vercel.json) points at a file that
# exists. External links (http:, https:, mailto:) are not fetched. Vercel
# runs it as the site's build command, so a broken link fails the deploy.
#
#   scripts/check-site-links.sh [site-dir]
#
# A link resolves if the path exists as a file, as a directory with an
# index.html, or with ".html" appended (Vercel's clean URLs).

set -euo pipefail

site="${1:-site}"
[ -d "$site" ] || { echo "check-site-links: no directory $site" >&2; exit 2; }
site="$(cd "$site" && pwd)"

broken=0
checked=0
while IFS= read -r -d '' file; do
    dir="$(dirname "$file")"
    while IFS= read -r ref; do
        ref="${ref#*=}"
        ref="${ref#[\"\']}"
        ref="${ref%[\"\']}"
        case "$ref" in
            '' | '#'* | http:* | https:* | mailto:* | data:* | javascript:* | '{{'*) continue ;;
        esac
        path="${ref%%#*}"
        path="${path%%\?*}"
        [ -n "$path" ] || continue
        if [ "${path#/}" != "$path" ]; then
            target="$site$path"
        else
            target="$dir/$path"
        fi
        checked=$((checked + 1))
        if [ -f "$target" ] || [ -f "${target%/}/index.html" ] || [ -f "$target.html" ]; then
            continue
        fi
        echo "broken: ${file#"$site"/} -> $ref" >&2
        broken=$((broken + 1))
    done < <(grep -oE '(href|src)="[^"]*"' "$file" || true)
done < <(find "$site" -name '*.html' -print0)

echo "check-site-links: $checked links checked, $broken broken"
[ "$broken" -eq 0 ]
