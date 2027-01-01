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
from typing import List

SITE = Path(__file__).resolve().parents[3] / "site"

GITHUB = "https://github.com/hkfe/h7"
# The changelog page (devtools/docs/changelog.py), built from CHANGELOG.md.
CHANGELOG = "/changelog"

NAV = [
    ("docs", "/docs", "Docs"),
    ("install", "/docs/guide/install", "Install"),
    # Hidden on narrow screens (style.css); the footer has it too.
    ("changelog", CHANGELOG, "Changelog"),
    ("github", GITHUB, "GitHub"),
]


def header(current: str = "") -> str:
    links = []
    for key, href, label in NAV:
        mark = ' aria-current="page"' if key == current else ""
        if key == "changelog":
            mark += ' class="wide"'
        links.append(f'<a href="{href}"{mark}>{label}</a>')
    return (
        '<a class="skip" href="#content">Skip to the content</a>\n'
        '<header class="site-header">\n'
        '<div class="wrap site-header-row">\n'
        '<a class="brand" href="/" aria-label="H7, home">'
        '<img src="/img/h7-mark.svg" alt="" width="34" height="22"></a>\n'
        f'<nav aria-label="Site">{"".join(links)}</nav>\n'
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
        f'<a href="{GITHUB}/releases/latest">Latest release</a>'
        f'<a href="{CHANGELOG}">Changelog</a>'
        f'<a href="{GITHUB}">GitHub</a>'
        f'<a href="{GITHUB}/blob/staging/LICENSE">License</a>'
        "</nav>\n"
        f"<p>H7 is preview software. Expect changes, including to the plugin API.{extra}</p>\n"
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


OLD_FRAME = 'class="site-header"'
_MAIN = re.compile(r'<main id="content" class="docs-main">.*?</main>', re.S)
_TOC = re.compile(r'<nav class="toc"[^>]*>.*?</nav>', re.S)
_NOTOC = re.compile(r'\n?<nav class="toc"[^>]*>.*?</nav>', re.S)
_TITLE = re.compile(r"<title>.*?</title>", re.S)
_DESC = re.compile(r'<meta name="description" content="[^"]*">')
_RELS = re.compile(r'<link rel="(?:prev|next)" href="[^"]*">\n?')
_MNAV = re.compile(r'(<details class="m-nav"><summary><span class="label">[^<]*</span><b>)[^<]*(</b>)')


def reframe(old: str, template: str) -> str:
    """A docs page the docs generator built in the old design (its
    `site-header` and `site-footer`), moved into the current design's frame:
    `template` is a docs page of that design (the overlaid site-next
    snapshot's), and the old page gives it its title, description,
    previous/next links, main column and "On this page" list. Both share
    the docs layout (docs-layout, docs-main, article.doc, nav.toc), so
    the page's own markup is kept as it is; its header, footer, side
    menu, stylesheets and scripts become the template's. The side menu
    marks no page as current: it lists the design's pages only."""
    main = _MAIN.search(old)
    if not main or not _MAIN.search(template):
        raise ValueError("reframe: a page has no docs-main")
    body = main.group(0).replace('<p class="jump"><a href="#docs-nav">All docs pages and search</a></p>\n', "")
    out = _MAIN.sub(lambda m: body, template, count=1)
    toc = _TOC.search(old)
    out = _TOC.sub(lambda m: toc.group(0), out, count=1) if toc else _NOTOC.sub("", out, count=1)
    for pattern in (_TITLE, _DESC):
        found = pattern.search(old)
        if found:
            out = pattern.sub(lambda m: found.group(0), out, count=1)
    rels = "".join(m.group(0).rstrip("\n") + "\n" for m in _RELS.finditer(old))
    out = _RELS.sub("", out)
    if rels:
        out = out.replace("</head>", rels + "</head>", 1)
    out = re.sub(r'(<details class="side-g"[^>]*>.*?)</details>', lambda m: m.group(0).replace(' aria-current="page"', ""), out, flags=re.S)
    h1 = re.search(r"<h1>(.*?)</h1>", body, re.S)
    if h1:
        out = _MNAV.sub(lambda m: m.group(1) + h1.group(1) + m.group(2), out, count=1)
    return out


def reframe_site(docs: Path, template: Path) -> List[Path]:
    """Reframes every page under `docs` still in the old design (see
    reframe) with `template`, and returns them."""
    frame = template.read_text(encoding="utf-8")
    done = []
    for page in sorted(docs.rglob("*.html")):
        text = page.read_text(encoding="utf-8")
        if OLD_FRAME not in text:
            continue
        with open(page, "w", encoding="utf-8", newline="\n") as f:
            f.write(reframe(text, frame))
        done.append(page)
    return done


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
