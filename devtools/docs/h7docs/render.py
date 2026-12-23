"""Pages to HTML files, in the landing page's terminal look: one bordered
window per page, a title row (`h7 docs · <section> · <page>`, the version
on the right), the nav on the left and the page on the right. Standard
library only (Python 3.9). No external fonts, scripts or trackers: the
site's CSP allows only its own files.
"""

import html
import json
import re
from pathlib import Path
from typing import Dict, List, Optional

from . import markdown
from .model import Page, Section

GITHUB = "https://github.com/hkfe/h7"


def esc(text: str) -> str:
    return html.escape(text, quote=True)


def link_for(pages: Dict[str, Page], current: Optional[Page] = None):
    """Rewrites links between Markdown sources: `install.md` and
    `install.md#x` become the page's URL; other links stay. A relative path
    from the current page's source (`../../guide/install.md`) finds that
    file's page; otherwise the file name does."""
    by_source = {p.source.resolve(): p for p in pages.values() if p.source is not None}

    def fix(url: str) -> str:
        path, _, anchor = url.partition("#")
        name = path.rsplit("/", 1)[-1]
        if not path or "://" in path or not name.endswith(".md"):
            return url
        tail = f"#{anchor}" if anchor else ""
        if current is not None and current.source is not None:
            page = by_source.get((current.source.parent / path).resolve())
            if page is not None:
                return page.url + tail
        if name[:-3] in pages:
            return pages[name[:-3]].url + tail
        return url

    return fix


def page_body(page: Page, pages: Dict[str, Page]) -> str:
    if page.html:
        page.headings = [
            (int(level), hid, re.sub(r"<[^>]+>", "", text))
            for level, hid, text in re.findall(r'<h([2-4]) id="([^"]+)">(.*?)</h[2-4]>', page.body)
        ]
        return page.body
    body, headings = markdown.render(page.body, link_for(pages, page))
    page.headings = headings
    return body


def nav(sections: List[Section], current: Optional[Page]) -> str:
    parts = [
        '<nav class="side" aria-label="Docs">',
        '<div class="search" id="search" hidden><input type="search" id="q" autocomplete="off" '
        'placeholder="search  /" aria-label="Search the docs" aria-controls="hits">'
        '<ul id="hits" hidden></ul></div>',
    ]
    for section in sections:
        parts.append(f'<p class="sec">{esc(section.title)}</p><ul>')
        for page in section.pages:
            here = current is not None and page.url == current.url
            attr = ' aria-current="page"' if here else ""
            parts.append(f'<li><a href="{esc(page.url)}"{attr}>{esc(page.title)}</a></li>')
        parts.append("</ul>")
    parts.append("</nav>")
    return "".join(parts)


def toc(page: Page) -> str:
    items = [(level, hid, text) for level, hid, text in page.headings if level in (2, 3)]
    if len(items) < 2:
        return ""
    lis = "".join(
        f'<li class="l{level}"><a href="#{esc(hid)}">{markdown.inline(text)}</a></li>' for level, hid, text in items
    )
    return f'<nav class="toc" aria-label="On this page"><p class="sec">On this page</p><ul>{lis}</ul></nav>'


KEYS = (
    '<aside class="keys" id="keys" hidden aria-label="Keys"><p class="sec">keys</p><dl>'
    "<dt>/</dt><dd>search</dd><dt>[ ]</dt><dd>the previous and the next page</dd>"
    "<dt>g</dt><dd>the docs index</dd><dt>?</dt><dd>these keys</dd><dt>Esc</dt><dd>close</dd></dl></aside>"
)


def neighbours(sections: List[Section], current: Optional[Page]) -> str:
    """`<link rel=prev/next>` for the `[` and `]` keys."""
    if current is None:
        return ""
    order = [p for s in sections for p in s.pages]
    urls = [p.url for p in order]
    if current.url not in urls:
        return ""
    i = urls.index(current.url)
    links = []
    if i > 0:
        links.append(f'<link rel="prev" href="{esc(urls[i - 1])}">')
    if i + 1 < len(urls):
        links.append(f'<link rel="next" href="{esc(urls[i + 1])}">')
    return "\n".join(links) + ("\n" if links else "")


def document(title: str, crumbs: List[str], version: str, sections: List[Section], current: Optional[Page], body: str, description: str = "") -> str:
    trail = " · ".join(esc(c) for c in crumbs)
    desc = esc(description or "H7's documentation: install, use, configure and extend H7.")
    edit = ""
    if current is not None and current.repo_path:
        edit = f' · <a href="{GITHUB}/blob/staging/{esc(current.repo_path)}">edit this page</a>'
    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{esc(title)}</title>
