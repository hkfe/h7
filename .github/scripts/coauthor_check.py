#!/usr/bin/env python3
"""Warns on agent pull requests that miss the h7-agent co-author trailer.

    coauthor_check.py <pr-number>

Every commit and pull request a maintainer's coding agent makes for this
repo ends with TRAILER (AGENTS.md). A pull request counts as an agent's
when one of its non-merge commits, or its description, has an h7-agent
co-author line (right or wrong) or another assistant's attribution line.
For those, it warns on each non-merge commit whose final trailer block
lacks TRAILER, on a description without TRAILER as a line of its own, on
malformed h7-agent lines, on other assistants' attribution and on any
other co-author line. A pull request opened by a bot account (other than
Dispatch, GitHub Actions and dependency updaters; GitHub's Copilot agent
is one) counts as an agent's too, and so does one with a commit whose
GitHub author is such a bot account, or whose git author has a known
agent's address (codex@openai.com). Dispatch pull requests are left
alone, and so is the Dispatch agent's fallback from a fork (by its
branch, title and run markers). Commits already on staging, master or
v2 (checked on their own pull requests) and commits by those non-agent
bots (the release commit) are not checked. Release (release/vX.Y.Z into master), back-merge
(back-merge/vX.Y.Z into staging) and sync pull requests (from staging, master
or v2) are checked on their other commits only, not their description.
Branch names count only on branches of this repo, not a fork's.

Known limits: a maintainer's agent commits as the maintainer, so a
human's commit inside an agent's pull request is warned on like an
agent's, and a maintainer's agent that leaves out every attribution line
looks like the maintainer and is not warned on.

It only warns: the exit code is 0 whatever it finds. It reads the pull
request with `gh` (GH_TOKEN, GITHUB_REPOSITORY). Its commits come from
the pull request's commits endpoint (at most 250) or, for integration
pull requests and longer ones, from a compare of its base with its head.
Standard library only.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys

# The h7-agent GitHub App's bot user (id from `gh api /users/h7-agent%5Bbot%5D`).
TRAILER = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
TITLE = "h7-agent co-author"

# Attribution lines coding assistants add by default: a co-author line with
# an assistant's name or address, or a line that starts with "Generated
# with" one. A person's name that happens to start with one ("Claude
# Dubois"), or a person at an assistant's company, is not one.
OTHER = re.compile(
    r"^[ \t]*co-authored-by[ \t]*:[ \t]*("
    r"(claude( (code|opus|sonnet|haiku)\b[^<]*)?|(openai )?codex|(github )?copilot|cursor( agent)?|gemini( cli| code assist)?|opencode)(\[bot\])?\s*(<|$)"
    r"|[^<\n]*<(no-?reply@(anthropic|openai|cursor|opencode)\.(com|ai)|codex@openai\.com|cursoragent@cursor\.com)>"
    r"|[^<\n]*<([0-9]+\+)?(claude|codex|copilot|cursor|gemini)(-swe-agent|-agent|-code-assist)?(\[bot\])?@users\.noreply\.github\.com>"
    r")"
    # Only blanks and an emoji may come before it: a Markdown quote
    # ("> Generated with ...") or one quoted in prose ('- "Generated
    # with') is none.
    r"|^[ \t]*(?:[^\x00-\x7f]+[ \t]*)?generated with \[?(claude|(openai )?codex|cursor|(github )?copilot|gemini|opencode)\b",
    re.IGNORECASE | re.MULTILINE,
)
# Any h7-agent co-author line, right or wrong: by its name or its address,
# or by the bot's name or address whatever follows the token (a missing
# colon too). A misspelt token ("Co-authored by", "Coauthored-by") is one.
H7_LINE = re.compile(
    r"^[ \t]*co[ -]?authored[ -]?by("
    r"[ \t]*:([ \t]*h7-agent\b|.*\bh7-agent\[bot\]@|.*\b371237253\+)"
    r"|(?![ \t]*:).*(\bh7-agent\[bot\]|\b371237253\+)"
    r").*$",
    re.IGNORECASE | re.MULTILINE,
)
# Any co-author line.
CO_AUTHOR = re.compile(r"^[ \t]*co-authored-by[ \t]*:.*$", re.IGNORECASE | re.MULTILINE)
# A co-author line that credits someone: `Name <email>`, as git and GitHub
# read it. Prose that wraps onto the words ("Co-authored-by: lines") is none.
ATTRIBUTION = re.compile(r"^[ \t]*co-authored-by[ \t]*:[^<\n]*<[^<>\s]+@[^<>\s]+>[ \t\r]*$", re.IGNORECASE)
# Inline code, where `<!--` starts no HTML comment. A backslash escape
# is matched first, on its own: an escaped backtick opens no code.
CODE_SPAN = re.compile(r"\\.|(?<!`)(`+)(?!`).*?(?<!`)\1(?!`)")
# Inline code over several lines of a paragraph, as backticks or HTML.
PARAGRAPH_CODE = re.compile(
    r"\\[\s\S]|(?<!`)(`+)(?!`)[^`]*?(?<!`)\1(?!`)|(<code\b[^>]*>.*?</code\s*>)", re.IGNORECASE | re.DOTALL
)
# Its backtick code only: `<!--` in HTML `<code>` still opens a comment.
TICK_CODE = re.compile(r"\\[\s\S]|(?<!`)(`+)(?!`)[^`]*?(?<!`)\1(?!`)")
# An HTML block that shows its text as is (CommonMark type 1) or quotes
# it (<blockquote>), maybe in a list item or after other tags on its line
# ("<details><summary>Example</summary><pre>").
RAW_HTML = re.compile(
    r"^ {0,3}(?:(?:[-*+]|[0-9]{1,9}[.)])[ \t]+)*(?:<[A-Za-z/][^>]*>[^<]*)*<(pre|script|style|textarea|blockquote)(?=[ \t>]|$)",
    re.IGNORECASE,
)
# Such a tag, opening or closing, anywhere on a line ("Example: <pre>").
RAW_TAG = re.compile(r"<(/?)(pre|script|style|textarea|blockquote)(?=[ \t>]|$)", re.IGNORECASE)
# Markdown code: a fence (maybe in a list item) opens a fenced block; 4
# spaces or a tab indent a line after a blank line or a heading.
FENCE = re.compile(r"^ {0,3}((?:(?:[-*+]|[0-9]{1,9}[.)])[ \t]+)*)(`{3,}|~{3,})")
# A list item's first line: its content starts after the marker's spaces.
LIST_ITEM = re.compile(r"^ {0,3}(?:[-*+]|[0-9]{1,9}[.)]) {1,4}(?=\S)")
# Blockquote markers ("> ", "> > ").
QUOTE = re.compile(r"(?: {0,3}>[ \t]?)*")
# A thematic break, which is no list item ("- - -").
THEMATIC = re.compile(r"^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$")
INDENTED = re.compile(r"^( {4}|\t)")
HEADING = re.compile(r"^ {0,3}#{1,6}([ \t]|$)")
# A Setext heading's underline (after a paragraph line; "---" is a
# thematic break otherwise).
SETEXT = re.compile(r"^ {0,3}(=+|-+)[ \t]*$")
# A closing fence: at most 3 spaces of indent (past a list item's), then only the fence.
CLOSING = re.compile(r"^( *)(`{3,}|~{3,})[ \t]*$")
# Git drops a commit message from this line on (`git commit -v`).
SCISSORS = "# ------------------------ >8 ------------------------"
# Lines git counts as trailers whatever the rest of the block holds (trailer.c).
GIT_GENERATED = ("Signed-off-by: ", "(cherry picked from commit ")
# A release pull request: release/vX.Y.Z into master (prepare-release.yml).
_VERSION = r"v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z.-]+)?\Z"
RELEASE = re.compile(r"\Arelease/" + _VERSION)
# Its back-merge into staging (.github/workflows/tag-release.yml).
BACK_MERGE = re.compile(r"\Aback-merge/" + _VERSION)
# Bot accounts that open pull requests but are not coding agents.
NOT_AGENTS = {"h7-dispatch[bot]", "github-actions[bot]", "dependabot[bot]", "renovate[bot]"}
# Coding agents whose GitHub login has no [bot] suffix (any case).
AGENT_LOGINS = {"copilot"}
# Long-lived branches: their commits were checked when they landed.
LONG_LIVED = ("staging", "master", "v2")
# Git's isspace(): ASCII only, so a no-break space is not blank.
SPACE = " \t\n\r"
# A Dispatch branch (.github/scripts/dispatch_bot.py).
DISPATCH = re.compile(r"\Adispatch/([0-9]{1,9})\Z")
# The run markers of a Dispatch pull request's body (plugin-registry/dispatch/prompt.luau).
DISPATCH_RUN = ("<!-- h7-dispatch-run -->", "<!-- /h7-dispatch-run -->")


def is_trailer(line: str) -> bool:
    return line.strip(SPACE).lower() == TRAILER.lower()


def separator(line: str) -> int:
    """Where a `Token: value` line's colon is, as git's find_separator reads
    it (a token of letters, digits and `-`, then spaces); -1 if none."""
    space = False
    for i, c in enumerate(line):
        if c == ":":
            return i
        if not space and (c.isascii() and c.isalnum() or c == "-"):
            continue
        if i and c in SPACE:
            space = True
            continue
        break
    return -1


def log_end(lines: list[str]) -> int:
    """Where the message ends once git drops its trailing comments, empty
    lines and old `Conflicts:` block (ignored_log_message_bytes)."""
    start = None
    conflicts = False
    # A final "" is what follows the last newline, not a line.
    count = len(lines) - 1 if lines and lines[-1] == "" else len(lines)
    for i, line in enumerate(lines[:count]):
        if line.startswith("#") or line == "":
            start = i if start is None else start
        elif line == "Conflicts:":
            conflicts = True
            start = i if start is None else start
        elif conflicts and line.startswith("\t"):
            pass
        elif start is not None:
            start, conflicts = None, False
    return len(lines) if start is None else start


def final_trailers(message: str) -> list[str]:
    """The trailers of a commit message, as `git interpret-trailers --parse
    --no-divider` finds them (trailer.c): the last paragraph after the
    subject's, when all its lines are trailers, or when one is a
    git-generated one and at least a quarter are trailers. An indented line
    continues the trailer before it (unfolded here); `#` lines are comments.
    [] when there is none."""
    # Git keeps a carriage return: such a line is blank to it, not empty.
    lines = (message or "").split("\n")
    # Git for Windows finds the scissors line with or without one carriage
    # return (git on Linux needs it without); two keep it.
    cut = next((i for i, line in enumerate(lines) if (line[:-1] if line.endswith("\r") else line) == SCISSORS), None)
    if cut is not None:
        lines = lines[:cut]
    lines = lines[: log_end(lines)]
    blank = lambda line: not line.strip(SPACE)
    # The subject paragraph cannot hold trailers.
    title = next((i for i, line in enumerate(lines) if not line.startswith("#") and blank(line)), len(lines))
    trailers = non_trailers = continuations = 0
    recognized, only_spaces = False, True
    start = None
    for i in range(len(lines) - 1, title - 1, -1):
        line = lines[i]
        if line.startswith("#"):
            non_trailers += continuations
            continuations = 0
            continue
        if blank(line):
            if only_spaces:
                continue
            non_trailers += continuations
            if (recognized and trailers * 3 >= non_trailers) or (trailers and not non_trailers):
                start = i + 1
            break
        only_spaces = False
        if line.startswith(GIT_GENERATED):
            trailers += 1
            continuations = 0
            recognized = True
        elif separator(line) >= 1 and line[0] not in SPACE:
            trailers += 1
            continuations = 0
        elif line[0] in SPACE:
            continuations += 1
        else:
            non_trailers += 1 + continuations
            continuations = 0
    if start is None:
        return []
    found: list[str] = []
    last_is_trailer = False
    for line in lines[start:]:
        if blank(line):
            continue
        if line[0] in SPACE and found and last_is_trailer:
            found[-1] += "\n" + line
        elif separator(line) >= 1 and line[0] not in SPACE:
            found.append(line)
            last_is_trailer = True
        else:
            last_is_trailer = False
    return [unfold_trailer(t) for t in found]


def unfold_trailer(trailer: str) -> str:
    """A trailer and its continuation lines as git reads them (unfold_value):
    each line break and the blanks after it become one space; what comes
    before a break, a carriage return too, stays. The value is trimmed. The
    gap after the colon is kept as written when the value starts on the
    first line (git would print one space; the check wants exactly one)."""
    colon = separator(trailer)
    rest = trailer[colon + 1 :]
    value = re.sub(r"\n[ \t\n\r]*", " ", rest).strip(SPACE)
    first = rest.split("\n", 1)[0]
    if first.strip(SPACE):
        gap = first[: len(first) - len(first.lstrip(" \t"))]
    else:
        gap = " " if value else ""
    return trailer[: colon + 1] + gap + value


def commit_has_trailer(message: str) -> bool:
    """Whether TRAILER is in the commit message's final trailer block (any case)."""
    return any(is_trailer(line) for line in final_trailers(message))


