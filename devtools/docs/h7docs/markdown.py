"""The Markdown subset the docs use, to HTML. Standard library only
(Python 3.9).

Blocks: ATX headings (# to ####, each with an id), paragraphs, fenced code
blocks (``` with an optional language: the first word after it, the rest
of the line ignored; ```commands is a list of commands,
one per line, each followed by two or more spaces and what it does, and
becomes a `dl class="commands"`) and indented ones (four spaces,
after a blank line), unordered (- or *) and ordered (1.) lists one level
deep, block quotes, pipe tables and rules (---). A line that is only an
HTML comment is dropped.
Inline: `code`, **bold**, *italics*, [text](url) and <https://autolinks>.
A paragraph that is only `![alt](path "caption")` is a figure, when the
caller resolves the path (`image`); otherwise it is dropped.

Everything else is text: all of it is HTML-escaped, so a page can never
inject markup. Unknown constructs come out as plain paragraphs.
"""

import html
import re
from typing import Callable, Dict, List, NamedTuple, Optional, Tuple


class Picture(NamedTuple):
    """One drawing of a screenshot: its URL, size and WebP URL (or "")."""

    url: str
    width: int
    height: int
    webp: str = ""


class Image(NamedTuple):
    """A screenshot, and the narrower frame phones get instead, if any."""

    wide: Picture
    phone: Optional[Picture] = None


#: Rewrites a link target (another guide page, say); identity by default.
LinkFn = Callable[[str], str]
#: Resolves an image's path to an Image, or None to drop it.
ImageFn = Callable[[str], Optional[Image]]

#: Below this width a page shows a screenshot's phone frame (style.css,
#: docs/design/site.md "Screenshots").
PHONE = "(max-width: 719px)"

_HEADING = re.compile(r"^(#{1,4})\s+(.+?)\s*#*\s*$")
_FENCE = re.compile(r"^```\s*(\S*)")
_ULIST = re.compile(r"^[-*]\s+(.*)$")
_OLIST = re.compile(r"^\d+[.)]\s+(.*)$")
_RULE = re.compile(r"^(?:-{3,}|\*{3,})\s*$")
_COMMENT = re.compile(r"^<!--.*-->$")
_IMAGE = re.compile(r'^!\[([^\]]*)\]\(([^)\s]+)(?:\s+"([^"]*)")?\)$')
_TABLE_SEP = re.compile(r"^\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)*\|?\s*$")


def slugify(text: str) -> str:
    """A heading's id: lower case, words joined by `-`."""
    text = re.sub(r"<[^>]*>", "", text)
    text = re.sub(r"[`*_\[\]()]", "", text).lower()
    text = re.sub(r"[^a-z0-9]+", "-", text).strip("-")
    return text or "section"


#: A word of code this short (no space) never wraps (`.nw`): it is a
#: command, flag, key or name, and a browser's break after its `/` or `-`
#: reads wrong (`/` | `usage`, `--` | `resume`). Longer words are paths and
#: URLs, which break after their inner `/`.
SHORT = 24
#: A file name this long still stays on one line (see `inline_code`).
FILE = 40
_FILE_NAME = re.compile(r"^[\w<>-]+(?:\.\w+)+$")

_SLASH = re.compile(r"(?<=\S)/(?=[^\s/])")
#: A long URL host: a break chance after each inner `.`, so
#: `raw.githubusercontent.com` wraps on a 320px phone (a short one stays whole).
_HOST = re.compile(r"(?<=://)[A-Za-z0-9.-]{17,}")
_WORDS = re.compile(r"(\s+)")
_BREAKS = re.compile(r"[-/]")


def breakable(escaped: str) -> str:
    """Escaped code with a line-break chance after each `/` and `::`, so a
    long path, URL or PowerShell call wraps between its parts and never
    inside a word. Never after a leading `/` (`/usage`), nor between `//`
    (`https://`, which may break after its `//`)."""
    escaped = _HOST.sub(lambda m: m.group(0).replace(".", ".<wbr>"), escaped)
    return _SLASH.sub("/<wbr>", escaped).replace("::", "::<wbr>")


def _word(word: str) -> str:
    esc = html.escape(word)
    if len(word) > SHORT:
        return breakable(esc)
    if _BREAKS.search(word):
        return '<span class="nw">' + esc + "</span>"
    return esc


