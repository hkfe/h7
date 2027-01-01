"""The changelog page, h7.adam.lol/changelog, from CHANGELOG.md. Standard
library only (Python 3.9).

CHANGELOG.md keeps one `## [V] - YYYY-MM-DD` section per release, newest
first. A section holds a `**Overall:**` paragraph (what the release means
for users), then one `### D Month YYYY` heading per day, each with its
entries: a list item with a bold one-line summary, a sentence or two, and
optional `Technical:`, `Upgrading:` and `Done by:` lines. Other `###`
headings (`### Upgrading`) follow the days.

Sections in the older format have no Overall and no days: their `###`
headings are kinds of change (`### Added`, `### Fixed`). Their entries are
shown under the release date, grouped by kind.

The page shows released versions only: `[Unreleased]`, and any section
without a date, is left out. Each version has an anchor (`#v0-6-3`), each
day one under it (`#v0-6-3-2026-12-31`), and a link to its GitHub release.
`write_site` also writes an Atom feed of the newest releases
(`feed.xml`), the page's stylesheet and its small script.
"""

import datetime as dt
import hashlib
import html
import re
from pathlib import Path
from string import Template
from typing import List, NamedTuple, Optional, Tuple

from . import markdown

HERE = Path(__file__).resolve().parent
GITHUB = "https://github.com/hkfe/h7"
SITE_URL = "https://h7.adam.lol"
PAGE = "/changelog"
FEED_SIZE = 20

MONTHS = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
]

RELEASE = re.compile(r"^## \[([^\]]+)\](?:\s*-\s*(\d{4}-\d{2}-\d{2}))?\s*$")
DAY = re.compile(r"^### (\d{1,2}) (" + "|".join(MONTHS) + r") (\d{4})\s*$")
HEADING = re.compile(r"^### (.+?)\s*$")
FIELD = re.compile(r"^(Technical|Upgrading|Done by):\s*(.*)$")
OVERALL = re.compile(r"^\*\*Overall:?\*\*:?\s*")
HANDLE = re.compile(r"@([A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?(?:\[bot\])?)")


class ChangelogError(Exception):
    pass


class Entry(NamedTuple):
    """One list item. `text` is its Markdown without the field lines."""

    text: str
    technical: str = ""
    upgrading: str = ""
    done_by: str = ""


class Para(NamedTuple):
    """A paragraph between entries (older sections have a few)."""

    text: str


class Part(NamedTuple):
    """Entries under one label (a kind of change, in older sections), or
    none (`label` "")."""

    label: str
    blocks: List[object]


class Day(NamedTuple):
    date: Optional[dt.date]
    title: str
    parts: List[Part]


class Release(NamedTuple):
    version: str
    date: dt.date
    overall: str  # Markdown, "" if none
    intro: List[str]  # other paragraphs before the first heading
    days: List[Day]
    dated: bool  # True if the section has day headings (the new format)


# ---------- Reading CHANGELOG.md ----------


def _date(text: str) -> dt.date:
    try:
        return dt.date.fromisoformat(text)
    except ValueError as e:
        raise ChangelogError(f"not a date: {text}") from e


def _blocks(lines: List[str]) -> List[object]:
    """List items and paragraphs, from a run of Markdown lines."""
    out: List[object] = []
    item: Optional[List[str]] = None
    para: List[str] = []

    def flush_item() -> None:
        nonlocal item
        if item is not None:
            out.append(_entry(item))
            item = None

    def flush_para() -> None:
        if para:
            out.append(Para(" ".join(s.strip() for s in para)))
            para.clear()

    for line in lines:
        if re.match(r"^[-*] ", line):
            flush_item()
            flush_para()
            item = [line[2:].strip()]
        elif not line.strip():
            flush_para()
            # A blank line inside an item ends it only if the next line is
            # not indented; the indented check below handles the rest.
        elif item is not None and line[:1] in (" ", "\t"):
            item.append(line.strip())
        else:
            flush_item()
            para.append(line)
    flush_item()
    flush_para()
    return out


def _entry(lines: List[str]) -> Entry:
    text: List[str] = []
    fields = {"Technical": [], "Upgrading": [], "Done by": []}
    current: Optional[List[str]] = None
    for line in lines:
        m = FIELD.match(line)
        if m:
            current = fields[m.group(1)]
            current.append(m.group(2))
        elif current is not None:
            current.append(line)
        else:
            text.append(line)
    join = lambda xs: " ".join(x for x in xs if x).strip()  # noqa: E731
    return Entry(join(text), join(fields["Technical"]), join(fields["Upgrading"]), join(fields["Done by"]))