def unfolded(message: str) -> str:
    """`message` with each `Token: value` line's indented continuation lines
    joined onto it, as git reads a folded trailer."""
    out: list[str] = []
    joins = False
    for line in (message or "").split("\n"):
        if joins and line[:1] in (" ", "\t") and line.strip(SPACE):
            out[-1] += "\n" + line
            continue
        out.append(line)
        joins = separator(line) >= 1 and line[:1] not in SPACE
    return "\n".join(unfold_trailer(line) if "\n" in line else line for line in out)


def folded_lines(message: str) -> str:
    """The indented lines `unfolded` joins onto a trailer, one per line:
    git reads them as part of its value, so a co-author line there is none."""
    out: list[str] = []
    joins = False
    for line in (message or "").split("\n"):
        if joins and line[:1] in (" ", "\t") and line.strip(SPACE):
            out.append(line.strip(SPACE))
            continue
        joins = separator(line) >= 1 and line[:1] not in SPACE
    return "\n".join(out)


def visible(text: str) -> str:
    """`text` without its HTML comments, Markdown code blocks (fenced, or
    indented after a blank line or a heading) and `<pre>` blocks, where a
    description may quote the line. Inline code is masked, over several
    lines of a paragraph too. In a list item, indents count from the item's
    content, and a quoting block opened in a list item ends with the item
    (an HTML `<blockquote>` block at a blank line, unless its end tag
    comes later on a line of its own). In a blockquote, fences and `<pre>` blocks count, and a
    comment, fence or `<pre>` block opened there ends with it; a lazy line
    of a quoted paragraph (in a list item too) is shown quoted. An escaped
    tag ("\\<pre>") and a tag in inline code open nothing, nor does one
    inside a line whose end tag comes neither in its paragraph nor later
    on a line of its own (one that comes only in its paragraph ends it
    there at the latest). Each line of
    `text` stays a line (blank when hidden)."""
    kept: list[str] = []
    fence = ""
    # The open quoting tag and how deep it is nested (0: none).
    raw_tag, raw_count = "", 0
    # Where the list item it opened in has its content (0: none): it ends
    # with the item. Whether it ends at a blank line (an HTML <blockquote>
    # block, CommonMark type 6), and whether at a heading too (one opened
    # inside a line ends with its paragraph).
    raw_list, raw_blank, raw_inline = 0, False, False
    fence_indent = 0
    # Where the open list item's content starts (0: none).
    list_indent = 0
    code = False
    opens_code = True
    # Whether the last line was a paragraph's (a Setext underline may follow).
    paragraph = False
    comment = False
    # The blockquote depth each open block started at.
    comment_depth = raw_depth = fence_depth = 0
    # The blockquote depth of the quoted paragraph the last line went on
    # (0: none), and the column its first ">" is at: a line that only goes
    # on with it is quoted too (lazy).
    quoted = quoted_at = 0
    lines = (text or "").replace("\r\n", "\n").split("\n")
    # The lines with their inline code (over lines of a paragraph too) as
    # x's: tags are read there, so a tag in code opens nothing.
    masked_lines = masked_paragraphs(lines)
    # The same with only backtick code masked, where `<!--` opens no comment.
    tick_lines = masked_paragraphs(lines, TICK_CODE)
    for index, line in enumerate(lines):
        mline, tline = masked_lines[index], tick_lines[index]
        if quoted and lazy(line, quoted) and not (comment or raw_count or fence):
            at = min(quoted_at, len(line) - len(line.lstrip(" ")))
            line = line[:at] + "> " * quoted + line[at:]
            mline = mline[:at] + "> " * quoted + mline[at:]
            tline = tline[:at] + "> " * quoted + tline[at:]
        quoted = 0
        after_paragraph, paragraph = paragraph, False
        indent = len(line) - len(line.lstrip(" "))
        markers = QUOTE.match(line).group(0)
        depth, inner = markers.count(">"), line[len(markers) :]
        if depth < comment_depth:
            comment = False
        if depth < raw_depth:
            raw_count = 0
        if raw_count and (
            (raw_list and line.strip() and indent < raw_list)
            or (raw_blank and (not inner.strip() or (raw_inline and HEADING.match(inner))))
        ):
            raw_count = 0
        if depth < fence_depth:
            fence = ""
        if fence and fence_depth:
            body = unquote(line, fence_depth)
            indent = len(body) - len(body.lstrip(" "))
        else:
            body = line
        if comment:
            end = line.find("-->")
            if end < 0:
                kept.append("")
                continue
            comment = False
            line, tline = line[end + 3 :], tline[end + 3 :]
        elif raw_count:
            raw_tag, raw_count = raw_state(line, raw_tag, raw_count)
            kept.append("")
            continue
        elif fence and not (fence_indent and body.strip() and indent < fence_indent):
            closing = CLOSING.match(body)
            if (
                closing and len(closing.group(1)) <= fence_indent + 3
                and closing.group(2)[0] == fence[0] and len(closing.group(2)) >= len(fence)
            ):
                fence = ""
            kept.append("")
            continue
        else:
            # A less indented line ends the list item, and a fence in it.
            fence = ""
            if line.strip() and indent < list_indent:
                list_indent = 0
            if depth:
                # A blockquote's own lists and indented code are not followed.
                base, rest, mrest = 0, inner, mline[len(markers) :]
            else:
                base = list_indent if line.strip() else 0
                rest, mrest = line[base:], mline[base:]
                item = LIST_ITEM.match(rest)
                if item and not THEMATIC.match(rest):
                    list_indent = base + item.end()
            opened = FENCE.match(rest)
            # A backtick fence's info string holds no backtick: "```x```" is inline code.
            if opened and not (opened.group(2)[0] == "`" and "`" in rest[opened.end(2) :]):
                fence = opened.group(2)
                fence_indent = base + (opened.start(2) if opened.group(1) else 0)
                fence_depth = depth
                kept.append("")
                continue
            code = not depth and bool(line.strip()) and bool(INDENTED.match(rest)) and (opens_code or code)
            if code:
                opens_code = False
                kept.append("")
                continue
            opened = RAW_HTML.match(escapes_masked(mrest))
            # (Such a block runs to its end tag, the end of its list item or
            # the end of the text; a <blockquote> one to a blank line.)
            if opened:
                raw_tag, raw_count = raw_state(mrest[opened.start(1) - 1 :], "", 0)
                raw_depth = depth
                raw_list = 0 if depth else list_indent
                raw_blank = raw_tag == "blockquote" and not ends_alone(raw_tag, masked_lines[index + 1 :], depth, raw_list)
                raw_inline = False
                opens_code = True
                kept.append("")
                continue
        line, comment = uncommented(line, paragraph_after(lines, index), tline)
        comment_depth = depth
        # Inline code quotes text: it attributes nothing.
        line = CODE_SPAN.sub(mask_code, line)
        # A quoting tag inside a line ("Example: <pre>") hides the line and
        # what follows up to its end tag; a comment opened in it is its
        # text. With no end tag in the rest of its paragraph, it is text
        # ("Escape <script> tags").
        tags = CODE_SPAN.sub(mask_code, uncommented(mline, paragraph_after(masked_lines, index))[0])
        block_list = 0 if depth else list_indent
        opened = next((
            m for m in RAW_TAG.finditer(escapes_masked(tags))
            if not m.group(1) and (
                raw_closes(tags[m.start() :], paragraph_lines(lines, index), depth)
                or ends_alone(m.group(2).lower(), masked_lines[index + 1 :], depth, block_list, True)
            )
        ), None)
        if opened:
            raw_tag, raw_count = raw_state(tags[opened.start() :], "", 0)
            raw_depth = depth
            raw_list = block_list
            # An end tag on a line of its own ends it, past blank lines too.
            raw_blank = not ends_alone(raw_tag, masked_lines[index + 1 :], depth, raw_list, True)
            raw_inline = raw_blank
            comment = False
            opens_code = True
            kept.append("")
            continue
        kept.append(line)
        # Indented code may start after a blank line, a heading or a thematic break.
        opens_code = (
            not line.strip() or bool(HEADING.match(line)) or bool(THEMATIC.match(line))
            or (after_paragraph and bool(SETEXT.match(line)))
        )
        paragraph = not opens_code
        if depth and inner.strip() and not HEADING.match(inner):
            quoted, quoted_at = depth, indent
        elif not depth and list_indent and line.strip():
            # A blockquote in a list item ("- > quoted").
            content = line[list_indent:]
            nested = QUOTE.match(content).group(0)
            if nested.count(">") and content[len(nested) :].strip() and not HEADING.match(content[len(nested) :]):
                quoted, quoted_at = nested.count(">"), list_indent
    return "\n".join(masked_paragraphs(kept))


