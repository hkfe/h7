#!/usr/bin/env bash
# Checks that every relative link and asset reference in the landing page
# (site/, served as is by Vercel: see vercel.json) points at a file that
# exists. External links (http:, https:, mailto:) are not fetched. Vercel
# runs it as the site's build command, so a broken link fails the deploy.
#
#   devtools/scripts/check-site-links.sh [site-dir]
#
# A link resolves if the path exists as a file, as a directory with an
# index.html, or with ".html" appended (Vercel's clean URLs). Under docs/,
# an #anchor must also name an id on the page it points at.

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
            '' | http:* | https:* | mailto:* | data:* | javascript:* | '{{'*) continue ;;
        esac
        anchor=""
        case "$ref" in *'#'*) anchor="${ref#*#}" ;; esac
        path="${ref%%#*}"
        path="${path%%\?*}"
        if [ -z "$path" ]; then
            # A link within the page: checked under docs/ (generated ids).
            case "$file" in "$site"/docs/*) ;; *) continue ;; esac
            [ -n "$anchor" ] || continue
            found="$file"
        else
            if [ "${path#/}" != "$path" ]; then
                target="$site$path"
            else
                target="$dir/$path"
            fi
            found=""
            for candidate in "$target" "${target%/}/index.html" "$target.html"; do
                if [ -f "$candidate" ]; then found="$candidate"; break; fi
            done
        fi
        checked=$((checked + 1))
        if [ -n "$found" ]; then
            # An #anchor into the docs must name an id on that page.
            case "$found" in
                "$site"/docs/*.html)
                    if [ -n "$anchor" ] && ! grep -qF "id=\"$anchor\"" "$found"; then
                        echo "broken anchor: ${file#"$site"/} -> $ref" >&2
                        broken=$((broken + 1))
                    fi ;;
            esac
            continue
        fi
        echo "broken: ${file#"$site"/} -> $ref" >&2
        broken=$((broken + 1))
    done < <(grep -oE '(href|src)="[^"]*"' "$file" || true)
done < <(find "$site" -name '*.html' -print0)

echo "check-site-links: $checked links checked, $broken broken"
[ "$broken" -eq 0 ]