def parse(text: str) -> List[Release]:
    """The released versions of a CHANGELOG.md, newest first."""
    sections: List[Tuple[str, Optional[str], List[str]]] = []
    for line in text.replace("\r\n", "\n").split("\n"):
        m = RELEASE.match(line)
        if m:
            sections.append((m.group(1).strip(), m.group(2), []))
        elif line.startswith("## "):
            sections.append(("", None, []))  # not a release: skipped
        elif sections:
            sections[-1][2].append(line)
    releases = []
    for version, date, body in sections:
        if not version or not date or version.lower() == "unreleased":
            continue
        releases.append(_release(version, _date(date), body))
    releases.sort(key=lambda r: r.date, reverse=True)  # stable: file order on a tie
    return releases


def _release(version: str, date: dt.date, body: List[str]) -> Release:
    # Split into (heading or None, lines).
    chunks: List[Tuple[Optional[str], List[str]]] = [(None, [])]
    for line in body:
        m = HEADING.match(line)
        if m and not line.startswith("####"):
            chunks.append((m.group(1), []))
        else:
            chunks[-1][1].append(line)
    overall = ""
    intro: List[str] = []
    lead: List[object] = []  # entries before any heading
    for block in _blocks(chunks[0][1]):
        if isinstance(block, Entry):
            lead.append(block)
        elif OVERALL.match(block.text) and not overall:
            overall = OVERALL.sub("", block.text)
        else:
            intro.append(block.text)
    days: List[Day] = []
    rest: List[Part] = [Part("", lead)] if lead else []
    for heading, lines in chunks[1:]:
        m = DAY.match(f"### {heading}") if heading else None
        if m:
            day = dt.date(int(m.group(3)), MONTHS.index(m.group(2)) + 1, int(m.group(1)))
            days.append(Day(day, heading, [Part("", _blocks(lines))]))
        else:
            blocks = _blocks(lines)
            if blocks:
                rest.append(Part(heading or "", blocks))
    dated = bool(days)
    days.sort(key=lambda d: d.date, reverse=True)
    if not dated:
        # The older format: everything under the release date.
        if rest:
            days = [Day(date, long_date(date), rest)]
    elif rest:
        days.append(Day(None, "", rest))
    return Release(version, date, overall, intro, days, dated)


# ---------- Rendering ----------


def long_date(d: dt.date) -> str:
    return f"{d.day} {MONTHS[d.month - 1]} {d.year}"


def short_date(d: dt.date) -> str:
    return f"{d.day} {MONTHS[d.month - 1][:3]}"


def anchor(version: str) -> str:
    """`0.6.3` -> `v0-6-3`."""
    return "v" + re.sub(r"[^a-z0-9]+", "-", version.lower()).strip("-")


def day_anchor(release: Release, day: Day) -> str:
    if day.date is None:
        return anchor(release.version) + "-more"
    return f"{anchor(release.version)}-{day.date.isoformat()}"


def release_url(version: str) -> str:
    return f"{GITHUB}/releases/tag/v{version}"


def link(url: str) -> str:
    """A link in CHANGELOG.md: a relative one is to a file in the repo."""
    if re.match(r"^(https?:|mailto:|#|/)", url):
        return url
    return f"{GITHUB}/blob/staging/{url}"


def credit(text: str) -> str:
    """A `Done by:` line, escaped, with every @handle linked to GitHub."""
    out = []
    last = 0
    for m in HANDLE.finditer(text):
        out.append(html.escape(text[last : m.start()]))
        login = m.group(1)
        out.append(f'<a href="https://github.com/{html.escape(login, quote=True)}">@{html.escape(login)}</a>')
        last = m.end()
    out.append(html.escape(text[last:]))
    return "".join(out)


def _inline(text: str) -> str:
    return markdown.inline(text, link)


def entry_html(entry: Entry) -> str:
    out = [f'<li class="cl-entry"><p class="cl-what">{_inline(entry.text)}</p>']
    if entry.technical:
        out.append(f'<p class="cl-meta"><span class="cl-tag">Technical</span> {_inline(entry.technical)}</p>')
    if entry.upgrading:
        out.append(f'<p class="cl-meta cl-up"><span class="cl-tag">Upgrading</span> {_inline(entry.upgrading)}</p>')
    if entry.done_by:
        out.append(f'<p class="cl-by">Done by {credit(entry.done_by)}</p>')
    out.append("</li>")
    return "".join(out)