def escapes_masked(text: str) -> str:
    """`text` with each backslash escape as two x's: an escaped "<"
    ("\\<pre>") opens no tag."""
    return re.sub(r"\\[\s\S]", "xx", text)


def lazy(line: str, depth: int) -> bool:
    """Whether `line`, after a quoted paragraph line `depth` deep, only goes
    on with that paragraph (a lazy continuation line): it is not blank,
    is not quoted as deep, and starts no block of its own."""
    if not line.strip() or QUOTE.match(line).group(0).count(">") >= depth:
        return False
    rest = unquote(line, QUOTE.match(line).group(0).count(">"))
    starts = (HEADING, FENCE, THEMATIC, LIST_ITEM, RAW_HTML)
    return not any(p.match(rest) for p in starts) and not re.match(r"^ {0,3}<!--", rest)


def raw_state(text: str, tag: str, count: int) -> tuple[str, int]:
    """The open quoting tag and its nesting after `text`, from `tag` open
    `count` deep (0: none open). An escaped tag opens nothing; any closes
    (an HTML block ends at its end tag as written)."""
    masked = escapes_masked(text)
    for m in RAW_TAG.finditer(text):
        name = m.group(2).lower()
        if not count:
            if not m.group(1) and masked[m.start()] == "<":
                tag, count = name, 1
        elif name == tag:
            count += -1 if m.group(1) else 1
    return tag, count


