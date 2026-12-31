#!/usr/bin/env python3
"""The code lints outside Rust (error codes spec 14, L5 to L7).

--ts    a "h7/ literal in sdk/ts/src (outside gen/ and testing/) or in
        clients/tui/src, or .startsWith( or .endsWith( on a code (L5).
        Code reads Codes.* and matches with isCode.
--py    a "h7/ literal in packaging/ outside codes.py and the tests (L6).
        Code reads codes.Codes.
--docs  an h7/<name> in docs/ (not docs/archive or docs/superpowers) or in
        devtools/docs/types/*.d.luau that is not a registered, renamed or
        retired code (L7).

Comments do not count; nor does a Python docstring. Prints one line per
hit and exits 1 when there is any. Standard library only.
"""

from __future__ import annotations

import argparse
import io
import json
import re
import sys
import tokenize
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ERRORS_JSON = Path("server/services/schema/gen/errors.json")

TS_DIRS = [Path("sdk/ts/src"), Path("clients/tui/src")]
# Generated code, and the SDK's fakes for tests.
TS_EXEMPT = [Path("sdk/ts/src/gen"), Path("sdk/ts/src/testing")]
TS_SUFFIXES = {".ts", ".tsx", ".mts", ".cts"}

PY_DIRS = [Path("packaging")]

DOCS_DIRS = [Path("docs")]
DOCS_EXEMPT = [Path("docs/archive"), Path("docs/superpowers")]
DOCS_TYPES = Path("devtools/docs/types")
DOCS_SUFFIXES = {".md", ".mdx", ".luau"}

# A code literal: a quote, then h7/.
LITERAL = re.compile(r"""["']h7/""")
# A prefix or suffix test on a code: code.startsWith(, e.code?.endsWith(, errCode.startsWith(.
AFFIX = re.compile(r"(?:\bcode|[a-z0-9]Code)\s*\)?\s*\??\.\s*(?:startsWith|endsWith)\s*\(")
# A code named in prose: h7/name, not @h7/client, ~/.h7/x, a URL's /h7/,
# a path h7/wire/v1 or an area's prefix (h7/net_).
DOC_CODE = re.compile(r"(?<![\w/.@~-])h7/([a-z][a-z0-9_]*[a-z0-9])(?![\w/-])")
# The characters after which a / starts a regular expression, not a division.
REGEX_BEFORE = set("(,=:[!&|?{};+-*%<>~^") | {""}


def blank_ts_comments(text: str) -> str:
    """The text with every comment turned into spaces (newlines kept), so a
    code named in a comment is not seen. Strings, templates and regular
    expressions are kept as they are."""
    out = list(text)
    i, n = 0, len(text)
    # The brace depth of each ${ ... } open inside a template.
    templates: list[int] = []
    depth = 0
    last = ""

    def blank(a: int, b: int) -> None:
        for k in range(a, b):
            if out[k] != "\n":
                out[k] = " "

    def skip_string(i: int, quote: str) -> int:
        i += 1
        while i < n and text[i] != quote and text[i] != "\n":
            i += 2 if text[i] == "\\" else 1
        return i + 1

    def skip_template(i: int) -> tuple[int, bool]:
        """From inside a template to its end (False) or to a ${ (True)."""
        while i < n:
            c = text[i]
            if c == "\\":
                i += 2
            elif c == "`":
                return i + 1, False
            elif c == "$" and i + 1 < n and text[i + 1] == "{":
                return i + 2, True
            else:
                i += 1
        return i, False

    while i < n:
        c = text[i]
        if c == "/" and i + 1 < n and text[i + 1] == "/":
            end = text.find("\n", i)
            end = n if end < 0 else end
            blank(i, end)
            i = end
        elif c == "/" and i + 1 < n and text[i + 1] == "*":
            end = text.find("*/", i + 2)
            end = n if end < 0 else end + 2
            blank(i, end)
            i = end
        elif c in "'\"":
            i = skip_string(i, c)
            last = c
        elif c == "`":
            i, opened = skip_template(i + 1)
            if opened:
                templates.append(depth)
                depth += 1
            last = "`"
        elif c == "/" and last in REGEX_BEFORE:
            # A regular expression: to its closing / outside a [class].
            i += 1
            in_class = False
            while i < n and text[i] != "\n":
                ch = text[i]
                if ch == "\\":
                    i += 2
                    continue
                if ch == "[":
                    in_class = True
                elif ch == "]":
                    in_class = False
                elif ch == "/" and not in_class:
                    break
                i += 1
            i += 1
            last = "/re"
        elif c == "{":
            depth += 1
            i += 1
            last = c
        elif c == "}":
            depth -= 1
            if templates and templates[-1] == depth:
                templates.pop()
                i, opened = skip_template(i + 1)
                if opened:
                    templates.append(depth)
                    depth += 1
                last = "`"
            else:
                i += 1
                last = c
        else:
            if not c.isspace():
                # A word or number ends in a letter: what follows is a division.
                last = "w" if (c.isalnum() or c in "_$)]") else c
            i += 1
    return "".join(out)


