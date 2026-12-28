"""Writing plugins, h7.adam.lol/docs/plugins (design section 13.6). Standard
library only (Python 3.9). One section of the site, in this order:

- **Guides:** `docs/plugins/guide/<slug>.md`, at `/docs/plugins/<slug>`,
  with the guide's front matter (`title`, `order`, `description`).
- **The components gallery:** `/docs/plugins/components`, a text render of
  each component, read from the TUI's gallery snapshot
  (`clients/tui/test/snapshots/view_gallery.txt`, which
  `clients/tui/test/view_gallery.test.ts` keeps current). The page shows
  the snapshot's `# Without colour` part: the coloured part's text drops
  the marks a client without colour draws (Badge's `[dev]`, a button's
  `[Save]`, the cursor and the selected tab).
- **The manifest, and core and plugins:** `docs/plugins/<file>.md`, at
  `/docs/plugins/<file>` (model.REFERENCE_PAGES).
- **The API reference:** `docs/plugins/api/<service>.md`, which apigen writes
  from `apis/`, at `/docs/plugins/api/<service>`. A page's title is its
  front matter `title` or else its first `# ` line, after apigen's leading
  `<!-- @generated ... -->` comment, which is dropped. apigen's `index.md`
  is its index page; without one a list of the pages is. The order is
  `apis/apis.toml`'s `[sets]`, then the file name. Without that folder
  there are no reference pages.
"""

import html
import re
from pathlib import Path
from typing import List, Optional, Tuple

from .model import REFERENCE_PAGES, Page, Section, load_folder, load_page, load_reference_pages

GALLERY_SNAPSHOT = "clients/tui/test/snapshots/view_gallery.txt"
GUIDE_FOLDER = "docs/plugins/guide"
API_FOLDER = "docs/plugins/api"
#: The /docs/plugins pages that are not guides. 0.4 put a page per plugin
#: at /docs/plugins/<name>, so a plugin still cannot take these names or a
#: guide's (an old link must never land on the wrong page): see
#: reserved_names.
PAGE_NAMES = ("index", "api", "components", "directory") + tuple(REFERENCE_PAGES)


def reserved_names(root: Path) -> List[str]:
    """The names a registry plugin cannot take: every /docs/plugins page
    that is not a plugin's. The one list; the publish gates
    (devtools/registry/gates.py) read it."""
    guides = {p.stem for p in (root / GUIDE_FOLDER).glob("*.md")}
    return sorted(set(PAGE_NAMES) | guides)


def esc(text: str) -> str:
    return html.escape(text, quote=True)