def raw_closes(text: str, following: list[str], depth: int) -> bool:
    """Whether the quoting tag that opens `text` ends: at its end tag in
    `text` or in the lines `following` it (read as `visible` reads them),
    or with the blockquote `depth` deep it is in."""
    tag, count = raw_state(text, "", 0)
    for line in following:
        if not count:
            break
        if QUOTE.match(line).group(0).count(">") < depth:
            return True
        tag, count = raw_state(line, tag, count)
    return not count


def ends_alone(tag: str, following: list[str], depth: int, list_indent: int, inline: bool = False) -> bool:
    """Whether the quoting `tag` has its end tag on a line of its own in the
    lines `following` it, before its blockquote (`depth` deep) or its list
    item (content at `list_indent`; 0: none) ends: what lies between, blank
    lines too, is in it ("<blockquote>", a blank line, the text, a blank
    line, "</blockquote>"). A tag `inline` in a line ("Escape <pre> tags")
    ends its search at a heading or a line that opens another block, so an
    end tag further down hides nothing up to it."""
    end = re.compile(rf"[ \t]*</{tag}[ \t]*>[ \t]*", re.IGNORECASE)
    for line in following:
        markers = QUOTE.match(line).group(0)
        if markers.count(">") < depth:
            return False
        inner = unquote(line, depth)
        if list_indent and inner.strip() and len(inner) - len(inner.lstrip(" ")) < list_indent:
            return False
        if end.fullmatch(inner):
            return True
        rest = inner[list_indent:]
        if inline and any(p.match(rest) for p in (HEADING, FENCE, THEMATIC, RAW_HTML)):
            return False
    return False


