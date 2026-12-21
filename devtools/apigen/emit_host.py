"""Writes the Rust half of each hosted service under server/h7-api/src/gen/
(design spec 12.2):

    <key>.rs   the service's records, `trait <Name>Host` (h7-server
               implements it; a missing method is a compile error) and
               `handle`, the read-only table `h7:GetService` returns. Each
               of its functions checks the method's `@scope` on every call,
               then calls the host; a parameter scope is the host's to
               check.
    mod.rs     the modules, `Host` (one variant per hosted service) and
               `HOSTED`.

Only the services in HOSTED get a host so far; the list grows until it is
every service. Luau types map to Rust as rust_type says: numbers, strings,
booleans, optionals, the service's own records and string-literal unions
become Rust types; functions become `mlua::Function`; Json values go
through serde; anything else (handles, futures, errors, generics) stays an
`mlua::Value` for the host to make or read.

Python 3.11 or newer, standard library only.
"""

from __future__ import annotations

import re

from emit_common import RUST_HEADER, doc_text, rust_str, variant
from gen import Api, ApiError, Service
from luau_subset import Doc, Member, TypeDecl

DIR = "server/h7-api/src/gen"
MOD = f"{DIR}/mod.rs"
# The services with a generated host, in any order (the output follows
# apis.toml). Each milestone adds its own. Clipboard is the first with a
# scoped method, so the tests run a scope check through generated glue.
HOSTED = ["Tasks", "Log", "Notify", "Clipboard"]

PRIMITIVES = {"number": "f64", "string": "String", "boolean": "bool"}
JSON = {"JsonObject": "crate::glue::JsonObject", "Json": "crate::glue::Json"}
VALUE = "mlua::Value"
KEYWORDS = set(
    "as async await break const continue crate dyn else enum extern false fn for gen if impl in let loop match mod "
    "move mut pub ref return self static struct super trait true type unsafe use where while abstract become box do "
    "final macro override priv try typeof unsized virtual yield lua grant".split()
)
LITERAL = re.compile(r'^"([^"\\]*)"$')


def _close(text: str, i: int) -> int:
    """The index of the bracket closing the one at text[i]."""
    level = 0
    j = i
    while j < len(text):
        c = text[j]
        if c in "\"'`":
            k = j + 1
            while k < len(text) and text[k] != c:
                k += 2 if text[k] == "\\" else 1
            j = k + 1
            continue
        if text.startswith("->", j):
            j += 2
            continue
        if c in "([{<":
            level += 1
        elif c in ")]}>":
            level -= 1
            if level == 0:
                return j
        j += 1
    return -1


def _split(text: str, sep: str) -> list[str]:
    """text split at sep where no bracket or string is open."""
    parts, start, level, j = [], 0, 0, 0
    while j < len(text):
        c = text[j]
        if c in "\"'`":
            k = j + 1
            while k < len(text) and text[k] != c:
                k += 2 if text[k] == "\\" else 1
            j = k + 1
            continue
        if text.startswith("->", j):
            if sep == "->" and level == 0:
                parts.append(text[start:j].strip())
                start = j + 2
            j += 2
            continue
        if c in "([{<":
            level += 1
        elif c in ")]}>":
            level -= 1
        elif c == sep and level == 0:
            parts.append(text[start:j].strip())
            start = j + 1
        j += 1
    parts.append(text[start:].strip())
    return parts


def _wrapped(text: str) -> bool:
    return text.startswith("(") and _close(text, 0) == len(text) - 1


def _function(text: str) -> bool:
    return len(_split(text, "->")) > 1


class Types:
    """What a service's Rust types may name: its records, and the enums
    made from string-literal unions (name -> words), in the order found."""

    def __init__(self, records: list[str] | None = None):
        self.records = set(records or [])
        self.enums: dict[str, list[str]] = {}


def rust_type(luau: str, types: Types, hint: str = "") -> str:
    """The Rust type of a Luau type in a parameter or record field. A
    string-literal union becomes the enum `hint`, added to types."""
    t = luau.strip()
    if t.endswith("?"):
        return f"Option<{rust_type(t[:-1], types, hint)}>"
    if _function(t):
        return "mlua::Function"
    if _wrapped(t):
        return rust_type(t[1:-1], types, hint)
    union = _split(t, "|")
    if len(union) > 1:
        words = [LITERAL.match(u) for u in union]
        if hint and all(words):
            types.enums.setdefault(hint, [w.group(1) for w in words if w])
            return hint
        return VALUE
    if t in PRIMITIVES:
        return PRIMITIVES[t]
    if LITERAL.match(t):
        return "String"
    if t in JSON:
        return JSON[t]
    if t in types.records:
        return t
    return VALUE


