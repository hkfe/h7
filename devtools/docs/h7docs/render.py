"""Pages to HTML files, inside the site header and footer (chrome.py).
Standard library only (Python 3.9). No external fonts, scripts or
trackers: the site's CSP allows only its own files.

Each page is three columns on a wide screen: the docs nav, the page, and
its contents. The page comes first in the HTML, so on a phone it is what
you see first; the nav follows it (a link at the top jumps there), and the
contents fold into a `<details>` above the text. docs/design/site.md has
the rules; site/docs.css the look.
"""

import html
import json
import re
import shutil
import struct
from pathlib import Path
from typing import Dict, List, Optional

from . import chrome, markdown, reference
from .model import DocsError, Page, Section

GITHUB = "https://github.com/hkfe/h7"
ROOT = Path(__file__).resolve().parents[3]

#: A section's line on the docs index.
INTROS = {
    "guide": "Install H7, start a chat, learn the keys, configure it.",
    "api": "For people writing plugins: what a plugin can do, how it declares itself, and every call it can make.",
    "plugins": "Every plugin in the registry, with what it needs and the permissions it needs.",
}


def esc(text: str) -> str:
    return html.escape(text, quote=True)


def plain(text: str) -> str:
    """A title without its Markdown, for `<title>` and the nav."""
    return re.sub(r"[`*]", "", text)


def link_for(page: Page, by_source: Dict[Path, Page], root: Path = ROOT):
    """Rewrites a relative link in a Markdown source: to another docs page,
    its site URL; to any other file in the repo, that file on GitHub.
    Absolute and in-page links stay as they are."""

    base = page.source.parent if page.source is not None else None

    def fix(url: str) -> str:
        path, _, anchor = url.partition("#")
        if not path or base is None or "://" in path or path.startswith(("/", "mailto:")):
            return url
        target = (base / path).resolve()
        hit = by_source.get(target)
        if hit is not None:
            return hit.url + (f"#{anchor}" if anchor else "")
        name = path.rsplit("/", 1)[-1]
        if name.endswith(".md") and not target.exists():
            # A bare `install.md` from another folder's source: the one page
            # whose source has that name.
            named = [p for src, p in by_source.items() if src.name == name]
            if len(named) == 1:
                return named[0].url + (f"#{anchor}" if anchor else "")
        try:
            rel = target.relative_to(root.resolve()).as_posix()
        except ValueError:
            return url
        if target.exists():
            kind = "tree" if target.is_dir() else "blob"
            return f"{GITHUB}/{kind}/staging/{rel}" + (f"#{anchor}" if anchor else "")
        return url

    return fix


def image_size(path: Path):
    """(width, height) of a PNG, or of an SVG from its `width` and `height`."""
    data = path.read_bytes()
    if data[:8] == b"\x89PNG\r\n\x1a\n":
        return struct.unpack(">II", data[16:24])
    m = re.search(rb"<svg\b[^>]*?\swidth=\"(\d+)\"[^>]*?\sheight=\"(\d+)\"", data[:2000])
    if m:
        return int(m.group(1)), int(m.group(2))
    raise ValueError("not a PNG, or an SVG with a width and a height")


#: Where the site keeps optimised screenshots, by URL folder.
SHOTS = ("landing", "shots")


def image_for(page: Page, assets: Dict[str, Path], root: Path = ROOT):
    """Resolves `![alt](path)` in a page: a PNG or SVG under docs/images.
    It is served from /docs/images/ (write_site copies the files in
    `assets`), unless site/img/landing or site/img/shots has the same PNG:
    then from there, with its WebP, and with `<name>-phone.png` (and its
    WebP) for phones if there is one (docs/design/site.md, "Screenshots")."""

    def resolve(src: str):
        images = (root / "docs" / "images").resolve()
        target = (page.source.parent / src).resolve() if page.source is not None else None
        try:
            rel = target.relative_to(images).as_posix() if target is not None else None
        except ValueError:
            rel = None
        if rel is None or not target.is_file() or target.suffix.lower() not in (".png", ".svg"):
            raise DocsError(page.source, 1, f"an image is a .png or .svg file under docs/images, not {src!r}")
        width, height = image_size(target)
        for name in SHOTS:
            folder = root / "site" / "img" / name
            png = folder / target.name
            if png.is_file() and png.read_bytes() == target.read_bytes():
                return markdown.Image(_picture(folder, name, target.stem, width, height),
                                      _phone(folder, name, target.stem))
        assets[rel] = target
        return markdown.Image(markdown.Picture(f"/docs/images/{rel}", width, height))

    return resolve


def _picture(folder: Path, name: str, stem: str, width: int, height: int) -> "markdown.Picture":
    webp = folder / f"{stem}.webp"
    return markdown.Picture(f"/img/{name}/{stem}.png", width, height,
                            f"/img/{name}/{webp.name}" if webp.is_file() else "")