def paragraph_after(lines: list[str], index: int) -> list[str]:
    """The lines after `lines[index]` up to the end of its paragraph."""
    after: list[str] = []
    for line in lines[index + 1 :]:
        if not line.strip():
            break
        after.append(line)
    return after


def paragraph_lines(lines: list[str], index: int) -> list[str]:
    """The lines after `lines[index]` up to the end of its paragraph: a
    blank line (in its blockquote too) or a heading ends it."""
    after: list[str] = []
    for line in lines[index + 1 :]:
        inner = line[len(QUOTE.match(line).group(0)) :]
        if not inner.strip() or HEADING.match(inner):
            break
        after.append(line)
    return after


def mask_code(m: re.Match) -> str:
    """A CODE_SPAN or PARAGRAPH_CODE match as x's (line breaks kept), or
    as it is when it is a backslash escape."""
    if m.group(0).startswith("\\"):
        return m.group(0)
    return re.sub(r"[^\n]", "x", m.group(0))


def unquote(line: str, depth: int) -> str:
    """`line` without its first `depth` blockquote markers."""
    for _ in range(depth):
        line = re.sub(r"\A {0,3}>[ \t]?", "", line)
    return line


def masked_paragraphs(lines: list[str], pattern: re.Pattern = PARAGRAPH_CODE) -> list[str]:
    """`lines` with the inline code (`pattern`) that spans lines of a
    paragraph (a run of non-blank lines; a heading is one of its own)
    masked, line breaks kept."""
    out: list[str] = []
    paragraph: list[str] = []

    def flush() -> None:
        if paragraph:
            out.extend(pattern.sub(mask_code, "\n".join(paragraph)).split("\n"))
            paragraph.clear()

    for line in lines:
        if not line.strip():
            flush()
            out.append(line)
        elif HEADING.match(line):
            flush()
            out.append(pattern.sub(mask_code, line))
        else:
            paragraph.append(line)
    flush()
    return out