def code_text(raw: str) -> str:
    """Code as HTML that wraps only at spaces and inside long words: each
    short word with a `/` or `-` is kept whole, each long one gets break
    chances (`breakable`)."""
    return "".join(part if _WORDS.fullmatch(part) else _word(part) for part in _WORDS.split(raw) if part)


def inline_code(raw: str) -> str:
    """One `code` span. Short code with no space is `code.nw` itself. Inline
    code never wraps (style.css) unless it is `.long`, longer than SHORT:
    then it wraps at its spaces and inner `/`, and anywhere as a last resort.
    A file name (`name.ext`, no `/`) up to FILE characters stays whole,
    so `h7-<version>-<target>.zip` never breaks after `h7-`."""
    one_word = not re.search(r"\s", raw)
    if one_word and _BREAKS.search(raw) and (len(raw) <= SHORT or (len(raw) <= FILE and _FILE_NAME.match(raw))):
        return '<code class="nw">' + html.escape(raw) + "</code>"
    cls = ' class="long"' if len(raw) > SHORT else ""
    return f"<code{cls}>" + code_text(raw) + "</code>"


def wrapped_pre(lines: List[str], cls: str = "") -> str:
    """A block of commands that wraps instead of scrolling: one `span.ln` a
    line (so each wrapped line hangs under its own start), breaking only at
    spaces and inside long paths (`code_text`). The newlines stay in the
    text, for copying."""
    body = "\n".join('<span class="ln">' + code_text(line) + "</span>" for line in lines)
    # It can still scroll on a narrow phone, so it takes focus (and a name).
    label = "Command" if len(lines) == 1 else "Commands"
    return f'<pre class="shell" tabindex="0" aria-label="{label}"><code{cls}>' + body + "</code></pre>"


#: After these (or at the start) a quote opens; after anything else it closes.
_OPENS = " \t\n([{-\u2014\u2013/"


def smart(c: str, before: str) -> str:
    """A straight quote in prose as the curly one (code keeps its own)."""
    opening = not before or before in _OPENS
    if c == "'":
        return "\u2018" if opening else "\u2019"
    if c == '"':
        return "\u201c" if opening else "\u201d"
    return c


def smarten(text: str) -> str:
    """Plain text (a description, a reason) with curly quotes, for prose."""
    return "".join(smart(c, text[i - 1] if i else "") for i, c in enumerate(text))


def inline(text: str, link: Optional[LinkFn] = None) -> str:
    """One line of inline Markdown to HTML; the text is escaped first.
    Quotes outside code become curly ones (`smart`)."""
    link = link or (lambda url: url)
    out: List[str] = []
    i = 0
    while i < len(text):
        c = text[i]
        if c == "`":
            end = text.find("`", i + 1)
            if end != -1:
                out.append(inline_code(text[i + 1 : end]))
                i = end + 1
                continue
        if c == "\\" and i + 1 < len(text) and text[i + 1] in "\\`*_[]()<>#|":
            out.append(html.escape(text[i + 1]))
            i += 2
            continue
        if text.startswith("**", i):
            end = text.find("**", i + 2)
            if end != -1:
                out.append("<strong>" + inline(text[i + 2 : end], link) + "</strong>")
                i = end + 2
                continue
        if c == "*" and i + 1 < len(text) and text[i + 1] != " ":
            end = text.find("*", i + 1)
            if end != -1:
                out.append("<em>" + inline(text[i + 1 : end], link) + "</em>")
                i = end + 1
                continue
        if c == "[":
            m = re.match(r"\[([^\]]+)\]\(([^)\s]+)\)", text[i:])
            if m:
                href = link(m.group(2))
                out.append(f'<a href="{html.escape(href, quote=True)}">{inline(m.group(1), link)}</a>')
                i += m.end()
                continue
        if c == "<":
            m = re.match(r"<(https?://[^>\s]+)>", text[i:])
            if m:
                url = html.escape(m.group(1), quote=True)
                out.append(f'<a href="{url}">{url}</a>')
                i += m.end()
                continue
        if c in "'\"":
            c = smart(c, text[i - 1] if i else "")
        out.append(html.escape(c))
        i += 1
    return "".join(out)


