"""What the docs site holds: sections of pages, read from the repo.
Standard library only (Python 3.9).

A guide page is `docs/guide/<slug>.md` and starts with front matter:

    ---
    title: Install
    order: 1
    ---

`title` is required; `order` (an integer) sorts the pages, then the slug
does. `description` is optional. Any other key is an error, so a typo is
caught at build time.

`docs/plugins/*.md` are plain Markdown with no front matter (they are read
on GitHub too): the first `# ` heading is the title. `REFERENCE_PAGES` says
which of them the site shows, each with its place and its line on the
overview; authoring.py adds them to "Writing plugins". The others are about
plugin API v1, which H7 0.5 does not load: they stay in the repo for the
code and tests that read them, and are not on the site.
"""

import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional, Tuple

KNOWN_KEYS = ("title", "order", "description")


class DocsError(Exception):
    """A problem in a source file, with its path and line."""

    def __init__(self, path: Path, line: int, message: str):
        super().__init__(f"{path}:{line}: {message}")
        self.path = path
        self.line = line


@dataclass
class Page:
    section: str  # "guide", or "plugins/api": the URL's folder under /docs
    slug: str  # "install"
    title: str
    order: int
    body: str  # Markdown, or HTML when `html` is set
    source: Optional[Path] = None
    description: str = ""
    html: bool = False
    #: The source, relative to the repo root, for the "edit this page" link.
    repo_path: str = ""
    #: The nav's label, when it is shorter than the title.
    nav_title: str = ""
    #: The file to edit on GitHub, relative to the repo (`docs/guide/x.md`).
    edit: str = ""
    #: The deepest heading level in the page's contents (2 or 3).
    toc_depth: int = 3
    #: Filled in by the renderer: the headings, for the page's table of contents.
    headings: List = field(default_factory=list)

    @property
    def label(self) -> str:
        return self.nav_title or self.title

    @property
    def url(self) -> str:
        if self.slug == "index":
            return f"/docs/{self.section}"
        return f"/docs/{self.section}/{self.slug}"


@dataclass
class Section:
    key: str  # "guide"
    title: str  # "Guide"
    pages: List[Page]


def parse_front_matter(path: Path, text: str) -> Tuple[Dict[str, str], str, int]:
    """The front matter, the body, and the line the body starts on."""
    lines = text.replace("\r\n", "\n").split("\n")
    if not lines or lines[0].strip() != "---":
        raise DocsError(path, 1, "a page starts with front matter: a `---` line, `title: ...`, then `---`")
    meta: Dict[str, str] = {}
    for n, line in enumerate(lines[1:], start=2):
        if line.strip() == "---":
            return meta, "\n".join(lines[n:]), n + 1
        if not line.strip():
            continue
        m = re.match(r"^([a-z_]+):\s*(.*?)\s*$", line)
        if not m:
            raise DocsError(path, n, f"front matter lines are `key: value`, not {line!r}")
        key, value = m.group(1), m.group(2)
        if key not in KNOWN_KEYS:
            raise DocsError(path, n, f"unknown front matter key {key!r} (known: {', '.join(KNOWN_KEYS)})")
        if key in meta:
            raise DocsError(path, n, f"{key!r} is given twice")
        meta[key] = value.strip("\"'")
    raise DocsError(path, 1, "the front matter has no closing `---`")


def load_page(path: Path, section: str, repo_path: str = "") -> Page:
    text = path.read_text(encoding="utf-8")
    meta, body, _ = parse_front_matter(path, text)
    if not meta.get("title"):
        raise DocsError(path, 1, "the front matter needs a `title`")
    order = meta.get("order", "1000")
    if not re.fullmatch(r"-?\d+", order):
        raise DocsError(path, 1, f"`order` is a whole number, not {order!r}")
    slug = path.stem
    if not re.fullmatch(r"[a-z0-9][a-z0-9-]*", slug):
        raise DocsError(path, 1, f"a page's file name is lower case letters, digits and `-`, not {slug!r}")
    return Page(
        section=section,
        slug=slug,
        title=meta["title"],
        order=int(order),
        body=body,
        source=path,
        description=meta.get("description", ""),
        repo_path=repo_path,
        edit=repo_path,
    )


def load_folder(root: Path, folder: str, section: str) -> List[Page]:
    """Every `<root>/<folder>/*.md` page, at `/docs/<section>/<slug>`, by
    order then slug."""
    pages = [load_page(p, section, f"{folder}/{p.name}") for p in sorted((root / folder).glob("*.md"))]
    pages.sort(key=lambda p: (p.order, p.slug))
    return pages


def check_unique_urls(sections: List[Section]) -> None:
    """Two pages at one URL would overwrite each other's file."""
    seen: Dict[str, Page] = {}
    for section in sections:
        for page in section.pages:
            other = seen.get(page.url)
            if other is not None:
                where = page.source or other.source or Path(page.url)
                names = " and ".join(sorted({other.title, page.title}))
                raise DocsError(where, 1, f"{names} are both at {page.url}: rename one")
            seen[page.url] = page


def load_guide(root: Path) -> Section:
    return Section("guide", "Guide", load_folder(root, "docs/guide", "guide"))


#: docs/plugins/<file>.md on the site, at /docs/plugins/<file>:
#: (nav label, order, description). The guides' orders are below 500.
REFERENCE_PAGES = {
    "manifest": (
        "Manifest",
        510,
        "Every key: the services a plugin asks for, what loads it, its settings, errors and stores.",
    ),
    "core-and-plugins": (
        "Core and plugins",
        520,
        "What stays in core, what is a plugin, and what the approval gate guarantees.",
    ),
}


def load_reference_page(path: Path) -> Page:
    lines = path.read_text(encoding="utf-8").replace("\r\n", "\n").split("\n")
    if not lines[0].startswith("# "):
        raise DocsError(path, 1, "a page in docs/plugins starts with a `# Title` line")
    label, order, description = REFERENCE_PAGES[path.stem]
    return Page(
        section="plugins",
        slug=path.stem,
        title=lines[0][2:].strip(),
        order=order,
        body="\n".join(lines[1:]),
        source=path,
        description=description,
        nav_title=label,
        edit=f"docs/plugins/{path.name}",
    )


def load_reference_pages(root: Path) -> List[Page]:
    """The `REFERENCE_PAGES` that are in the repo, in order."""
    paths = [root / "docs" / "plugins" / f"{name}.md" for name in REFERENCE_PAGES]
    return sorted((load_reference_page(p) for p in paths if p.is_file()), key=lambda p: p.order)


def workspace_version(root: Path) -> str:
    """`[workspace.package] version` from the root Cargo.toml (no tomllib
    on Python 3.9)."""
    text = (root / "Cargo.toml").read_text(encoding="utf-8")
    m = re.search(r"^\[workspace\.package\]\s*$(.*?)(?=^\[|\Z)", text, re.M | re.S)
    if m:
        v = re.search(r'^version\s*=\s*"([^"]+)"', m.group(1), re.M)
        if v:
            return v.group(1)
    return "dev"