def uncommented(line: str, after: list[str] = (), shown: str | None = None) -> tuple[str, bool]:
    """`line` without its HTML comments, outside inline code, and whether
    the last one is still open at its end. `after`: the rest of its
    paragraph, where inline code opened in `line` may close. `shown`:
    `line` with the inline code it is in masked, when that code opened on
    a line before it (default: `line`)."""
    out = ""
    shown = line if shown is None else shown
    while True:
        # An escaped "<" ("\\<!--") opens no comment either.
        masked = CODE_SPAN.sub(lambda m: re.sub(r"[^\n]", "x", m.group(0)), shown)
        start = masked.find("<!--")
        if start < 0 or code_goes_on(masked[:start], [masked[start:], *after]):
            return out + line, False
        out += line[:start]
        end = line.find("-->", start + 4)
        if end < 0:
            return out, True
        line, shown = line[end + 3 :], shown[end + 3 :]


def code_goes_on(before: str, rest: list[str]) -> bool:
    """Whether a backtick run left open in `before` (its spans masked)
    closes in `rest`: what lies between is inline code."""
    following = re.sub(r"\\.", "xx", "\n".join(rest))
    for run in re.finditer(r"(?<!`)`+(?!`)", before):
        if re.search(rf"(?<!`){run.group(0)}(?!`)", following):
            return True
    return False


def body_has_trailer(body: str) -> bool:
    """Whether TRAILER is a line of its own (any case) in a description, outside
    HTML comments. Text may follow it: review bots append theirs."""
    return any(is_trailer(line) for line in visible(body).splitlines())


def malformed(text: str) -> list[str]:
    """The h7-agent co-author lines in `text` that are not exactly TRAILER."""
    return [m.group(0).strip() for m in H7_LINE.finditer(text or "") if not is_trailer(m.group(0))]


def has_other_attribution(text: str) -> bool:
    """Whether `text` has another assistant's co-author or "Generated with" line."""
    return bool(OTHER.search(text or ""))


def other_co_authors(text: str) -> list[str]:
    """The co-author lines in `text` that credit someone (`Name <email>`)
    other than h7-agent or another assistant."""
    return [
        m.group(0).strip() for m in CO_AUTHOR.finditer(text or "")
        if ATTRIBUTION.match(m.group(0)) and not H7_LINE.match(m.group(0)) and not has_other_attribution(m.group(0))
    ]


def is_agent_text(text: str) -> bool:
    return bool(H7_LINE.search(text)) or has_other_attribution(text)


def is_agent_account(pr: dict) -> bool:
    """A pull request opened by a bot account that is not a known non-agent."""
    return is_agent_user(pr.get("user"))


def is_agent_user(user: dict | None) -> bool:
    """A bot account (by `[bot]` suffix, type Bot or a known agent login)
    that is not a known non-agent."""
    login = (user or {}).get("login") or ""
    if not login or login in NOT_AGENTS:
        return False
    return login.lower().endswith("[bot]") or (user or {}).get("type") == "Bot" or login.lower() in AGENT_LOGINS