def _cells(row: str) -> List[str]:
    row = row.strip()
    if row.startswith("|"):
        row = row[1:]
    if row.endswith("|") and not row.endswith("\\|"):
        row = row[:-1]
    cells, cur, i = [], "", 0
    while i < len(row):
        if row[i] == "\\" and i + 1 < len(row) and row[i + 1] == "|":
            cur += "|"
            i += 2
            continue
        if row[i] == "|":
            cells.append(cur.strip())
            cur = ""
        else:
            cur += row[i]
        i += 1
    cells.append(cur.strip())
    return cells


def figure(alt: str, src: str, caption: str, image: Optional[ImageFn], link: Optional[LinkFn] = None) -> str:
    """A screenshot: the image (a link to its full size), the phone frame in
    its place on narrow screens, and its caption."""
    found = image(src) if image is not None else None
    if found is None:
        return ""
    esc = lambda v: html.escape(str(v), quote=True)  # noqa: E731
    wide, phone = found
    sources = []
    if phone is not None:
        size = f'width="{phone.width}" height="{phone.height}"'
        if phone.webp:
            sources.append(f'<source media="{PHONE}" srcset="{esc(phone.webp)}" type="image/webp" {size}>')
        sources.append(f'<source media="{PHONE}" srcset="{esc(phone.url)}" {size}>')
    if wide.webp:
        sources.append(f'<source srcset="{esc(wide.webp)}" type="image/webp">')
    img = (
        f'<img src="{esc(wide.url)}" alt="{esc(alt)}" '
        f'width="{wide.width}" height="{wide.height}" loading="lazy" decoding="async">'
    )
    if sources:
        img = "<picture>" + "".join(sources) + img + "</picture>"
    img = f'<a href="{esc(wide.url)}">{img}</a>'
    cap = f"<figcaption>{inline(caption, link)}</figcaption>" if caption else ""
    return f'<figure class="shot">{img}{cap}</figure>'


def table(name: str, head: str, body: str) -> str:
    """A table in its scroll box. The box is named after the heading above
    the table (`name`), but only as `data-label`: docs.js makes it a named,
    focusable region (`aria-label`, `tabindex`) only while the table is
    wider than the column and scrolls. `unique_table_names` keeps the
    names on a page apart."""
    name = name.strip() or "Table"
    thead = f"<thead><tr>{head}</tr></thead>" if head else ""
    return (
        f'<section class="table" data-label="{html.escape(name, quote=True)}">'
        f"<table>{thead}<tbody>{body}</tbody></table></section>"
    )


def unique_table_names(out: str) -> str:
    """The second table named "Keys" on a page becomes "Keys (2)", so no two
    regions share a name."""
    seen: Dict[str, int] = {}

    def one(m: "re.Match") -> str:
        name = m.group(1)
        seen[name] = seen.get(name, 0) + 1
        n = seen[name]
        return m.group(0) if n == 1 else f'<section class="table" data-label="{name} ({n})">'

    return re.sub(r'<section class="table" data-label="([^"]*)">', one, out)


def heading_text(title: str) -> str:
    """A heading as plain text: no code marks, bold or link targets."""
    title = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", title)
    return smarten(re.sub(r"[`*]", "", title)).strip()


_COMMAND = re.compile(r"^(\S.*?)(?:\s{2,}(.*))?$")


def commands(body: List[str]) -> str:
    """A ```commands block: each command beside what it does (stacked on a
    phone), so a long description wraps instead of running off the block."""
    rows = []
    for line in body:
        m = _COMMAND.match(line.strip())
        if not m:
            continue
        cmd, what = m.group(1), m.group(2) or ""
        rows.append(f"<div><dt><code>{html.escape(cmd)}</code></dt><dd>{html.escape(smarten(what))}</dd></div>")
    return '<dl class="commands">' + "".join(rows) + "</dl>"