def rust_return(luau: str, types: Types) -> str:
    t = luau.strip()
    if t == "()":
        return "()"
    if t == "never":
        return "std::convert::Infallible"
    if _wrapped(t) and not _function(t):
        parts = _split(t[1:-1], ",")
        if len(parts) > 1:
            return "(" + ", ".join(rust_type(p, types) for p in parts) + ")"
    return rust_type(t, types)


def snake(name: str) -> str:
    out = re.sub(r"(?<=[a-z0-9])([A-Z])", r"_\1", name)
    out = re.sub(r"(?<=[A-Z])([A-Z][a-z])", r"_\1", out).lower()
    return out + "_" if out in KEYWORDS else out


def _signature(text: str) -> tuple[list[tuple[str, str]], str, bool] | None:
    """A function's (params without self, return, whether self comes
    first), for `(self, a: T): R` and `<G>(self: X, a: T) -> R`; None when
    text is not a function."""
    t = text.strip()
    if t.startswith("<"):
        t = t[_close(t, 0) + 1:].strip()
    if not t.startswith("("):
        return None
    end = _close(t, 0)
    inside, rest = t[1:end], t[end + 1:].strip()
    if rest.startswith(":"):
        ret = rest[1:].strip()
    elif rest.startswith("->"):
        ret = rest[2:].strip()
    else:
        return None
    params, has_self = [], False
    for i, part in enumerate(p for p in _split(inside, ",") if p):
        name, _, ty = part.partition(":")
        name = name.strip()
        if i == 0 and name == "self":
            has_self = True
            continue
        params.append((name, ty.strip()))
    return params, ret, has_self


def _overloads(member: Member) -> list[str]:
    if member.kind == "method":
        return [member.signature]
    return [p[1:-1] if _wrapped(p) else p for p in _split(member.signature, "&")]


class Method:
    def __init__(self, name: str, doc: Doc, params: list[tuple[str, str]], ret: str, scopes: list[str],
                 notes: list[str]):
        self.name = name
        self.doc = doc
        self.params = params
        self.ret = ret
        self.scopes = scopes
        self.notes = notes


def _methods(svc: Service, types: Types) -> list[Method]:
    members: dict[str, list[Member]] = {}
    for cls in svc.classes:
        if cls.name != svc.name:
            continue
        for m in cls.members:
            members.setdefault(m.name, []).append(m)
    out = []
    for name, group in members.items():
        where = f"{svc.name}.{name}"
        sigs = []
        for m in group:
            for text in _overloads(m):
                sig = _signature(text)
                if sig is None or not sig[2]:
                    raise ApiError(f"{svc.key}: {where}: the host emitter binds only methods (a field typed "
                                   f"{m.signature} is not one)")
                sigs.append(sig)
        mapped = [[(n, rust_type(t, types, variant(name) + variant(n))) for n, t in p] for p, _, _ in sigs]
        if all(m == mapped[0] for m in mapped):
            params = [(n if n != "..." else "args", t) for n, t in mapped[0]]
            if any(n == "..." for n, _ in sigs[0][0]):
                params = [p for p in params if p[0] != "args"] + [("args", "mlua::MultiValue")]
        else:
            params = [("args", "mlua::MultiValue")]
        rets = [rust_return(r, types) for _, r, _ in sigs]
        ret = rets[0] if all(r == rets[0] for r in rets) else VALUE
        doc = next((m.doc for m in group if m.doc.text or m.doc.scopes), group[0].doc)
        scopes, notes = [], []
        for m in group:
            for text in m.doc.scopes:
                word, _, rest = text.partition(" ")
                if rest or "." in word:
                    if text not in notes:
                        notes.append(text)
                elif word in svc.params:
                    # A parameter (spec 4.5) is checked against the call's
                    # arguments, which only the host understands.
                    note = f"the {word} the manifest lists"
                    if note not in notes:
                        notes.append(note)
                elif word not in svc.scopes:
                    raise ApiError(f"{svc.key}/{svc.name}.d.luau: {where}: @scope {word} is not a scope of {svc.name}")
                elif word not in scopes:
                    scopes.append(word)
        out.append(Method(name, doc, params, ret, scopes, notes))
    return out


def _doc(doc: Doc, indent: str) -> list[str]:
    text = doc_text(doc)
    return [f"{indent}///{(' ' + line) if line else ''}" for line in text.split("\n")] if text else []