<meta name="description" content="{desc}">
<meta name="color-scheme" content="dark">
<meta name="theme-color" content="#0c0c0c">
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="stylesheet" href="/style.css">
<link rel="stylesheet" href="/docs.css">
{neighbours(sections, current)}<script src="/docs.js" defer></script>
</head>
<body class="docs">
<a class="skip" href="#content">Skip to the page</a>
<div class="window">
<header class="titlebar"><a class="name" href="/">h7</a> <a href="/docs">docs</a> · {trail}<span class="ver">v{esc(version)}</span></header>
<div class="panes">
{nav(sections, current)}
<main id="content" class="content">
{body}
</main>
{toc(current) if current is not None else ""}
</div>
{KEYS}
</div>
<footer>
<nav aria-label="Links"><a href="/">h7.dev</a> <a href="{GITHUB}">GitHub</a> <a href="{GITHUB}/releases/latest">Latest release</a> <a href="{GITHUB}/blob/staging/CHANGELOG.md">Changelog</a></nav>
<p>Preview software, MIT licensed. Expect changes, including to the plugin API{edit}.</p>
</footer>
</body>
</html>
"""


def render_page(page: Page, section: Section, sections: List[Section], pages: Dict[str, Page], version: str) -> str:
    body = page_body(page, pages)
    head = f'<h1>{esc(page.title)}</h1>'
    if page.description:
        head += f'<p class="lede">{markdown.inline(page.description)}</p>'
    return document(
        f"{page.title} · H7 docs",
        [section.title, page.title],
        version,
        sections,
        page,
        head + "\n" + body,
        page.description,
    )


def render_index(sections: List[Section], version: str) -> str:
    parts = ["<h1>H7 docs</h1>", '<p class="lede">How to install, use, configure and extend H7, a full-screen terminal app for Claude Code.</p>']
    for section in sections:
        parts.append(f'<h2 id="{esc(section.key)}">{esc(section.title)}</h2><ul class="pages">')
        for page in section.pages:
            blurb = f" <span>{markdown.inline(page.description)}</span>" if page.description else ""
            parts.append(f'<li><a href="{esc(page.url)}">{esc(page.title)}</a>{blurb}</li>')
        parts.append("</ul>")
    return document("H7 docs", ["index"], version, sections, None, "\n".join(parts))


def search_index(sections: List[Section]) -> List[dict]:
    """What docs.js searches: per page its title (t), URL (u), section (s),
    headings as [id, text] (h) and plain text (x). Call after rendering,
    which fills in the headings."""
    entries = []
    for section in sections:
        for page in section.pages:
            text = page.body if page.html else markdown.render(page.body)[0]
            text = re.sub(r'<a class="anchor"[^>]*>#</a>', "", text)
            # The gallery's text renders are pictures, not words to search.
            text = re.sub(r'<pre class="render">.*?</pre>', " ", text, flags=re.S)
            text = html.unescape(re.sub(r"<[^>]+>", " ", text))
            entries.append(
                {
                    "t": page.title,
                    "u": page.url,
                    "s": section.title,
                    "h": [[hid, html.unescape(re.sub(r"<[^>]+>|[`*]", "", t))] for _, hid, t in page.headings],
                    "x": " ".join((page.description + " " + text).split())[:3000],
                }
            )
    return entries


def _write(path: Path, text: str) -> None:
    # Path.write_text has no `newline` before Python 3.10.
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def write_site(out: Path, sections: List[Section], version: str) -> List[Path]:
    """Writes every page under `out` (`out/index.html`,
    `out/<section>/<slug>.html`) and returns the files written."""
    by_slug: Dict[str, Page] = {}
    for section in sections:
        for page in section.pages:
            # Keyed by URL too, so a source path finds pages with one slug.
            by_slug.setdefault(page.slug, page)
            by_slug.setdefault(page.url, page)
    written = []
    out.mkdir(parents=True, exist_ok=True)
    index = out / "index.html"
    _write(index, render_index(sections, version))
    written.append(index)
    for section in sections:
        for page in section.pages:
            # A page's file follows its URL (Vercel's clean URLs): an index
            # is its folder's index.html.
            folder = out / page.section
            folder.mkdir(parents=True, exist_ok=True)
            path = folder / f"{page.slug}.html"
            _write(path, render_page(page, section, sections, by_slug, version))
            written.append(path)
    search = out / "search.json"
    _write(search, json.dumps(search_index(sections), ensure_ascii=False, separators=(",", ":")))
    written.append(search)
    return written
