"""Writes the UI component schema: protocol/rust/src/view/components.v2.json
and its TypeScript mirror clients/tui/src/view/components.v2.ts (design
spec 6.2, 12.2, 12.3 #1). The wire stays one generic Node; this data says
which components there are and what props each takes, for client caps and
the renderer's prop validation.

The `.v2` names sit beside the hand-written components.json/.ts the server
and the TUI read today (the wire's props); they take those names once the
renderer reads this schema.

A component is a field of `declare extern type UI` typed
`(props: <Props>) -> Node` (or `<Props>?`). Its props are the fields of
<Props>, an intersection of record literals and declared types, in order.
Each prop has a kind:

    state     CanBeState<T>: a value or a live one
    value     Value<T>: two-way, the client edits it
    event     a function: the client sends an event back
    node      Node
    children  Children
    static    anything else, sent once as data

Python 3.11 or newer, standard library only.
"""

from __future__ import annotations

import json
import re

from emit_common import doc_text
from gen import Api, ApiError
from luau_subset import STRING, Field, TypeDecl, parse

JSON_PATH = "protocol/rust/src/view/components.v2.json"
TS_PATH = "clients/tui/src/view/components.v2.ts"
COMPONENT = re.compile(r"^\(props: (\w+)\??\) -> Node$")
NAME = re.compile(r"^[A-Za-z_]\w*$")
ORIGIN = "devtools/apigen from apis/ui/"


def _parts(definition: str) -> list[str]:
    """definition split at its top-level `&`, comments kept with their part."""
    parts, start, level, j = [], 0, 0, 0
    while j < len(definition):
        if s := STRING.match(definition, j):
            j = s.end()
            continue
        if definition.startswith("--", j):
            end = definition.find("\n", j)
            j = len(definition) if end < 0 else end
            continue
        c = definition[j]
        if c in "({[<":
            level += 1
        elif c in ")}]>" and not definition.startswith("->", j - 1):
            level -= 1
        elif c == "&" and level == 0:
            parts.append(definition[start:j])
            start = j + 1
        j += 1
    parts.append(definition[start:])
    return [p.strip() for p in parts]


def _rhs(decl: TypeDecl) -> str:
    head = f"export type {decl.name}{decl.generics}"
    rest = decl.source.lstrip()[len(head):]
    return rest[rest.index("=") + 1:]


def _bare(ty: str) -> str:
    ty = ty[:-1] if ty.endswith("?") else ty
    while ty.startswith("(") and _wraps(ty):
        ty = ty[1:-1].strip()
    return ty


def _wraps(ty: str) -> bool:
    """The bracket ty opens with closes at its end."""
    bare = STRING.sub('""', ty).replace("->", "  ")
    level = 0
    for j, c in enumerate(bare):
        if c in "({[":
            level += 1
        elif c in ")}]":
            level -= 1
            if level == 0:
                return j == len(bare) - 1
    return False


def kind(ty: str) -> str:
    if ty.startswith("CanBeState<"):
        return "state"
    if ty.startswith("Value<"):
        return "value"
    if ty == "Children":
        return "children"
    if ty == "Node":
        return "node"
    if ty.startswith("(") and "->" in ty:
        return "event"
    return "static"


class _Props:
    def __init__(self, api: Api):
        ui = api.service("UI")
        self.types: dict[str, tuple[TypeDecl, str]] = {}
        for mod in [*api.shared, *ui.modules]:
            for decl in mod.types:
                self.types.setdefault(decl.name, (decl, mod.path))

    def fields(self, name: str, top: str, path: str) -> list[Field]:
        decl, _ = self.types[name]
        found = []
        for part in _parts(_rhs(decl)):
            if part.startswith("{"):
                record = parse(f"export type _ = {part}", path).types[0].fields
                if record is None:
                    raise ApiError(f"{path}: {top}: a part of {name} is not a record")
                found += record
            elif NAME.match(part) and part in self.types:
                found += self.fields(part, top, path)
            else:
                raise ApiError(f"{path}: {top}: {part} is not a record or a declared type")
        return found

    def props(self, name: str) -> dict:
        decl, path = self.types[name]
        out: dict[str, dict] = {}
        for f in self.fields(name, name, path):
            if f.name in out:
                raise ApiError(f"{path}: {name}: prop {f.name} twice")
            ty = _bare(f.type)
            out[f.name] = {"type": ty, "required": not f.optional, "kind": kind(ty), "doc": doc_text(f.doc)}
        return out


def schema(api: Api) -> dict | None:
    ui = api.service("UI")
    if ui is None:
        return None
    props = _Props(api)
    components: dict[str, dict] = {}
    for mod in ui.modules:
        for cls in mod.classes:
            if cls.name != "UI":
                continue
            for member in cls.members:
                if member.kind != "field" or not member.signature.endswith("-> Node"):
                    continue
                m = COMPONENT.match(member.signature)
                if m is None:
                    raise ApiError(
                        f"{mod.path}: component {member.name}: write it as (props: <Props>) -> Node,"
                        f" not {member.signature}"
                    )
                if m.group(1) not in props.types:
                    raise ApiError(f"{mod.path}: component {member.name}: props type {m.group(1)} is not declared")
                components[member.name] = {
                    "since": member.doc.since or "",
                    "doc": doc_text(member.doc),
                    "props": props.props(m.group(1)),
                }
    return {"$comment": f"@generated by {ORIGIN}. Do not edit.", "ui": ui.version_text, "components": components}


def typescript(data: dict) -> str:
    q = json.dumps
    names = ", ".join(q(n) for n in data["components"])
    lines = [
        f"// @generated by {ORIGIN}. Do not edit.",
        "// The UI service's components and their props, for the renderer's prop",
        "// validation and the client's caps (design spec 12.2): the same data as",
        f"// {JSON_PATH}.",
        "",
        "/** How a prop's value reaches the client. */",
        'export type PropKind = "static" | "state" | "value" | "event" | "node" | "children"',
        "",
        "export interface PropSchema {",
        "  readonly type: string",
        "  readonly required: boolean",
        "  readonly kind: PropKind",
        "}",
        "",
        "export interface ComponentSchema {",
        "  /** The UI version that added it. */",
        "  readonly since: string",
        "  readonly props: Readonly<Record<string, PropSchema>>",
        "}",
        "",
        f"export const UI_VERSION = {q(data['ui'])}",
        "",
        f"export const COMPONENT_NAMES = [{names}] as const",
        "",
        "export type ComponentName = (typeof COMPONENT_NAMES)[number]",
        "",
        "export const COMPONENT_SCHEMAS: Readonly<Record<ComponentName, ComponentSchema>> = {",
    ]
    for name, comp in data["components"].items():
        lines += [f"  {name}: {{", f"    since: {q(comp['since'])},", "    props: {"]
        for prop, p in comp["props"].items():
            lines.append(f"      {prop}: {{ type: {q(p['type'])}, required: {q(p['required'])}, kind: {q(p['kind'])} }},")
        lines += ["    },", "  },"]
    lines.append("}")
    return "\n".join(lines) + "\n"


def emit(api: Api) -> dict[str, str]:
    data = schema(api)
    if data is None:
        return {}
    return {
        JSON_PATH: json.dumps(data, indent=2, ensure_ascii=False) + "\n",
        TS_PATH: typescript(data),
    }