def blocks_html(blocks: List[object]) -> str:
    out: List[str] = []
    items: List[str] = []
    for block in blocks:
        if isinstance(block, Entry):
            items.append(entry_html(block))
            continue
        if items:
            out.append('<ul class="cl-entries">' + "".join(items) + "</ul>")
            items = []
        out.append(f"<p>{_inline(block.text)}</p>")
    if items:
        out.append('<ul class="cl-entries">' + "".join(items) + "</ul>")
    return "\n".join(out)


def count(day: Day) -> int:
    return sum(1 for part in day.parts for b in part.blocks if isinstance(b, Entry))


def day_title(day: Day) -> str:
    """The heading of a day; of the headings after the days, their name if
    there is one ("Upgrading"), else "Also in this release"."""
    if day.date is not None:
        return long_date(day.date)
    if len(day.parts) == 1 and day.parts[0].label:
        return day.parts[0].label
    return "Also in this release"


def part_anchor(release: Release, day: Day, part: Part) -> str:
    return f"{day_anchor(release, day)}-{markdown.slugify(part.label)}"


def day_html(release: Release, day: Day) -> str:
    aid = day_anchor(release, day)
    title = html.escape(day_title(day))
    if day.date is not None:
        title = f'<time datetime="{day.date.isoformat()}">{title}</time>'
    one = day.date is None and len(day.parts) == 1
    out = [f'<section class="cl-day" id="{aid}" aria-labelledby="{aid}-h">',
           f'<h3 class="rl-kind" id="{aid}-h"><a href="#{aid}">{title}</a></h3>']
    for part in day.parts:
        if part.label and not one:
            out.append(f'<h4 class="cl-part" id="{part_anchor(release, day, part)}">{html.escape(part.label)}</h4>')
        out.append(blocks_html(part.blocks))
    out.append("</section>")
    return "\n".join(out)


def release_html(release: Release, latest: bool) -> str:
    aid = anchor(release.version)
    ver = html.escape(release.version)
    total = sum(count(d) for d in release.days)
    nav = []
    if release.dated:  # its days
        for day in release.days:
            label = short_date(day.date) if day.date is not None else day_title(day)
            nav.append(f'<li><a href="#{day_anchor(release, day)}">{html.escape(label)} <i>{count(day)}</i></a></li>')
    else:  # an older release: its kinds of change
        for day in release.days:
            for part in day.parts:
                if part.label:
                    n = sum(1 for b in part.blocks if isinstance(b, Entry))
                    nav.append(f'<li><a href="#{part_anchor(release, day, part)}">{html.escape(part.label)} <i>{n}</i></a></li>')
    when = [
        '<div class="rl-when">',
        f'<h2 class="rl-ver" id="{aid}-h"><a href="#{aid}"><span class="cl-sr">H7 </span>{ver}</a></h2>',
        f'<p class="rl-date">Released <time datetime="{release.date.isoformat()}">{html.escape(long_date(release.date))}</time></p>',
    ]
    if nav:
        what_is = "Days" if release.dated else "Kinds of change"
        when.append(f'<ul class="rl-kinds" aria-label="{what_is} in {ver}">' + "".join(nav) + "</ul>")
    when.append(f'<p class="cl-gh"><a href="{html.escape(release_url(release.version), quote=True)}">Release notes and downloads on GitHub</a></p>')
    when.append("</div>")
    what = ['<div class="rl-what">']
    if release.overall:
        what.append(f'<div class="cl-overall"><p class="cl-label">Overall</p><p>{_inline(release.overall)}</p></div>')
    for text in release.intro:
        what.append(f'<p class="cl-intro">{_inline(text)}</p>')
    days = "\n".join(day_html(release, d) for d in release.days)
    if days:
        body = f'<div class="prose rl-prose">\n{days}\n</div>'
        changes = f"{total} change{'s' if total != 1 else ''}"
        if release.dated:
            n = sum(1 for d in release.days if d.date is not None)
            changes += f" over {n} day{'s' if n != 1 else ''}"
        # The summary is a plain line with a Show/Hide toggle drawn by the
        # stylesheet: no "+"/"-" marker, which read as a Markdown bullet.
        what.append(
            f'<details class="cl-more"{" open" if latest else ""}><summary>'
            f'<span class="cl-sum">{changes}</span><span class="cl-toggle" aria-hidden="true"></span>'
            f"</summary>\n{body}\n</details>"
        )
    what.append("</div>")
    cls = "rl rl-latest" if latest else "rl"
    return f'<li class="{cls}" id="{aid}" aria-labelledby="{aid}-h">' + "\n".join(when + what) + "</li>"