def _records(svc: Service) -> list[TypeDecl]:
    return [t for t in svc.types if t.fields is not None and not t.generics and all(not f.name.startswith("[")
                                                                                   for f in t.fields)]


def _record(t: TypeDecl, types: Types) -> list[str]:
    fields = [(f, snake(f.name), rust_type(f.type, types, t.name + variant(f.name))) for f in t.fields or []]
    out = [*_doc(t.doc, ""), "#[derive(Debug, Clone)]", f"pub struct {t.name} {{"]
    for f, rname, rtype in fields:
        out += [*_doc(f.doc, "    "), f"    pub {rname}: {rtype},"]
    out += [
        "}",
        "",
        f"impl mlua::FromLua for {t.name} {{",
        "    fn from_lua(value: mlua::Value, _lua: &mlua::Lua) -> mlua::Result<Self> {",
        "        let mlua::Value::Table(table) = value else {",
        f"            return Err(crate::error::bad_argument({rust_str(f'{t.name} must be a table')}));",
        "        };",
        "        Ok(Self {",
        *[f"            {rname}: crate::glue::field(&table, {rust_str(t.name)}, {rust_str(f.name)})?,"
          for f, rname, _ in fields],
        "        })",
        "    }",
        "}",
        "",
        f"impl mlua::IntoLua for {t.name} {{",
        "    fn into_lua(self, lua: &mlua::Lua) -> mlua::Result<mlua::Value> {",
        "        let table = lua.create_table()?;",
        *[f"        table.set({rust_str(f.name)}, self.{rname})?;" for f, rname, _ in fields],
        "        Ok(mlua::Value::Table(table))",
        "    }",
        "}",
    ]
    return out


def _enum(name: str, words: list[str]) -> list[str]:
    for w in words:
        if not re.fullmatch(r"[A-Za-z][A-Za-z0-9_-]*", w):
            raise ApiError(f"{name}: the literal {w!r} cannot name a Rust variant")
    choices = ", ".join(f'"{w}"' for w in words)
    return [
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        f"pub enum {name} {{",
        *[f"    {variant(w)}," for w in words],
        "}",
        "",
        f"impl {name} {{",
        "    /// Its word in Luau.",
        "    pub fn as_str(self) -> &'static str {",
        "        match self {",
        *[f"            {name}::{variant(w)} => {rust_str(w)}," for w in words],
        "        }",
        "    }",
        "}",
        "",
        f"impl mlua::FromLua for {name} {{",
        "    fn from_lua(value: mlua::Value, lua: &mlua::Lua) -> mlua::Result<Self> {",
        "        let word = <String as mlua::FromLua>::from_lua(value, lua)?;",
        "        match word.as_str() {",
        *[f"            {rust_str(w)} => Ok({name}::{variant(w)})," for w in words],
        f"            _ => Err(crate::error::bad_argument(format!({rust_str('{word:?} is not one of ' + choices)}))),",
        "        }",
        "    }",
        "}",
        "",
        f"impl mlua::IntoLua for {name} {{",
        "    fn into_lua(self, lua: &mlua::Lua) -> mlua::Result<mlua::Value> {",
        "        mlua::IntoLua::into_lua(self.as_str(), lua)",
        "    }",
        "}",
    ]


