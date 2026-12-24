"""The plugin API reference page, /docs/api/reference, from
docs/plugins/api.md (generated from h7.d.luau). Standard library only
(Python 3.9).

api.md is one long list: `## h7` with every function and table as a
`### name` entry (a luau block, a description, "Since x.y."), then `## Types`.
On the site that is grouped and compact:

- one `h2` per namespace (`h7.fs`, `h7.store`...), whose table entry becomes
  the section's intro; the functions directly on `h7` come first, under `h7`;
- the types under `Types`, the events `h7.on` handlers get under `Events`;
- each entry a small heading, its signature as plain text (no box and no
  Copy button), and its description; a table type lists its fields.

The contents column lists the `h2`s only (Page.toc_depth). A file that is
not shaped like this is rendered as plain Markdown instead.
"""

import html
import re
from typing import Dict, List, Optional, Tuple

from . import markdown

Headings = List[Tuple[int, str, str]]

_SINCE = re.compile(r"^Since (\d+(?:\.\d+)*)\.$")
_FIELD = re.compile(r"^(\[?\w+\]?\??):\s*(.+?),$")
_DOC = re.compile(r"^---\s?(.*)$")

INTRO = {
    "h7": "Functions and values directly on <code>h7</code>.",
    "types": "The types the functions above take and return.",
    "events": "What an <code>h7.on</code> handler gets, one type per event kind.",
}


class Entry:
    def __init__(self, name: str, section: str):
        self.name = name
        self.section = section
        self.code = ""
        self.text: List[str] = []
        self.since = ""


def parse(body: str) -> Optional[Tuple[str, List[Entry]]]:
    """The text before the first `##`, and the entries; None when the file
    does not have the expected shape."""
    lines = body.replace("\r\n", "\n").split("\n")
    intro: List[str] = []
    entries: List[Entry] = []
    section = ""
    cur: Optional[Entry] = None
    i = 0
    while i < len(lines):
        line = lines[i]
        if line.startswith("## "):
            section = line[3:].strip()
            cur = None
        elif line.startswith("### "):
            cur = Entry(line[4:].strip().strip("`"), section)
            entries.append(cur)
        elif cur is None:
            if section and line.strip():
                return None  # text right under a `##`: not this shape
            intro.append(line)
        elif line.strip().startswith("```") and not cur.code:
            code = []
            i += 1
            while i < len(lines) and lines[i].strip() != "```":
                code.append(lines[i])
                i += 1
            cur.code = "\n".join(code)
        else:
            m = _SINCE.match(line.strip())
            if m:
                cur.since = m.group(1)
            else:
                cur.text.append(line)
        i += 1
    if {e.section for e in entries} != {"h7", "Types"}:
        return None
    return "\n".join(intro), entries


