"""Reads the subset of Luau definition files (.d.luau) that apis/ uses.

A file holds, at the top level, only these statements, each with the
`---` doc comment lines just above it:

    export type Name<G> = <type>          (may span lines; a line starting
                                           with `|` or `&` continues it)
    declare extern type Name with         (members until `end`)
        function Method(self, ...): R     a method; overloads repeat the name
        [read|write] Field: <type>        a field (may span lines)
    end
    declare function name(...): R         a global function
    declare name: <type>                  a global value

Anything else is refused with the file and line, so a construct the
generators do not understand cannot slip through. Doc lines are text and
tags: `@since X.Y`, `@scope <text>` (repeatable), `@signal`,
`@deprecated <why>`. This grows the doc-comment reading of
tools/gen_plugin_docs.py (the v1 reference) to the v2 layout.

Python 3.11 or newer, standard library only.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field

# A string literal (any of Luau's three quotes) or the start of a comment.
TOKEN = re.compile(r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|`(?:\\.|[^`\\])*`|--')
STRING = re.compile(r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|`(?:\\.|[^`\\])*`')
NAME = r"[A-Za-z_]\w*"
EXPORT = re.compile(rf"^export type ({NAME})(<.*?>)?\s*=\s*(.*)$")
CLASS = re.compile(rf"^declare extern type ({NAME}) with$")
GLOBAL_FUNCTION = re.compile(rf"^declare function ({NAME})\s*(.*)$")
GLOBAL_VALUE = re.compile(rf"^declare ({NAME})\s*:\s*(.*)$")
METHOD = re.compile(rf"^function ({NAME})\s*(\(.*)$")
FIELD = re.compile(rf"^(?:(read|write)\s+)?({NAME})\s*:\s*(.+)$")
INDEXER = re.compile(r"^\[(.+?)\]\s*:\s*(.+)$")
TAGS = {"@since", "@scope", "@signal", "@deprecated"}


class ParseError(Exception):
    """A statement outside the subset, or an unclosed one: "path:line: why"."""


@dataclass
class Doc:
    text: list[str] = field(default_factory=list)
    since: str | None = None
    scopes: list[str] = field(default_factory=list)
    signal: bool = False
    deprecated: str | None = None

    def add(self, line: str) -> None:
        """Adds one doc line (without its `---`); ValueError on an unknown tag.
        A text line keeps its indent, so lists and aligned tables survive."""
        if not line.strip().startswith("@"):
            self.text.append(line.rstrip())
            return
        tag, _, rest = line.strip().partition(" ")
        rest = rest.strip()
        if tag not in TAGS:
            raise ValueError(f"unknown doc tag {tag}")
        if tag == "@since":
            self.since = rest or None
        elif tag == "@scope":
            self.scopes.append(rest)
        elif tag == "@signal":
            self.signal = True
        else:
            self.deprecated = rest or "deprecated"


@dataclass
class Field:
    """One field of a record type: `name` is `[K]` for an indexer."""
    name: str
    type: str
    optional: bool
    access: str | None
    doc: Doc


@dataclass
class TypeDecl:
    name: str
    generics: str
    definition: str
    # The fields when the type is a table literal of fields, else None.
    fields: list[Field] | None
    doc: Doc
    line: int
    source: str


@dataclass
class Member:
    name: str
    kind: str  # "method" or "field"
    # A method's text after its name, a field's type; normalized.
    signature: str
    access: str | None
    doc: Doc
    line: int


@dataclass
class ClassDecl:
    name: str
    members: list[Member]
    doc: Doc
    line: int


@dataclass
class Global:
    name: str
    kind: str  # "function" or "value"
    signature: str
    doc: Doc
    line: int


@dataclass
class Module:
    path: str
    # The file as read, for the bundles.
    text: str = ""
    types: list[TypeDecl] = field(default_factory=list)
    classes: list[ClassDecl] = field(default_factory=list)
    globals: list[Global] = field(default_factory=list)


def strip_comment(line: str) -> str:
    """line without its comment; strings are kept."""
    for m in TOKEN.finditer(line):
        if m.group() == "--":
            return line[:m.start()]
    return line


def depth(code: str) -> int:
    """Brackets opened minus closed in code (comments already stripped)."""
    bare = STRING.sub('""', code)
    return sum(bare.count(c) for c in "({[") - sum(bare.count(c) for c in ")}]")


def _normalize_code(code: str) -> str:
    code = re.sub(r"\s*->\s*", " -> ", code)
    code = re.sub(r"\s*,\s*", ", ", code)
    code = re.sub(r"\s*:\s*", ": ", code)
    code = re.sub(r"([(\[{])\s+", r"\1", code)
    code = re.sub(r"\s+([)\]}])", r"\1", code)
    return re.sub(r",\s*([)\]}])", r"\1", code)


def normalize(code: str) -> str:
    """One spelling for a type or signature: comments dropped, whitespace
    collapsed, no space inside brackets, no trailing comma. Strings are kept
    as written."""
    code = " ".join(strip_comment(line) for line in code.splitlines())
    out, last = [], 0
    for m in STRING.finditer(code):
        out.append(_normalize_code(re.sub(r"\s+", " ", code[last:m.start()])))
        out.append(m.group())
        last = m.end()
    out.append(_normalize_code(re.sub(r"\s+", " ", code[last:])))
    return "".join(out).strip()


class _Parser:
    def __init__(self, text: str, path: str):
        self.lines = text.splitlines()
        self.path = path
        self.module = Module(path, text)

    def fail(self, line: int, why: str) -> ParseError:
        return ParseError(f"{self.path}:{line}: {why}")

    def doc_line(self, doc: Doc, i: int) -> None:
        try:
            body = self.lines[i].strip()[3:]
            doc.add(body[1:] if body.startswith(" ") else body)
        except ValueError as err:
            raise self.fail(i + 1, str(err)) from None

    def statement(self, i: int, what: str) -> tuple[list[str], int]:
        """The lines from i until its brackets close; the index after."""
        start = i
        body = [self.lines[i]]
        level = depth(strip_comment(self.lines[i]))
        i += 1
        while level > 0:
            if i >= len(self.lines):
                raise self.fail(start + 1, f"unclosed {what}")
            body.append(self.lines[i])
            level += depth(strip_comment(self.lines[i]))
            i += 1
        return body, i

    def parse(self) -> Module:
        doc = Doc()
        i = 0
        while i < len(self.lines):
            line = self.lines[i].strip()
            if not line:
                doc = Doc()
                i += 1
            elif line.startswith("---"):
                self.doc_line(doc, i)
                i += 1
            elif line.startswith("--"):
                i += 1
            elif m := EXPORT.match(line):
                i = self.export(i, m, doc)
                doc = Doc()
            elif m := CLASS.match(line):
                i = self.extern(i, m.group(1), doc)
                doc = Doc()
            elif line.startswith("declare "):
                i = self.declare(i, line, doc)
                doc = Doc()
            else:
                raise self.fail(i + 1, f"expected export type, declare extern type or declare: {line}")
        return self.module

    def export(self, i: int, m: re.Match, doc: Doc) -> int:
        start = i
        name = m.group(1)
        lines = [self.lines[i]]
        level = depth(strip_comment(m.group(3)))
        open_ended = not strip_comment(m.group(3)).strip()
        i += 1
        while i < len(self.lines):
            nxt = self.lines[i].strip()
            if not (level > 0 or open_ended or self.continues(i)):
                break
            if nxt and not nxt.startswith("--"):
                open_ended = False
            lines.append(self.lines[i])
            level += depth(strip_comment(self.lines[i]))
            i += 1
        if level > 0 or open_ended:
            raise self.fail(start + 1, f"unclosed type {name}")
        # The definition: everything after the `=` that follows the
        # generics (a generic default has its own `=`).
        body_lines = [self.lines[start].lstrip()[m.start(3):], *lines[1:]]
        definition = normalize("\n".join(body_lines))
        fields = self.record(body_lines, start + 1, definition)
        self.module.types.append(TypeDecl(name, m.group(2) or "", definition, fields, doc, start + 1, "\n".join(lines)))
        return i

    def continues(self, i: int) -> bool:
        """Line i, or the first code line after the comments from i, starts
        with `|` or `&`: the type above goes on."""
        while i < len(self.lines) and self.lines[i].strip().startswith("--"):
            i += 1
        return i < len(self.lines) and self.lines[i].strip().startswith(("|", "&"))

    def record(self, body_lines: list[str], first_line: int, definition: str) -> list[Field] | None:
        """The fields of a `{ ... }` type, or None when it is not one."""
        if not definition.startswith("{") or not _closes_at_end(definition):
            return None
        # Code characters with the line each came from; doc lines by number.
        chars: list[tuple[str, int]] = []
        docs: dict[int, str] = {}
        for n, raw in enumerate(body_lines, first_line):
            if raw.strip().startswith("---"):
                docs[n] = raw.strip()[3:].strip()
                continue
            chars.extend((c, n) for c in strip_comment(raw) + "\n")
        text = "".join(c for c, _ in chars)
        open_at = text.index("{")
        pieces: list[tuple[str, int]] = []
        level, start, j = 0, open_at + 1, open_at
        while j < len(text):
            if s := STRING.match(text, j):
                j = s.end()
                continue
            c = text[j]
            if c in "({[":
                level += 1
            elif c in ")}]":
                level -= 1
                if level == 0:
                    pieces.append((text[start:j], start))
                    break
            elif c == "," and level == 1:
                pieces.append((text[start:j], start))
                start = j + 1
            j += 1
        fields = []
        for piece, offset in pieces:
            code = normalize(piece)
            if not code:
                continue
            lead = offset + len(piece) - len(piece.lstrip())
            line = chars[lead][1]
            doc = Doc()
            above = line - 1
            while above in docs:
                above -= 1
            for k in range(above + 1, line):
                try:
                    doc.add(docs[k])
                except ValueError as err:
                    raise self.fail(k, str(err)) from None
            if m := FIELD.match(code):
                ty = m.group(3)
                fields.append(Field(m.group(2), ty, _optional(ty), m.group(1), doc))
            elif m := INDEXER.match(code):
                fields.append(Field(f"[{m.group(1)}]", m.group(2), True, None, doc))
            else:
                return None
        return fields

    def extern(self, i: int, name: str, doc: Doc) -> int:
        start = i
        cls = ClassDecl(name, [], doc, start + 1)
        member_doc = Doc()
        i += 1
        while i < len(self.lines):
            line = self.lines[i].strip()
            if strip_comment(line).strip() == "end":
                self.module.classes.append(cls)
                return i + 1
            if not line:
                member_doc = Doc()
                i += 1
                continue
            if line.startswith("---"):
                self.doc_line(member_doc, i)
                i += 1
                continue
            if line.startswith("--"):
                i += 1
                continue
            at = i + 1
            body, i = self.statement(i, f"member of {name}")
            code = normalize("\n".join(body))
            if m := METHOD.match(code):
                cls.members.append(Member(m.group(1), "method", m.group(2), None, member_doc, at))
            elif m := FIELD.match(code):
                cls.members.append(Member(m.group(2), "field", m.group(3), m.group(1), member_doc, at))
            else:
                raise self.fail(at, f"expected a member of {name}: {line}")
            member_doc = Doc()
        raise self.fail(start + 1, f"unclosed declare extern type {name}")

    def declare(self, i: int, line: str, doc: Doc) -> int:
        at = i + 1
        body, i = self.statement(i, "declare")
        code = normalize("\n".join(body))
        if m := GLOBAL_FUNCTION.match(code):
            self.module.globals.append(Global(m.group(1), "function", m.group(2), doc, at))
        elif m := GLOBAL_VALUE.match(code):
            self.module.globals.append(Global(m.group(1), "value", m.group(2), doc, at))
        else:
            raise self.fail(at, f"expected declare function or declare <name>: {line}")
        return i


def _closes_at_end(code: str) -> bool:
    """The bracket opened by code's first character closes at its end."""
    bare = STRING.sub('""', code)
    level = 0
    for j, c in enumerate(bare):
        if c in "({[":
            level += 1
        elif c in ")}]":
            level -= 1
            if level == 0:
                return j == len(bare) - 1
    return False


def _optional(ty: str) -> bool:
    return ty.endswith("?") or ty.endswith("| nil")


def parse(text: str, path: str = "<text>") -> Module:
    """The statements of one .d.luau file; ParseError outside the subset."""
    return _Parser(text, path).parse()