def _phone(folder: Path, name: str, stem: str):
    png = folder / f"{stem}-phone.png"
    if not png.is_file():
        return None
    width, height = image_size(png)
    return _picture(folder, name, f"{stem}-phone", width, height)


def page_body(page: Page, by_source: Dict[Path, Page], assets: Optional[Dict[str, Path]] = None) -> str:
    if page.html:
        page.headings = [
            (int(level), hid, re.sub(r"<[^>]+>", "", text))
            for level, hid, text in re.findall(r'<h([2-4]) id="([^"]+)">(.*?)</h[2-4]>', page.body)
        ]
        return markdown.unique_table_names(page.body)
    link = link_for(page, by_source)
    if page.section == "api" and page.slug == "reference":
        found = reference.render(page.body, link)
        if found is not None:
            body, page.headings = found
            return f'<div class="ref">{body}</div>'
    body, headings = markdown.render(page.body, link, image_for(page, {} if assets is None else assets))
    page.headings = headings
    return body


def nav(sections: List[Section], current: Optional[Page]) -> str:
    parts = [
        '<nav class="side" id="docs-nav" aria-label="Docs">',
        '<div class="search" id="search" hidden>'
        '<label class="label" for="q">Search the docs</label>'
        '<input type="search" id="q" autocomplete="off" spellcheck="false" placeholder="Search" '
        'aria-controls="hits" aria-describedby="search-help">'
        '<p id="search-help" class="sr-only">Results show below as you type; Up and Down move, Enter opens.</p>'
        '<ul id="hits" hidden></ul></div>',
        '<p class="side-home"><a href="/docs"' + (' aria-current="page"' if current is None else "") + ">Docs home</a></p>",
    ]
    for section in sections:
        pages = section.pages
        here_section = current is not None and current.section == section.key
        if section.key == "plugins" and not here_section:
            pages = pages[:1]  # the directory; its plugins only once you are in it
        parts.append(f'<h2 class="side-sec">{esc(section.title)}</h2><ul>')
        for page in pages:
            here = current is not None and page.url == current.url
            attr = ' aria-current="page"' if here else ""
            parts.append(f'<li><a href="{esc(page.url)}"{attr}>{esc(plain(page.label))}</a></li>')
        parts.append("</ul>")
    parts.append("</nav>")
    return "".join(parts)


def toc_items(page: Page) -> List[tuple]:
    return [(level, hid, text) for level, hid, text in page.headings if 2 <= level <= page.toc_depth]


def toc_list(items: List[tuple]) -> str:
    return "<ul>" + "".join(
        f'<li class="l{level}"><a href="#{esc(hid)}">{markdown.inline(text)}</a></li>' for level, hid, text in items
    ) + "</ul>"


def toc(page: Optional[Page]) -> str:
    """The contents in the right-hand column (wide screens)."""
    items = toc_items(page) if page is not None else []
    if len(items) < 2:
        return ""
    return f'<nav class="toc" aria-labelledby="toc-title"><h2 class="side-sec" id="toc-title">On this page</h2>{toc_list(items)}</nav>'


def toc_inline(page: Page) -> str:
    """The same contents, folded, above the text (narrower screens)."""
    items = toc_items(page)
    if len(items) < 2:
        return ""
    return f'<details class="toc-inline"><summary>On this page</summary>{toc_list(items)}</details>'


def order_of(sections: List[Section]) -> List[Page]:
    return [p for s in sections for p in s.pages]


def neighbours(sections: List[Section], current: Optional[Page]):
    """The page before and after this one, in the nav's order."""
    order = order_of(sections)
    urls = [p.url for p in order]
    if current is None or current.url not in urls:
        return None, None
    i = urls.index(current.url)
    return (order[i - 1] if i > 0 else None), (order[i + 1] if i + 1 < len(order) else None)


def head_links(sections: List[Section], current: Optional[Page]) -> str:
    """`<link rel=prev/next>`, which docs.js follows on `[` and `]`."""
    prev, nxt = neighbours(sections, current)
    links = []
    if prev is not None:
        links.append(f'<link rel="prev" href="{esc(prev.url)}">')
    if nxt is not None:
        links.append(f'<link rel="next" href="{esc(nxt.url)}">')
    return "\n".join(links) + ("\n" if links else "")


def page_foot(sections: List[Section], page: Page) -> str:
    prev, nxt = neighbours(sections, page)
    parts = ['<footer class="doc-foot">']
    if prev is not None or nxt is not None:
        parts.append('<nav class="pager" aria-label="Previous and next page">')
        if prev is not None:
            parts.append(
                f'<a class="prev" href="{esc(prev.url)}" rel="prev"><span class="label">Previous</span>{esc(plain(prev.label))}</a>'
            )
        if nxt is not None:
            parts.append(
                f'<a class="next" href="{esc(nxt.url)}" rel="next"><span class="label">Next</span>{esc(plain(nxt.label))}</a>'
            )
        parts.append("</nav>")
    edit = page.edit or page.repo_path
    if edit:
        own = edit.startswith("docs/") and edit.endswith(".md")
        what = "Edit this page on GitHub" if own else "Edit the source on GitHub"
        # A folder (`apis/ui/`) has no edit view: GitHub shows its tree.
        how = "tree" if edit.endswith("/") else "edit"
        parts.append(
            f'<p class="edit"><a href="{GITHUB}/{how}/staging/{esc(edit)}">{what}</a>'
            f' <span class="label">{esc(edit)}</span></p>'
        )
    parts.append("</footer>")
    return "".join(parts)