def is_agent_email(c: dict) -> bool:
    """A commit whose git author has a known agent's address, whatever
    GitHub account it is linked to (none, often)."""
    email = (((c.get("commit") or {}).get("author") or {}).get("email") or "").strip()
    return bool(email) and has_other_attribution(f"Co-authored-by: x <{email}>")


def is_not_agent_bot(c: dict) -> bool:
    """A commit whose GitHub author is a bot that is not a coding agent."""
    return ((c.get("author") or {}).get("login") or "") in NOT_AGENTS


def same_repo(pr: dict) -> bool:
    """Whether the pull request's branch is in its base's repo: a fork may
    name its branch anything, so only then does a branch name count."""
    head = (((pr.get("head") or {}).get("repo")) or {}).get("full_name")
    base = (((pr.get("base") or {}).get("repo")) or {}).get("full_name")
    return bool(head) and head == base


def is_dispatch(pr: dict) -> bool:
    """A pull request the Dispatch bot opened, one on a dispatch/<n> branch
    of this repo, or the Dispatch agent's fallback from a fork: on
    dispatch/<n>, titled "[Dispatch #<n>]", with the run markers."""
    if pr["user"]["login"] == "h7-dispatch[bot]":
        return True
    branch = DISPATCH.match(pr["head"]["ref"])
    if not branch:
        return False
    if same_repo(pr):
        return True
    body = pr.get("body") or ""
    title = pr.get("title") or ""
    return title.startswith(f"[Dispatch #{branch.group(1)}]") and all(marker in body for marker in DISPATCH_RUN)


def is_release(pr: dict) -> bool:
    """A release pull request brings staging's merged work into master, and
    its back-merge brings the release commit into staging."""
    base = (pr.get("base") or {}).get("ref")
    head = pr["head"]["ref"]
    if not same_repo(pr):
        return False
    return (base == "master" and bool(RELEASE.match(head))) or (base == "staging" and bool(BACK_MERGE.match(head)))


def is_integration(pr: dict) -> bool:
    """A release, back-merge or sync pull request (from a long-lived branch,
    such as "Merge staging into v2"): a bot or a maintainer writes its
    description, and only its commits not yet on a long-lived branch are new."""
    return is_release(pr) or (same_repo(pr) and pr["head"]["ref"] in LONG_LIVED)


def warnings(
    pr: dict, commits: list[dict], inherited: set[str] | frozenset[str] = frozenset(), total: int | None = None
) -> list[str]:
    """The warnings for a pull request (the REST API's shapes). `inherited`
    holds the SHAs of its commits already on a long-lived branch; `total`
    is how many commits it has (default: the pull request's count)."""
    if is_dispatch(pr):
        return []
    found = []
    total = pr.get("commits") if total is None else total
    if isinstance(total, int) and len(commits) < total:
        # Said on every pull request: the unread commits may be an agent's.
        found.append(f"Only {len(commits)} of {total} commits could be read; the rest are not checked.")
    # A sync or release description is not an agent's.
    body = "" if is_integration(pr) else visible(pr.get("body") or "")
    # Read like a commit message: a folded co-author line counts.
    body_text, body_fold = unfolded(body), folded_lines(body)
    own = [
        c for c in commits
        if len(c.get("parents", [])) <= 1 and c.get("sha") not in inherited and not is_not_agent_bot(c)
    ]
    messages = [c["commit"]["message"] or "" for c in own]
    # Folded trailers read as one line, as git reads them; a co-author line
    # folded into another trailer is still shown, though git sees none.
    texts = [unfolded(m) for m in messages]
    folds = [folded_lines(m) for m in messages]
    # A line quoted in a commit's code block ("```") marks nothing.
    shown = [visible(m) for m in messages]
    marks = [body_text, body_fold, *(unfolded(m) for m in shown), *(folded_lines(m) for m in shown)]
    bot_commit = any(is_agent_user(c.get("author")) or is_agent_email(c) for c in own)
    if not is_agent_account(pr) and not bot_commit and not any(is_agent_text(t) for t in marks):
        return found
    for c, message, text, fold in zip(own, messages, texts, folds):
        name = f"Commit {c['sha'][:7]} ({message.splitlines()[0] if message else ''})"
        if not commit_has_trailer(message):
            if any(is_trailer(line) for line in message.splitlines()):
                found.append(f"{name} has the h7-agent line outside its final trailer block. Put it last, after a blank line: {TRAILER}")
            else:
                found.append(f"{name} has no h7-agent trailer. End it, after a blank line, with: {TRAILER}")
        for line in dict.fromkeys(malformed(text) + malformed(fold)):
            found.append(f"{name} has a malformed h7-agent line: {line}. Use exactly: {TRAILER}")
        if has_other_attribution(text) or has_other_attribution(fold):
            found.append(f"{name} carries another assistant's attribution. Remove it: the h7-agent line is the only one.")
        for line in dict.fromkeys(other_co_authors(text) + other_co_authors(fold)):
            found.append(f"{name} has another co-author line: {line}. Agent commits carry only the h7-agent line.")
    if is_integration(pr):
        return found
    if not body_has_trailer(body):
        found.append(f"The pull request description has no h7-agent trailer. End it with: {TRAILER}")
    for line in dict.fromkeys(malformed(body_text) + malformed(body_fold)):
        found.append(f"The pull request description has a malformed h7-agent line: {line}. Use exactly: {TRAILER}")
    if has_other_attribution(body_text) or has_other_attribution(body_fold):
        found.append("The pull request description carries another assistant's attribution. Remove it: the h7-agent line is the only one.")
    for line in dict.fromkeys(other_co_authors(body_text) + other_co_authors(body_fold)):
        found.append(f"The pull request description has another co-author line: {line}. It carries only the h7-agent line.")
    return found


