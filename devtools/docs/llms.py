#!/usr/bin/env python3
"""Writes llms.txt at the docs root, h7.adam.lol/docs/llms.txt (plugin API
v3 spec 16.4): every plugin page, the guides, the manifest and the API
reference, as a link to its plain text. A person can give it to their agent and ask it to
write a plugin. Python 3.9 or newer, standard library only.

    python3 devtools/docs/llms.py [--out site/docs] [--root REPO]

Each page under /docs/plugins and /docs/api gets a plain text copy next
to its HTML:
`<out>/plugins/api/ui.md` beside `ui.html`. A Markdown page's copy is its
title and its source. An HTML page (an index, the components gallery)
loses its tags. llms.txt follows llmstxt.org: a `#` title, a `>` summary,
then a `##` list per docs section. build.py calls write() after it writes
the pages.
"""

import argparse
import html
import re
import sys
from pathlib import Path
from typing import List, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))

from h7docs.model import Page, Section  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
#: Where the site is served. llms.txt links by full URL, as agents read it
#: on its own.
SITE = "https://h7.adam.lol"
#: The pages llms.txt lists, in this order: every page whose URL starts
#: with one of them. /docs/api holds the manifest page (docs/plugins/*.md),
#: whose section has the reference's title, so it is listed under its own.
PLUGINS = ("/docs/plugins", "/docs/api")
TITLES = {"/docs/api": "Manifest and contract"}
#: Left out: the older API's reference (docs/plugins/api.md), from a types
#: file that is gone. An agent would write that API instead of this one.
SKIP = ("/docs/api/reference",)
NAME = "llms.txt"


def under(page: Page, prefix: str) -> bool:
    return page.url == prefix or page.url.startswith(prefix + "/")


def plugin_pages(sections: List[Section]) -> List[Tuple[str, Page]]:
    """Every plugin page with the heading llms.txt lists it under, in the
    site's order within each of PLUGINS."""
    return [
        (TITLES.get(prefix, section.title), page)
        for prefix in PLUGINS
        for section in sections
        for page in section.pages
        if under(page, prefix) and page.url not in SKIP
    ]


def text_path(page: Page) -> str:
    """Its plain text copy, from the docs root: `plugins/api/ui.md`."""
    return f"{page.section}/{page.slug}.md"


def _link(m: "re.Match") -> str:
    href = m.group(1)
    return f"[{m.group(2)}]({SITE + href if href.startswith('/') else href})"


def untag(body: str) -> str:
    """An HTML body as text: a line per block, a heading as `## `, a link
    as Markdown, no other tags."""
    text = re.sub(r"</a>\s*<span>", "</a>: ", body)
    text = re.sub(r'<a [^>]*?href="([^"]*)"[^>]*>(.*?)</a>', _link, text, flags=re.S)
    text = re.sub(r"<br\s*/?>|</(p|li|h[1-6]|pre|ul|ol|tr)>", "\n", text)
    text = re.sub(r"<h([1-6])[^>]*>", lambda m: "\n" + "#" * int(m.group(1)) + " ", text)
    text = re.sub(r"<li[^>]*>", "- ", text)
    text = re.sub(r"</t[dh]>", " ", text)
    text = html.unescape(re.sub(r"<[^>]+>", "", text))
    lines = [line.rstrip() for line in text.split("\n")]
    return re.sub(r"\n{3,}", "\n\n", "\n".join(lines)).strip() + "\n"


def plain_text(page: Page) -> str:
    """A page as plain text: its title, then its body."""
    body = untag(page.body) if page.html else page.body.strip() + "\n"
    return f"# {page.title}\n\n{body}"


def first_sentence(page: Page) -> str:
    """Its description, else the first sentence of its first paragraph."""
    if page.description:
        return " ".join(page.description.split())
    body = untag(page.body) if page.html else page.body
    for para in re.split(r"\n\s*\n", body):
        para = " ".join(para.split())
        if not para or para[0] in "#|<`>-":
            continue
        cut = para.find(". ")
        return para[: cut + 1] if cut >= 0 else para
    return ""


def llms_txt(sections: List[Section], version: str) -> str:
    out = [
        "# H7 plugins",
        "",
        "> H7 plugins are Luau. Each one declares the services it uses in plugin.toml and gets them with "
        f"h7:GetService. These are the plugin guides, the manifest and the plugin API reference of H7 {version}, "
        "each page as plain text (Markdown).",
        "",
    ]
    current = None
    for heading, page in plugin_pages(sections):
        if heading != current:
            if current is not None:
                out.append("")
            out += [f"## {heading}", ""]
            current = heading
        line = f"- [{page.title}]({SITE}/docs/{text_path(page)})"
        about = first_sentence(page)
        out.append(f"{line}: {about}" if about else line)
    return "\n".join(out) + "\n"


def _write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    # Path.write_text has no `newline` before Python 3.10.
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def write(out: Path, sections: List[Section], version: str) -> List[Path]:
    """Writes each plugin page's plain text and llms.txt under `out`, and
    returns the files written."""
    written = []
    for _, page in plugin_pages(sections):
        path = out / text_path(page)
        _write(path, plain_text(page))
        written.append(path)
    path = out / NAME
    _write(path, llms_txt(sections, version))
    written.append(path)
    return written


def main(argv=None) -> int:
    import build
    from h7docs import model

    parser = argparse.ArgumentParser(description="Write llms.txt for h7.adam.lol/docs")
    parser.add_argument("--out", default=None, help="output folder (default: <root>/site/docs)")
    parser.add_argument("--root", default=str(ROOT), help="the h7 repo")
    args = parser.parse_args(argv)
    root = Path(args.root)
    out = Path(args.out) if args.out else root / "site" / "docs"
    try:
        found = build.sections(root)
    except model.DocsError as e:
        print(f"llms: {e}", file=sys.stderr)
        return 1
    written = write(out, found, model.workspace_version(root))
    print(f"llms: wrote {out / NAME} and {len(written) - 1} plain text pages")
    return 0


if __name__ == "__main__":
    sys.exit(main())