def document(
    title: str,
    sections: List[Section],
    current: Optional[Page],
    article: str,
    description: str = "",
    framed: bool = False,
) -> str:
    """A docs page. A `framed` page (one with screenshots) has no contents
    column: its frames take that room, and its contents fold above the text
    at every width (docs.css), so no frame passes over them."""
    desc = esc(plain(description) or "H7's documentation: install, use, configure and extend H7.")
    here = "install" if current is not None and current.url == "/docs/guide/install" else "docs"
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
<link rel="apple-touch-icon" href="/img/apple-touch-icon.png">
<link rel="stylesheet" href="{chrome.asset('/style.css')}">
<link rel="stylesheet" href="{chrome.asset('/docs.css')}">
{head_links(sections, current)}<script src="{chrome.asset('/docs.js')}" defer></script>
</head>
<body class="docs">
{chrome.header(here)}
<div class="docs-layout{' framed' if framed else ''}">
<main id="content" class="docs-main">
<p class="jump"><a href="#docs-nav">All docs pages and search</a></p>
<article class="doc">
{article}
</article>
</main>
{nav(sections, current)}
{"" if framed else toc(current)}
</div>
{chrome.footer()}
</body>
</html>
"""


def render_page(
    page: Page,
    section: Section,
    sections: List[Section],
    by_source: Dict[Path, Page],
    version: str,
    assets: Optional[Dict[str, Path]] = None,
) -> str:
    body = page_body(page, by_source, assets)
    head = f'<header class="doc-head"><p class="label">{esc(section.title)}</p><h1>{markdown.inline(page.title)}</h1>'
    if page.description:
        head += f'<p class="lede">{markdown.inline(page.description)}</p>'
    head += "</header>"
    article = "\n".join([head, toc_inline(page), f'<div class="prose">{body}</div>', page_foot(sections, page)])
    framed = '<figure class="shot"' in body
    return document(f"{plain(page.title)} · H7 docs", sections, page, article, page.description, framed)


def render_index(sections: List[Section], version: str) -> str:
    parts = [
        '<header class="doc-head">',
        f'<p class="label">H7 docs · v{esc(version)}</p>',
        "<h1>Documentation</h1>",
        '<p class="lede">How to install H7, use it day to day, configure it, and write plugins for it. '
        "H7 is a full-screen terminal app for Claude Code: it runs the real <code>claude</code> CLI underneath.</p>",
        "</header>",
        '<div class="start"><p>New here? <a href="/docs/guide/install">Install H7</a>, then '
        '<a href="/docs/guide/first-thread">start your first thread</a>.</p></div>',
    ]
    for section in sections:
        parts.append(f'<section class="index-sec" aria-labelledby="{esc(section.key)}">')
        parts.append(f'<h2 id="{esc(section.key)}">{esc(section.title)}</h2>')
        if section.key in INTROS:
            parts.append(f'<p class="muted">{esc(INTROS[section.key])}</p>')
        pages = section.pages
        if section.key == "plugins":
            count = len(pages) - 1
            pages = pages[:1]
        parts.append('<ul class="pages">')
        for page in pages:
            blurb = page.description
            if section.key == "plugins":
                blurb = f"All {count} plugins in the registry. H7's own are marked default."
            text = f"<span>{markdown.inline(blurb)}</span>" if blurb else ""
            parts.append(f'<li><a href="{esc(page.url)}">{esc(plain(page.label))}</a>{text}</li>')
        parts.append("</ul></section>")
    return document("H7 docs", sections, None, "\n".join(parts))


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
                    "t": plain(page.label),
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
    by_source: Dict[Path, Page] = {}
    for section in sections:
        for page in section.pages:
            if page.source is not None:
                by_source[page.source.resolve()] = page
    written = []
    assets: Dict[str, Path] = {}
    out.mkdir(parents=True, exist_ok=True)
    for section in sections:
        for page in section.pages:
            # A page's file follows its URL (Vercel's clean URLs): an index
            # is its folder's index.html.
            folder = out / page.section
            folder.mkdir(parents=True, exist_ok=True)
            path = folder / f"{page.slug}.html"
            _write(path, render_page(page, section, sections, by_source, version, assets))
            written.append(path)
    for rel, source in sorted(assets.items()):
        target = out / "images" / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
    index = out / "index.html"
    _write(index, render_index(sections, version))
    written.insert(0, index)
    search = out / "search.json"
    _write(search, json.dumps(search_index(sections), ensure_ascii=False, separators=(",", ":")))
    written.append(search)
    return written