def slugify(name: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-")


def parse_gallery(text: str) -> List[Tuple[str, str]]:
    """[(component, its render)] from the snapshot's `# Without colour`
    part, or its first `# ` part when there is none."""
    tops: List[Tuple[str, List[Tuple[str, List[str]]]]] = []
    for line in text.replace("\r\n", "\n").split("\n"):
        if line.startswith("# "):
            tops.append((line[2:].strip(), []))
        elif not tops:
            continue
        elif line.startswith("## "):
            tops[-1][1].append((line[3:].strip(), []))
        elif tops[-1][1]:
            tops[-1][1][-1][1].append(line)
    if not tops:
        return []
    plain = [parts for title, parts in tops if title.lower() == "without colour"]
    parts = plain[0] if plain else tops[0][1]
    out = []
    for name, lines in parts:
        while lines and not lines[-1].strip():
            lines.pop()
        out.append((name, "\n".join(lines)))
    return out


def gallery_page(root: Path) -> Optional[Page]:
    path = root / GALLERY_SNAPSHOT
    if not path.is_file():
        return None
    text = path.read_text(encoding="utf-8")
    parts = parse_gallery(text)
    width = re.search(r"^# .*?(\d+) columns", text, re.M)
    at = f" at {width.group(1)} columns" if width else ""
    body = [
        f"<p>Every component of the UI service, drawn by the TUI as text{at}. "
        "Colours are left out here: a client without colour draws by role. "
        "Each component's props are in <code>View.d.luau</code>, in the author bundle.</p>"
    ]
    for name, render in parts:
        body.append(f'<h2 id="{slugify(name)}">{esc(name)}</h2>')
        body.append(f'<pre class="render"><code>{esc(render)}</code></pre>')
    return Page(
        section="plugins",
        slug="components",
        title="Components gallery",
        order=500,
        body="\n".join(body),
        description="A text render of every UI component.",
        html=True,
        repo_path="clients/tui/test/view_gallery.test.ts",
    )


def service_order(root: Path) -> List[str]:
    """The services in `apis/apis.toml`'s `[sets]`, lower-cased, in order
    (no tomllib on Python 3.9: its `name = ["A", "B"]` lines are enough)."""
    path = root / "apis" / "apis.toml"
    if not path.is_file():
        return []
    names: List[str] = []
    in_sets = False
    for line in path.read_text(encoding="utf-8").splitlines():
        stripped = line.split("#", 1)[0].strip()
        if stripped.startswith("["):
            in_sets = stripped == "[sets]"
            continue
        if in_sets and "=" in stripped:
            names += [n.lower() for n in re.findall(r'"([^"]+)"', stripped.split("=", 1)[1])]
    return names


_LEADING_COMMENT = re.compile(r"\s*<!--.*?-->[ \t]*\n?", re.S)


_GENERATED_FROM = re.compile(r"<!--\s*@generated\b(?:.*?\sfrom\s+(\S+?)\.?\s)?")


def reference_page(path: Path, rel: str) -> Page:
    """A reference page at `rel` in the repo. When apigen wrote it, its
    "edit this page" link opens the source its header names
    (`from apis/ui/.`), or there is no link: it is not edited by hand."""
    text = path.read_text(encoding="utf-8").replace("\r\n", "\n")
    if text.lstrip().startswith("---"):
        return load_page(path, "plugins/api", rel)
    generated = _GENERATED_FROM.match(text.lstrip())
    if generated:
        rel = generated.group(1) or ""
    while True:
        m = _LEADING_COMMENT.match(text)
        if not m:
            break
        text = text[m.end() :]
    title = path.stem
    lines = text.split("\n")
    for i, line in enumerate(lines):
        if line.startswith("# "):
            title = line[2:].strip()
            del lines[i]
            break
        if line.strip():
            break
    return Page(section="plugins/api", slug=path.stem, title=title, order=1000, body="\n".join(lines), source=path, repo_path=rel)


def load_reference(root: Path) -> List[Page]:
    """The API reference: its index, then a page per service."""
    folder = root / API_FOLDER
    files = sorted(folder.glob("*.md")) if folder.is_dir() else []
    if not files:
        return []
    order = service_order(root)
    pages = [reference_page(p, f"{API_FOLDER}/{p.name}") for p in files if p.stem != "index"]
    rank = {name: i for i, name in enumerate(order)}
    pages.sort(key=lambda p: (rank.get(p.slug, len(rank)), p.order, p.slug))
    generated = folder / "index.md"
    if generated.is_file():
        index = reference_page(generated, f"{API_FOLDER}/index.md")
        index.order = 0
        index.description = index.description or "The reference, generated from apis/."
        index.nav_title = "API reference"
        return [index] + pages
    rows = "".join(
        f'<li><a href="{esc(p.url)}">{esc(p.title)}</a>' + (f" <span>{esc(p.description)}</span>" if p.description else "") + "</li>"
        for p in pages
    )
    index = Page(
        section="plugins/api",
        slug="index",
        title="Plugin API reference",
        order=0,
        body=(
            "<p>One page per service: its methods, signals, values, scopes and the version each arrived in. "
            "A plugin gets a service with <code>h7:GetService(\"Name\")</code> and declares it in "
            "<code>plugin.toml</code>'s <code>[services]</code>.</p>"
            f'<ul class="pages">{rows}</ul>'
        ),
        description="The reference, generated from apis/.",
        nav_title="API reference",
        html=True,
    )
    return [index] + pages


def load_authoring(root: Path) -> Section:
    guides = load_folder(root, GUIDE_FOLDER, "plugins")
    gallery = gallery_page(root)
    reference = load_reference(root)
    pages = guides + ([gallery] if gallery else []) + load_reference_pages(root)
    items = "".join(
        f'<li><a href="{esc(p.url)}">{esc(p.title)}</a>' + (f" <span>{esc(p.description)}</span>" if p.description else "") + "</li>"
        for p in pages
    )
    more = ['<a href="/docs/plugins/api">the API reference</a>'] if reference else []
    more.append('<a href="/docs/plugins/directory">the plugin directory</a>')
    # By its full URL: the site build may leave the library out (plugins.py).
    library = '<a href="https://h7.adam.lol/plugins">the plugin library</a>'
    index = Page(
        section="plugins",
        slug="index",
        title="Writing plugins",
        order=0,
        body=(
            "<p>H7 plugins are Luau. Each one asks for the services it uses, and H7 shows that list before you "
            "install it. Start with the first guide: it builds a working plugin with a test in a few minutes.</p>"
            f'<ul class="pages">{items}</ul>'
            f"<p>Find plugins to install in {library}. See also {' and '.join(more)}.</p>"
        ),
        description="Build, test and publish a plugin for H7.",
        html=True,
    )
    return Section("plugins", "Writing plugins", [index] + pages + reference)