def align_commands(out: str) -> str:
    """Gives every commands list on a page one first-column width: that of
    the page's longest command, in steps of 4ch (docs.css `.w-N`), so the
    descriptions of two lists start at the same x."""
    cmds = [len(html.unescape(c)) for c in re.findall(r"<dt><code>(.*?)</code></dt>", out)]
    if not cmds:
        return out
    width = min(48, max(12, -(-max(cmds) // 4) * 4))
    return out.replace('<dl class="commands">', f'<dl class="commands w-{width}">')


def render(
    text: str, link: Optional[LinkFn] = None, image: Optional[ImageFn] = None
) -> Tuple[str, List[Tuple[int, str, str]]]:
    """Markdown to HTML, and the headings as (level, id, text)."""
    lines = text.replace("\r\n", "\n").split("\n")
    out: List[str] = []
    headings: List[Tuple[int, str, str]] = []
    used: Dict[str, int] = {}
    para: List[str] = []
    under = ""  # the heading the next table is under: its name
    i = 0

    def flush() -> None:
        if para:
            out.append("<p>" + inline(" ".join(s.strip() for s in para), link) + "</p>")
            para.clear()

    while i < len(lines):
        line = lines[i]
        stripped = line.strip()
        fence = _FENCE.match(stripped)
        if fence:
            flush()
            lang = fence.group(1)
            body: List[str] = []
            i += 1
            while i < len(lines) and lines[i].strip() != "```":
                body.append(lines[i])
                i += 1
            i += 1  # the closing fence (or the end)
            if lang == "commands":
                out.append(commands(body))
                continue
            cls = f' class="lang-{html.escape(lang, quote=True)}"' if lang else ""
            # One line, or a block of shell commands (no language): it wraps
            # instead of scrolling. Code in a language keeps its layout.
            if len(body) == 1 or not lang:
                out.append(wrapped_pre(body, cls))
            else:
                out.append(f"<pre tabindex=\"0\"><code{cls}>" + html.escape("\n".join(body)) + "</code></pre>")
            continue
        if not stripped:
            flush()
            i += 1
            continue
        if _COMMENT.match(stripped):
            flush()
            i += 1
            continue
        if not para and (line.startswith("    ") or line.startswith("\t")):
            body = []
            while i < len(lines) and (not lines[i].strip() or lines[i].startswith(("    ", "\t"))):
                body.append(lines[i][4:] if lines[i].startswith("    ") else lines[i][1:])
                i += 1
            while body and not body[-1].strip():
                body.pop()
            out.append("<pre tabindex=\"0\"><code>" + html.escape("\n".join(body)) + "</code></pre>")
            continue
        heading = _HEADING.match(stripped)
        if heading:
            flush()
            level = len(heading.group(1))
            title = heading.group(2)
            base = slugify(title)
            n = used.get(base, 0)
            used[base] = n + 1
            hid = base if n == 0 else f"{base}-{n}"
            headings.append((level, hid, title))
            under = heading_text(title)
            out.append(
                f'<h{level} id="{hid}"><a class="anchor" href="#{hid}" aria-hidden="true" tabindex="-1">#</a>'
                f"{inline(title, link)}</h{level}>"
            )
            i += 1
            continue
        pic = _IMAGE.match(stripped)
        if pic and not para:
            out.append(figure(pic.group(1), pic.group(2), pic.group(3) or "", image, link))
            i += 1
            continue
        if _RULE.match(stripped):
            flush()
            out.append("<hr>")
            i += 1
            continue
        if stripped.startswith("|") and i + 1 < len(lines) and _TABLE_SEP.match(lines[i + 1].strip()):
            flush()
            head = _cells(stripped)
            i += 2
            rows = []
            while i < len(lines) and lines[i].strip().startswith("|"):
                rows.append(_cells(lines[i]))
                i += 1
            th = "".join(f"<th>{inline(c, link)}</th>" for c in head)
            body_rows = "".join(
                "<tr>" + "".join(f"<td>{inline(c, link)}</td>" for c in row) + "</tr>" for row in rows
            )
            out.append(table(under, th, body_rows))
            continue
        if stripped.startswith(">"):
            flush()
            quote = []
            while i < len(lines) and lines[i].strip().startswith(">"):
                quote.append(lines[i].strip()[1:].lstrip())
                i += 1
            inner, _ = render("\n".join(quote), link)
            out.append("<blockquote>" + inner + "</blockquote>")
            continue
        for pattern, tag in ((_ULIST, "ul"), (_OLIST, "ol")):
            if pattern.match(stripped) and not line.startswith(" "):
                flush()
                items: List[str] = []
                while i < len(lines):
                    m = pattern.match(lines[i].strip()) if not lines[i].startswith(" ") else None
                    if m:
                        items.append(m.group(1))
                    elif lines[i].startswith("  ") and lines[i].strip() and items:
                        items[-1] += " " + lines[i].strip()
                    else:
                        break
                    i += 1
                out.append(f"<{tag}>" + "".join(f"<li>{inline(it, link)}</li>" for it in items) + f"</{tag}>")
                break
        else:
            para.append(line)
            i += 1
    flush()
    return unique_table_names(align_commands("\n".join(out))), headings