class Writer:
    def __init__(self, link):
        self.link = link
        self.out: List[str] = []
        self.headings: Headings = []
        self.used: Dict[str, int] = {}

    def hid(self, text: str) -> str:
        base = markdown.slugify(text)
        n = self.used.get(base, 0)
        self.used[base] = n + 1
        return base if n == 0 else f"{base}-{n}"

    def heading(self, level: int, text: str, extra: str = "") -> None:
        hid = self.hid(text)
        self.headings.append((level, hid, text))
        self.out.append(
            f'<h{level} id="{hid}"><a class="anchor" href="#{hid}" aria-hidden="true" tabindex="-1">#</a>'
            f"{markdown.inline(text, self.link)}{extra}</h{level}>"
        )

    def text(self, lines: List[str]) -> None:
        body = "\n".join(lines).strip()
        if body:
            self.out.append(markdown.render(body, self.link)[0])

    def entry(self, e: Entry) -> None:
        since = f' <span class="since">since {html.escape(e.since)}</span>' if e.since else ""
        self.out.append('<div class="def">')
        self.heading(3, f"`{e.name}`", since)
        if e.section == "Types":
            self.type_body(e)
        else:
            if e.code:
                self.sig(e.code)
            self.text(e.text)
        self.out.append("</div>")

    def sig(self, code: str) -> None:
        self.out.append(f'<pre class="sig"><code class="lang-luau">{html.escape(code)}</code></pre>')

    def type_body(self, e: Entry) -> None:
        """A table type as its fields; any other type as its definition."""
        lines = e.code.split("\n")
        fields = fields_of(lines)
        if fields is None:
            self.sig("\n".join(line for line in lines if not re.match(r"^\s*---\s*@since", line)))
            self.text(e.text)
            return
        head = lines[0].strip()[: -1].strip()  # `export type X = Base &`, without `{`
        self.text(e.text)
        if not re.fullmatch(r"export type \w+ =", head):
            self.sig(head + " { ... }")
        rows = []
        for name, kind, doc, since in fields:
            note = f' <span class="since">since {html.escape(since)}</span>' if since and since != e.since else ""
            rows.append(
                f"<div><dt><code>{html.escape(name)}</code> <code class=\"ty\">{markdown.code_text(kind)}</code>{note}</dt>"
                + (f"<dd>{markdown.inline(doc, self.link)}</dd>" if doc else "")
                + "</div>"
            )
        self.out.append('<dl class="fields">' + "".join(rows) + "</dl>")


def fields_of(lines: List[str]) -> Optional[List[Tuple[str, str, str, str]]]:
    """(name, type, doc, since) per field of `export type X = ... {` ... `}`,
    or None when the type is not a plain table."""
    if len(lines) < 2 or not lines[0].rstrip().endswith("{") or lines[-1].strip() != "}":
        return None
    out = []
    doc: List[str] = []
    since = ""
    for line in lines[1:-1]:
        t = line.strip()
        m = _DOC.match(t)
        if m:
            s = re.match(r"^@since\s+(\S+)$", m.group(1))
            if s:
                since = s.group(1)
            elif m.group(1).startswith("@"):
                return None
            else:
                doc.append(m.group(1))
            continue
        f = _FIELD.match(t)
        if not f:
            return None
        out.append((f.group(1), f.group(2), " ".join(doc), since))
        doc, since = [], ""
    return out


def render(body: str, link) -> Optional[Tuple[str, Headings]]:
    found = parse(body)
    if found is None:
        return None
    intro, entries = found
    w = Writer(link)
    w.text(intro.split("\n"))

    funcs = [e for e in entries if e.section == "h7"]
    spaces = {e.name.split(".")[1] for e in funcs if e.name.count(".") >= 2}
    groups: Dict[str, List[Entry]] = {"h7": []}
    for e in funcs:
        parts = e.name.split(".")
        key = f"h7.{parts[1]}" if len(parts) >= 2 and parts[1] in spaces else "h7"
        groups.setdefault(key, []).append(e)
    for key, members in groups.items():
        if not members:
            continue
        head = members[0] if members[0].name == key else None  # the namespace's own entry
        since = f' <span class="since">since {html.escape(head.since)}</span>' if head and head.since else ""
        w.heading(2, f"`{key}`", since)
        if key == "h7":
            w.out.append(f'<p class="muted">{INTRO["h7"]}</p>')
        rest = members
        if head is not None:  # its description is the section's intro
            if head.code and not re.fullmatch(r"\S+: \{\.\.\.\}", head.code.strip()):
                w.sig(head.code)
            w.text(head.text)
            rest = members[1:]
        for e in rest:
            w.entry(e)

    types = [e for e in entries if e.section == "Types"]
    events = [e for e in types if e.name.endswith("Event")]
    for title, key, members in (("Types", "types", [e for e in types if e not in events]), ("Events", "events", events)):
        if not members:
            continue
        w.heading(2, title)
        w.out.append(f'<p class="muted">{INTRO[key]}</p>')
        for e in members:
            w.entry(e)
    return "\n".join(w.out), w.headings