def annotate(found: list[str]) -> list[str]:
    """GitHub Actions warning lines for `found`."""
    escape = lambda s: s.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    return [f"::warning title={TITLE}::{escape(w)}" for w in found]


def gh_json(*args: str):
    done = subprocess.run(
        ["gh", *args], capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120
    )
    if done.returncode != 0:
        raise RuntimeError((done.stderr or "").strip() or f"gh {' '.join(args)} failed")
    return json.loads(done.stdout or "")


def compare(repo: str, base: str, head: str) -> list[dict] | None:
    """The commits on `head` that `base` lacks, every page of them; None
    when they cannot all be read (no such branch, an error, a cut list)."""
    try:
        pages = gh_json("api", "--paginate", "--slurp", f"repos/{repo}/compare/{base}...{head}?per_page=100")
    except (RuntimeError, ValueError, OSError, subprocess.TimeoutExpired):
        return None
    if not pages or not isinstance(pages[0], dict):
        return None
    commits = [c for page in pages for c in page.get("commits") or []]
    if len({c.get("sha") for c in commits}) < (pages[0].get("ahead_by") or 0):
        return None
    return commits


def pr_commits(repo: str, pr: dict, listed: list[dict]) -> tuple[list[dict], int | None, bool]:
    """The pull request's commits: `listed` (its commits endpoint, at most
    250), or, for an integration pull request or a cut list, a compare of
    its base with its head. Returns them, how many there are (None: the
    pull request's count) and whether they were read at its head SHA."""
    head = (pr.get("head") or {}).get("sha")
    base = (pr.get("base") or {}).get("ref")
    total = pr.get("commits")
    cut = isinstance(total, int) and len(listed) < total
    if head and base and (cut or is_integration(pr)):
        compared = compare(repo, base, head)
        if compared is not None:
            return compared, len(compared), True
    return listed, None, False


def inherited_shas(repo: str, pr: dict, commits: list[dict], at_head: bool = False) -> set[str]:
    """The SHAs of `commits` already on a long-lived branch other than the
    pull request's base: those the branch lacks are listed by a compare.
    `at_head`: `commits` were read at the pull request's head SHA."""
    head = (pr.get("head") or {}).get("sha")
    base = (pr.get("base") or {}).get("ref")
    # A push between reading the pull request and its commits: exempt nothing.
    if not head or not commits or not (at_head or commits[-1].get("sha") == head):
        return set()
    shas: set[str] = set()
    for branch in LONG_LIVED:
        if branch == base:
            continue
        ahead = compare(repo, branch, head)
        # No such branch: nothing is on it. A partial list would exempt new commits.
        if ahead is None:
            continue
        ahead_shas = {c.get("sha") for c in ahead}
        shas |= {c["sha"] for c in commits if c.get("sha") not in ahead_shas}
    return shas


def main(argv: list[str]) -> int:
    if len(argv) != 1 or not argv[0].isdigit():
        print("usage: coauthor_check.py <pr-number>", file=sys.stderr)
        return 2
    # Warnings quote commit subjects: never fail on a console that cannot
    # print them (Windows code pages).
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    except (AttributeError, ValueError, OSError):
        pass
    repo = os.environ.get("GITHUB_REPOSITORY") or "hkfe/h7"
    number = argv[0]
    try:
        pr = gh_json("api", f"repos/{repo}/pulls/{number}")
        pages = gh_json("api", "--paginate", "--slurp", f"repos/{repo}/pulls/{number}/commits?per_page=100")
    except (RuntimeError, ValueError, OSError, subprocess.TimeoutExpired) as error:
        for line in annotate([f"Could not read the pull request: {error}"]):
            print(line)
        return 0
    commits, total, at_head = pr_commits(repo, pr, [c for page in pages for c in page])
    found = warnings(pr, commits, total=total)
    if found:
        # Exempting commits already on a long-lived branch only drops
        # warnings: compare with those branches only when there are some.
        found = warnings(pr, commits, inherited_shas(repo, pr, commits, at_head), total)
    for line in annotate(found):
        print(line)
    if not found:
        print("No missing h7-agent trailers.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
