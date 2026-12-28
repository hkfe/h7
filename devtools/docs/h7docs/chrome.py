"""The site's shared header and footer (h7.adam.lol and h7.adam.lol/docs). Standard
library only (Python 3.9). docs/design/site.md has the rules.

The docs pages get them from render.py. Static pages (site/index.html,
site/design/specimen.html) hold a copy between marker comments, so they
stay plain files with no build step; the tests check every copy matches,
and this rewrites them (and their stylesheet and script versions, below):

    python devtools/docs/h7docs/chrome.py site/index.html [more pages]

`current` names the nav item of the page, if any ("docs"), and marks it
with aria-current.

Every page links its stylesheets and scripts with `?v=` and a hash of the
file (`asset`, `stamp`). vercel.json caches CSS and JS for a day (and a
week stale) but HTML not at all, so without it a visitor could get a new
page with an old stylesheet.
"""

import hashlib
import re
import sys
from functools import lru_cache
from pathlib import Path

SITE = Path(__file__).resolve().parents[3] / "site"

GITHUB = "https://github.com/hkfe/h7"
PLUGINS = "https://h7.adam.lol/plugins"
CHANGELOG = f"{GITHUB}/blob/staging/CHANGELOG.md"

NAV = [
    ("docs", "/docs", "Docs"),
    # The full address: a build with an old Python has no /plugins (site-build.sh).
    ("plugins", PLUGINS, "Plugins"),
    ("github", GITHUB, "GitHub"),
]


def header(current: str = "") -> str:
    links = []
    for key, href, label in NAV:
        mark = ' aria-current="page"' if key == current else ""
        links.append(f'<a href="{href}"{mark}>{label}</a>')
    return (
        '<a class="skip" href="#content">Skip to the content</a>\n'
        '<header class="site-header">\n'
        '<div class="wrap site-header-row">\n'
        '<a class="brand" href="/" aria-label="H7, home">'
        '<img src="/img/h7-mark.svg" alt="" width="52" height="32"></a>\n'
        f'<nav aria-label="Site">{"".join(links)}<a class="key key-ink" href="/#install">Install</a></nav>\n'
        "</div>\n"
        "</header>"
    )


def footer(extra: str = "") -> str:
    """`extra` is HTML put at the end of the note (the docs' "edit this
    page" link); the caller escapes it."""
    return (
        '<footer class="site-footer">\n'
        '<div class="wrap site-footer-row">\n'
        '<nav aria-label="Footer">'
        '<a href="/docs">Docs</a>'
        f'<a href="{PLUGINS}">Plugins</a>'
        f'<a href="{GITHUB}/releases/latest">Latest release</a>'
        f'<a href="{CHANGELOG}">Changelog</a>'
        f'<a href="{GITHUB}">GitHub</a>'
        f'<a href="{GITHUB}/blob/staging/LICENSE">MIT licence</a>'
        "</nav>\n"
        f"<p>H7 is at an early stage and changes often.{extra}</p>\n"
        "</div>\n"
        "</footer>"
    )


@lru_cache(maxsize=None)
def version(url: str) -> str:
    """The first 10 hex digits of the SHA-256 of a site file, from its URL
    (`/docs.css`). Line endings count as LF, so a Windows checkout gets
    the same hash as Vercel's."""
    data = (SITE / url.lstrip("/")).read_bytes().replace(b"\r\n", b"\n")
    return hashlib.sha256(data).hexdigest()[:10]


def asset(url: str) -> str:
    """`/docs.css` -> `/docs.css?v=<hash>`."""
    return f"{url}?v={version(url)}"


ASSET = re.compile(r'(href|src)="(/[\w./-]+\.(?:css|js))(?:\?v=[^"]*)?"')


def stamp(text: str) -> str:
    """Gives every local stylesheet and script link in a page its current
    `?v=` (a link to a file that does not exist is left alone)."""

    def one(m):
        kind, url = m.group(1), m.group(2)
        if not (SITE / url.lstrip("/")).is_file():
            return m.group(0)
        return f'{kind}="{asset(url)}"'

    return ASSET.sub(one, text)


BLOCK = re.compile(r"<!-- site-(header|footer)(?: current=(\w+))? -->\n(?:.*?\n)?<!-- /site-\1 -->", re.S)


def fill(text: str) -> str:
    """Rewrites every `<!-- site-header [current=x] -->...<!-- /site-header -->`
    and `<!-- site-footer -->...<!-- /site-footer -->` block in a page, and
    stamps its stylesheet and script links (`stamp`)."""

    def one(m):
        kind, current = m.group(1), m.group(2) or ""
        body = header(current) if kind == "header" else footer()
        opening = f"<!-- site-{kind}" + (f" current={current}" if current else "") + " -->"
        return f"{opening}\n{body}\n<!-- /site-{kind} -->"

    return stamp(BLOCK.sub(one, text))


def main(paths) -> int:
    for name in paths:
        path = Path(name)
        text = path.read_text(encoding="utf-8")
        new = fill(text)
        if len(BLOCK.findall(new)) != 2:
            print(f"{name}: needs one site-header and one site-footer block", file=sys.stderr)
            return 1
        if new != text:
            with open(path, "w", encoding="utf-8", newline="\n") as f:
                f.write(new)
            print(f"chrome: updated {name}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