def main_html(releases: List[Release]) -> str:
    if not releases:
        return '<p class="cl-none">No release yet.</p>'
    jump = "".join(f'<li><a href="#{anchor(r.version)}">{html.escape(r.version)}</a></li>' for r in releases)
    items = "\n".join(release_html(r, i == 0) for i, r in enumerate(releases))
    return (
        f'<nav class="rl-jump cl-jump" aria-label="Releases"><ul>{jump}</ul>'
        '<a class="cl-feed" href="/changelog/feed.xml">Atom feed</a></nav>\n'
        f'<ol class="rl-list">\n{items}\n</ol>'
    )


def page(releases: List[Release], assets: Optional[dict] = None) -> str:
    template = Template((HERE / "changelog.html").read_text(encoding="utf-8"))
    text = template.substitute(
        description="Every H7 release, newest first: what it means for you, then what changed each day.",
        lede="Every H7 release, newest first. Each starts with what it means for you, then what changed, day by day.",
        main=main_html(releases),
    )
    for url, version in (assets or {}).items():
        text = text.replace(f'"{url}"', f'"{url}?v={version}"')
    return text


def _text(markdown_text: str) -> str:
    """Markdown to plain text, for the feed's summaries."""
    return re.sub(r"\s+", " ", re.sub(r"\*\*|`|\[([^\]]*)\]\([^)]*\)", lambda m: m.group(1) or "", markdown_text)).strip()


def feed(releases: List[Release]) -> str:
    def stamp(d: dt.date) -> str:
        return f"{d.isoformat()}T00:00:00Z"

    updated = stamp(releases[0].date) if releases else "1970-01-01T00:00:00Z"
    out = [
        '<?xml version="1.0" encoding="utf-8"?>',
        '<feed xmlns="http://www.w3.org/2005/Atom">',
        "<title>H7 changelog</title>",
        f"<id>{SITE_URL}{PAGE}</id>",
        f'<link rel="alternate" type="text/html" href="{SITE_URL}{PAGE}"/>',
        f'<link rel="self" type="application/atom+xml" href="{SITE_URL}{PAGE}/feed.xml"/>',
        f"<updated>{updated}</updated>",
        "<author><name>H7</name></author>",
    ]
    for r in releases[:FEED_SIZE]:
        url = f"{SITE_URL}{PAGE}#{anchor(r.version)}"
        content = []
        if r.overall:
            content.append(f"<p>{_inline(r.overall)}</p>")
        content += [f"<p>{_inline(t)}</p>" for t in r.intro]
        content += [day_html(r, d) for d in r.days]
        out += [
            "<entry>",
            f"<title>H7 {html.escape(r.version)}</title>",
            f"<id>{url}</id>",
            f'<link rel="alternate" type="text/html" href="{url}"/>',
            f"<updated>{stamp(r.date)}</updated>",
        ]
        if r.overall:
            out.append(f"<summary>{html.escape(_text(r.overall))}</summary>")
        out += [f'<content type="html">{html.escape(chr(10).join(content))}</content>', "</entry>"]
    out.append("</feed>")
    return "\n".join(out) + "\n"


def _version(data: bytes) -> str:
    return hashlib.sha256(data.replace(b"\r\n", b"\n")).hexdigest()[:10]


def write_site(out: Path, changelog: str, site: Optional[Path] = None) -> List[Path]:
    """Writes index.html, feed.xml, changelog.css and changelog.js to `out`
    (site/changelog). `site` is the site's root: a stylesheet or script
    found there gets its `?v=` hash, as chrome.stamp does."""
    releases = parse(changelog)
    out.mkdir(parents=True, exist_ok=True)
    written = []
    assets = {}
    for name in ("changelog.css", "changelog.js"):
        data = (HERE / name).read_bytes()
        path = out / name
        path.write_bytes(data.replace(b"\r\n", b"\n"))
        written.append(path)
        assets[f"{PAGE}/{name}"] = _version(data)
    if site is not None:
        for url in ("/home.css", "/pages.css", "/h.js", "/next-site.js"):
            path = site / url.lstrip("/")
            if path.is_file():
                assets[url] = _version(path.read_bytes())
    for name, text in (("index.html", page(releases, assets)), ("feed.xml", feed(releases))):
        path = out / name
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(text)
        written.append(path)
    return written