def ts_hits(text: str) -> list[tuple[int, str]]:
    """L5 in one TypeScript file: (line, what) for each hit."""
    hits = []
    for number, line in enumerate(blank_ts_comments(text).splitlines(), 1):
        if LITERAL.search(line):
            hits.append((number, 'a "h7/ code literal: use Codes.*'))
        if AFFIX.search(line):
            hits.append((number, "a prefix or suffix test on a code: use isCode or the code's class"))
    return hits


def py_hits(text: str) -> list[tuple[int, str]]:
    """L6 in one Python file: (line, what) for each string that starts with h7/."""
    hits = []
    try:
        tokens = list(tokenize.generate_tokens(io.StringIO(text).readline))
    except (tokenize.TokenError, SyntaxError):
        return [(1, "not Python the lint can read")]
    # Python 3.12 and later split an f-string into FSTRING_START, its
    # FSTRING_MIDDLE parts and FSTRING_END; older ones give one STRING.
    fstring_start = getattr(tokenize, "FSTRING_START", None)
    fstring_middle = getattr(tokenize, "FSTRING_MIDDLE", None)
    for i, tok in enumerate(tokens):
        if fstring_start is not None and tok.type == fstring_start:
            # A triple-quoted f-string is prose.
            if tok.string.lstrip("rRbBuUfF")[:3] in ('"""', "'''"):
                continue
            after = tokens[i + 1] if i + 1 < len(tokens) else None
            if after is not None and after.type == fstring_middle and after.string.startswith("h7/"):
                hits.append((tok.start[0], 'a "h7/ code literal: use codes.Codes'))
            continue
        if tok.type != tokenize.STRING:
            continue
        body = tok.string.lstrip("rRbBuUfF")
        # A triple-quoted string is a docstring or prose.
        if body[:3] in ('"""', "'''"):
            continue
        if body[1:].startswith("h7/"):
            hits.append((tok.start[0], 'a "h7/ code literal: use codes.Codes'))
    return hits


def known_codes(root: Path) -> set[str]:
    """Every registered, renamed and retired code."""
    data = json.loads((root / ERRORS_JSON).read_text(encoding="utf-8"))
    return set(data["codes"]) | set(data["renamed"]) | set(data["retired"])


def docs_hits(text: str, known: set[str]) -> list[tuple[int, str]]:
    """L7 in one page or types file: (line, what) for each code H7 does not know."""
    hits = []
    for number, line in enumerate(text.splitlines(), 1):
        for m in DOC_CODE.finditer(line):
            code = f"h7/{m.group(1)}"
            if code not in known:
                hits.append((number, f"{code} is not a registered, renamed or retired code"))
    return hits


def under(path: Path, dirs: list[Path]) -> bool:
    return any(path == d or d in path.parents for d in dirs)


def files(root: Path, dirs: list[Path], suffixes: set[str]) -> list[Path]:
    found = []
    for d in dirs:
        base = root / d
        if base.is_file():
            found.append(d)
            continue
        for p in sorted(base.rglob("*")):
            if p.is_file() and p.suffix in suffixes and "node_modules" not in p.parts:
                found.append(p.relative_to(root))
    return found


def check_ts(root: Path) -> list[str]:
    out = []
    for rel in files(root, TS_DIRS, TS_SUFFIXES):
        if under(rel, TS_EXEMPT) or rel.name.endswith(".d.ts"):
            continue
        for line, what in ts_hits((root / rel).read_text(encoding="utf-8")):
            out.append(f"{rel.as_posix()}:{line}: {what}")
    return out


def is_py_test(rel: Path) -> bool:
    return "tests" in rel.parts or rel.name.startswith("test_")


def check_py(root: Path) -> list[str]:
    out = []
    for rel in files(root, PY_DIRS, {".py"}):
        if rel.name == "codes.py" or is_py_test(rel):
            continue
        for line, what in py_hits((root / rel).read_text(encoding="utf-8")):
            out.append(f"{rel.as_posix()}:{line}: {what}")
    return out


def check_docs(root: Path) -> list[str]:
    known = known_codes(root)
    rels = [r for r in files(root, DOCS_DIRS, DOCS_SUFFIXES) if not under(r, DOCS_EXEMPT)]
    rels += [r for r in files(root, [DOCS_TYPES], {".luau"}) if r.name.endswith(".d.luau")]
    out = []
    for rel in rels:
        for line, what in docs_hits((root / rel).read_text(encoding="utf-8"), known):
            out.append(f"{rel.as_posix()}:{line}: {what}")
    return out


def main(argv: list[str] | None = None, root: Path = ROOT) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--ts", action="store_true", help="L5: TypeScript in the SDK and the TUI")
    parser.add_argument("--py", action="store_true", help="L6: Python in packaging/")
    parser.add_argument("--docs", action="store_true", help="L7: codes named in the docs")
    args = parser.parse_args(argv)
    if not (args.ts or args.py or args.docs):
        parser.error("give --ts, --py or --docs")
    hits = []
    if args.ts:
        hits += check_ts(root)
    if args.py:
        hits += check_py(root)
    if args.docs:
        hits += check_docs(root)
    for hit in hits:
        print(hit)
    if hits:
        print(f"{len(hits)} code lint hit(s): error codes spec 14", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