def _service(svc: Service) -> str:
    records = _records(svc)
    types = Types([t.name for t in records])
    methods = _methods(svc, types)
    body: list[str] = []
    for t in records:
        body += _record(t, types) + [""]
    for name, words in types.enums.items():
        body += _enum(name, words) + [""]
    trait = [
        f"/// What H7 does for `h7:GetService(\"{svc.name}\")`: h7-server",
        "/// implements it. `grant` is the calling plugin's.",
        f"pub trait {svc.name}Host: Send + Sync {{",
    ]
    glue = [
        f"/// The read-only table `h7:GetService(\"{svc.name}\")` returns. Each function",
        "/// checks its method's scopes, then calls the host.",
        f"pub fn handle(lua: &mlua::Lua, host: Arc<dyn {svc.name}Host>, grant: Arc<Grant>) -> mlua::Result<mlua::Table> {{",
        "    let methods = lua.create_table()?;",
        "    let me = methods.to_pointer() as usize;",
    ]
    for i, m in enumerate(methods):
        rname = snake(m.name)
        args = "".join(f", {snake(n) if n != 'args' else n}: {t}" for n, t in m.params)
        if i:
            trait.append("")
        trait += _doc(m.doc, "    ")
        if m.scopes:
            trait.append(f"    /// Needs {', '.join(f'`{s}`' for s in m.scopes)}: checked before this is called.")
        for note in m.notes:
            trait.append(f"    /// The host checks: {note}.")
        trait.append(f"    fn {rname}(&self, lua: &mlua::Lua, grant: &Grant{args}) -> mlua::Result<{m.ret}>;")
        names = [snake(n) if n != "args" else n for n, _ in m.params]
        types = [t for _, t in m.params]
        pattern = f"(this, {', '.join(names)}): (mlua::Value, {', '.join(types)})" if names else "this: mlua::Value"
        call = f"host.{rname}(lua, &grant{''.join(', ' + n for n in names)})"
        glue += [
            "    {",
            "        let (host, grant) = (Arc::clone(&host), Arc::clone(&grant));",
            f"        let f = lua.create_function(move |lua, {pattern}| {{",
            f"            crate::glue::receiver(&this, me, SERVICE, {rust_str(m.name)})?;",
            *[f"            grant.require(SERVICE, {rust_str(s)})?;" for s in m.scopes],
            *([f"            match {call} {{",
               "                Ok(never) => match never {},",
               "                Err(err) => Err::<(), mlua::Error>(err),",
               "            }"] if m.ret == "std::convert::Infallible" else [f"            {call}"]),
            "        })?;",
            f"        methods.set({rust_str(m.name)}, f)?;",
            "    }",
        ]
    trait.append("}")
    glue += ["    methods.set_readonly(true);", "    Ok(methods)", "}"]
    head = [
        RUST_HEADER.rstrip("\n"),
        f"//! {svc.name} {svc.version_text}: its host trait and the table",
        f"//! `h7:GetService(\"{svc.name}\")` returns (apis/{svc.key}/).",
        "",
        "use std::sync::Arc;",
        "",
        "use crate::grant::Grant;",
        "",
        f"/// What `h7:GetService` takes.",
        f"pub const SERVICE: &str = {rust_str(svc.name)};",
        "",
        "/// Its methods, in apis/ order: the table holds exactly these.",
        "pub const METHODS: &[&str] = &[" + ", ".join(rust_str(m.name) for m in methods) + "];",
        "",
    ]
    return "\n".join(head + body + trait + [""] + glue) + "\n"


def _mod(hosted: list[Service]) -> str:
    out = [
        RUST_HEADER.rstrip("\n"),
        "//! The generated half of h7-api: the registry, and per hosted service its",
        "//! host trait and the table `h7:GetService` returns.",
        "",
        "use std::sync::Arc;",
        "",
        "use crate::grant::Grant;",
        "",
        "pub mod registry;",
        *[f"pub mod {s.key};" for s in hosted],
        "",
        "/// The services with a host so far, in apis.toml order.",
        "pub const HOSTED: &[&str] = &[" + ", ".join(rust_str(s.name) for s in hosted) + "];",
        "",
        "/// One service's host, as h7-server builds it.",
        "#[derive(Clone)]",
        "pub enum Host {",
        *[f"    {s.name}(Arc<dyn {s.key}::{s.name}Host>)," for s in hosted],
        "}",
        "",
        "impl Host {",
        "    /// The service's name: `Tasks`.",
        "    pub fn name(&self) -> &'static str {",
        "        match self {" if hosted else "        match *self {",
        *[f"            Host::{s.name}(_) => {s.key}::SERVICE," for s in hosted],
        "        }",
        "    }",
        "",
        "    /// Its methods, in apis/ order.",
        "    pub fn methods(&self) -> &'static [&'static str] {",
        "        match self {" if hosted else "        match *self {",
        *[f"            Host::{s.name}(_) => {s.key}::METHODS," for s in hosted],
        "        }",
        "    }",
        "",
        "    /// The table `h7:GetService` returns to the plugin `grant` belongs to.",
        "    pub fn handle(&self, lua: &mlua::Lua, grant: Arc<Grant>) -> mlua::Result<mlua::Table> {",
        "        match self {" if hosted else "        match *self {",
        *[f"            Host::{s.name}(host) => {s.key}::handle(lua, Arc::clone(host), grant)," for s in hosted],
        "        }",
        "    }",
        "}",
    ]
    return "\n".join(out) + "\n"


def emit(api: Api) -> dict[str, str]:
    # A name apis/ lacks is skipped: a fixture apis/ hosts none of the real
    # ones. The tests check every name is a real service.
    hosted = [s for s in api.services if s.name in HOSTED]
    files = {MOD: _mod(hosted)}
    for svc in hosted:
        files[f"{DIR}/{svc.key}.rs"] = _service(svc)
    return files

