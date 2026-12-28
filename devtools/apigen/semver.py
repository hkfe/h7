"""The per-service semver gate (design spec 4.4 and 12.4).

    python devtools/apigen/gen.py semver --base origin/staging

Compares each service in apis/ with the same service at the base ref and
asks for the bump its changes need:

    major   something removed, a signature, type or @signal changed, a
            required field added to a record, a scope or parameter removed,
            a required parameter added, a parameter made required, its
            type changed or one of its values removed
    minor   a member, overload, type, class, optional field, scope,
            optional parameter or parameter value added
    patch   a scope changed: a member's @scope tags, a scope's other
            settings, a parameter made optional, the service's sensitivity
            or depends

A bigger bump than needed is fine; the new version must be the next one
(no skipped versions), CHANGELOG.md must have its `## [x.y.z]` entry, and
what is added must say `@since` the new major.minor.

A version whose CHANGELOG entry on the base reads "unreleased" is still
being written: changes go into it without another bump. The head keeps
every base CHANGELOG entry, and a released one cannot go back to
"unreleased". What that version
added (its @since is the version's major.minor) can change freely. Anything
else is released already, so a change to it can be no bigger than the
unreleased bump itself: a minor version cannot remove a released member.
Scope and parameter changes count as released.

Wording is not a change: doc comments and every `plain` text (the
service's, a scope's or a parameter's) can change without a bump. Shared
files (_shared, _test) belong to no service and are not versioned here.

Python 3.11 or newer, standard library only.
"""

from __future__ import annotations

import argparse
import io
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import gen  # noqa: E402
from gen import Api, ApiError, Service  # noqa: E402
from luau_subset import Doc  # noqa: E402

RANK = {"patch": 1, "minor": 2, "major": 3}


@dataclass
class Change:
    level: str
    what: str
    # For an addition whose @since is checked: its doc.
    doc: Doc | None = None
    # For a change to something that exists: the doc whose @since says
    # when it was added (see the unreleased rule).
    old: Doc | None = None


def _wording(table: dict) -> dict:
    return {k: v for k, v in table.items() if k != "plain"}


def _scopes(old: dict, new: dict) -> list[Change]:
    out = []
    for name in [*old, *(n for n in new if n not in old)]:
        if name not in new:
            out.append(Change("major", f"removed scope {name}"))
        elif name not in old:
            out.append(Change("minor", f"added scope {name}"))
        elif _wording(old[name]) != _wording(new[name]):
            out.append(Change("patch", f"scope {name}"))
    return out


def _params(old: dict, new: dict) -> list[Change]:
    out = []
    for name in [*old, *(n for n in new if n not in old)]:
        a, b = old.get(name), new.get(name)
        if b is None:
            out.append(Change("major", f"removed parameter {name}"))
        elif a is None:
            if b.get("required", False):
                out.append(Change("major", f"added required parameter {name}"))
            else:
                out.append(Change("minor", f"added parameter {name}"))
        elif a.get("type") != b.get("type"):
            out.append(Change("major", f"changed type of parameter {name}"))
        elif b.get("required", False) and not a.get("required", False):
            out.append(Change("major", f"parameter {name} made required"))
        elif any(v not in b.get("values", []) for v in a.get("values", [])):
            out.append(Change("major", f"removed values of parameter {name}"))
        elif any(v not in a.get("values", []) for v in b.get("values", [])):
            out.append(Change("minor", f"added values to parameter {name}"))
        elif _wording(a) != _wording(b):
            out.append(Change("patch", f"parameter {name}"))
    return out


def _released(doc: Doc, outer: Doc) -> Doc:
    """doc when it says @since, else the doc of what holds it."""
    return doc if doc.since else outer


def _types(old: Service, new: Service) -> list[Change]:
    out = []
    before = {t.name: t for t in old.types}
    after = {t.name: t for t in new.types}
    for name in [*before, *(n for n in after if n not in before)]:
        o, n = before.get(name), after.get(name)
        if n is None:
            out.append(Change("major", f"removed type {name}", old=o.doc))
        elif o is None:
            out.append(Change("minor", f"added type {name}", n.doc))
        elif o.generics != n.generics:
            out.append(Change("major", f"changed type {name}", old=o.doc))
        elif o.fields is not None and n.fields is not None:
            of = {f.name: f for f in o.fields}
            nf = {f.name: f for f in n.fields}
            for fname in [*of, *(k for k in nf if k not in of)]:
                a, b = of.get(fname), nf.get(fname)
                if b is None:
                    out.append(Change("major", f"removed {name}.{fname}", old=_released(a.doc, o.doc)))
                elif a is None:
                    if b.optional:
                        out.append(Change("minor", f"added {name}.{fname}", _released(b.doc, n.doc)))
                    else:
                        out.append(Change("major", f"added required {name}.{fname}", old=o.doc))
                elif (a.type, a.access) != (b.type, b.access):
                    out.append(Change("major", f"changed {name}.{fname}", old=_released(a.doc, o.doc)))
        elif o.definition != n.definition:
            out.append(Change("major", f"changed type {name}", old=o.doc))
    return out


def _classes(old: Service, new: Service) -> list[Change]:
    out = []
    before = {c.name: c for c in old.classes}
    after = {c.name: c for c in new.classes}
    for cname in [*before, *(n for n in after if n not in before)]:
        oc, nc = before.get(cname), after.get(cname)
        if nc is None:
            out.append(Change("major", f"removed class {cname}", old=oc.doc))
            continue
        if oc is None:
            # The class's own @since is checked when it has one; each
            # member says @since or takes the class's.
            out.append(Change("minor", f"added class {cname}", nc.doc if nc.doc.since else None))
            for m in nc.members:
                out.append(Change("minor", f"added {cname}.{m.name}", _released(m.doc, nc.doc)))
            continue
        groups: dict[str, tuple[list, list]] = {}
        for m in oc.members:
            groups.setdefault(m.name, ([], []))[0].append(m)
        for m in nc.members:
            groups.setdefault(m.name, ([], []))[1].append(m)
        for name, (om, nm) in groups.items():
            where = f"{cname}.{name}"
            shape = lambda m: (m.kind, m.access, m.signature)  # noqa: E731
            if not nm:
                out.append(Change("major", f"removed {where}", old=_released(om[0].doc, oc.doc)))
            elif not om:
                out.append(Change("minor", f"added {where}", nm[0].doc))
            elif len(om) == len(nm) == 1:
                if shape(om[0]) != shape(nm[0]) or om[0].doc.signal != nm[0].doc.signal:
                    out.append(Change("major", f"changed {where}", old=_released(om[0].doc, oc.doc)))
                elif om[0].doc.scopes != nm[0].doc.scopes:
                    out.append(Change("patch", f"scopes of {where}"))
            else:
                # Overloads by shape, so a reorder is not a change.
                # Each overload has its own doc, so its own @since.
                # Own names: before/after are the class maps the outer
                # loop still reads for the classes after this one.
                old_shapes = {shape(m): m.doc for m in om}
                new_shapes = {shape(m): m.doc for m in nm}
                scopes = False
                for s, doc in old_shapes.items():
                    released = _released(doc, oc.doc)
                    if s not in new_shapes:
                        out.append(Change("major", f"removed {where} {s[2]}", old=released))
                    elif doc.signal != new_shapes[s].signal:
                        out.append(Change("major", f"changed {where} {s[2]}", old=released))
                    elif doc.scopes != new_shapes[s].scopes:
                        scopes = True
                for s, doc in new_shapes.items():
                    if s not in old_shapes:
                        out.append(Change("minor", f"added {where} {s[2]}", doc))
                if scopes:
                    out.append(Change("patch", f"scopes of {where}"))
    return out


def diff(old: Service, new: Service) -> list[Change]:
    """What changed in the service's surface, in a stable order."""
    out = []
    if old.sensitivity != new.sensitivity:
        out.append(Change("patch", "sensitivity"))
    out += _scopes(old.scopes, new.scopes)
    out += _params(old.params, new.params)
    if sorted(old.depends) != sorted(new.depends):
        out.append(Change("patch", "depends"))
    return out + _types(old, new) + _classes(old, new)


def _bump(old: tuple[int, int, int], new: tuple[int, int, int]) -> str | None:
    """The level of old -> new when new is a next version, else None."""
    major, minor, patch = old
    return {
        (major + 1, 0, 0): "major",
        (major, minor + 1, 0): "minor",
        (major, minor, patch + 1): "patch",
    }.get(new)


def _text(v: tuple[int, int, int]) -> str:
    return ".".join(map(str, v))


def _unreleased(svc: Service, changes: list[Change]) -> list[str]:
    """Changes to released things an unreleased version is too small for."""
    major, minor, patch = svc.version
    level = "major" if minor == patch == 0 else "minor" if patch == 0 else "patch"
    own = f"{major}.{minor}"
    return [
        f"{svc.name}: {c.what} needs a {c.level} bump; unreleased {svc.version_text} is a {level} one"
        for c in changes
        if RANK[c.level] > RANK[level] and not (c.old is not None and c.old.since == own)
    ]


def _since(svc: Service, changes: list[Change]) -> list[str]:
    want = f"{svc.version[0]}.{svc.version[1]}"
    return [
        f"{svc.name}: {c.what} says @since {c.doc.since}; it is new in {want}"
        for c in changes
        if c.doc is not None and c.doc.since != want
    ]


def _changelog(svc: Service) -> list[str]:
    if svc.version_text in (svc.changelog or {}):
        return []
    return [f"{svc.name}: {svc.key}/CHANGELOG.md has no ## [{svc.version_text}] entry"]


def _history(old: Service, new: Service) -> list[str]:
    """Base CHANGELOG entries the head dropped or turned back to unreleased."""
    before, after = old.changelog or {}, new.changelog or {}
    out = []
    for version, label in before.items():
        if version not in after:
            out.append(f"{new.name}: {new.key}/CHANGELOG.md dropped its ## [{version}] entry")
        elif label.lower() != "unreleased" and after[version].lower() == "unreleased":
            out.append(f"{new.name}: {new.key}/CHANGELOG.md marks released {version} unreleased again")
    return out


def check(base: Api | None, head: Api) -> list[str]:
    """The problems with head's versions against base (None: no apis/ there)."""
    problems: list[str] = []
    for new in head.services:
        old = base.service(new.name) if base else None
        if old is None:
            if new.version != (head.epoch, 0, 0):
                problems.append(f"{new.name}: a new service starts at {head.epoch}.0.0, not {new.version_text}")
            problems += _changelog(new)
            continue
        changes = diff(old, new)
        problems += _history(old, new)
        if new.version < old.version:
            problems.append(f"{new.name}: version went down, {old.version_text} -> {new.version_text}")
            continue
        whats = "; ".join(c.what for c in changes)
        need = max((c.level for c in changes), key=RANK.__getitem__, default=None)
        if new.version == old.version:
            problems += _changelog(new)
            if (old.changelog or {}).get(old.version_text, "").lower() == "unreleased":
                problems += _unreleased(new, changes)
                problems += _since(new, changes)
            elif need:
                problems.append(f"{new.name}: needs a {need} bump from {old.version_text} ({whats})")
            continue
        level = _bump(old.version, new.version)
        if level is None:
            major, minor, patch = old.version
            nexts = ", ".join(_text(v) for v in [(major + 1, 0, 0), (major, minor + 1, 0), (major, minor, patch + 1)])
            problems.append(f"{new.name}: {old.version_text} -> {new.version_text} skips a version; the next are {nexts}")
            continue
        if need and RANK[level] < RANK[need]:
            problems.append(
                f"{new.name}: needs a {need} bump from {old.version_text}, not {new.version_text} ({whats})")
            continue
        problems += _changelog(new)
        problems += _since(new, changes)
    if base:
        for old in base.services:
            if head.service(old.name) is None:
                problems.append(f"{old.name}: removed; a service cannot be removed in epoch {head.epoch}")
    return problems


class RefError(Exception):
    pass


def _git(root: Path, *args: str) -> bytes:
    run = subprocess.run(["git", "-C", str(root), *args], capture_output=True)
    if run.returncode != 0:
        raise RefError(run.stderr.decode("utf-8", "replace").strip() or f"git {args[0]} failed")
    return run.stdout


def load_ref(root: Path, ref: str, rel: str = "apis") -> Api | None:
    """apis/ as it is at ref, or None when ref has no apis/."""
    try:
        _git(root, "rev-parse", "--verify", "--quiet", f"{ref}^{{commit}}")
    except RefError:
        raise RefError(f"{ref}: not a commit") from None
    if not _git(root, "ls-tree", "-d", ref, "--", rel).strip():
        return None
    data = _git(root, "archive", "--format=tar", ref, "--", rel)
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp)
        with tarfile.open(fileobj=io.BytesIO(data)) as tar:
            for member in tar.getmembers():
                parts = Path(member.name).parts
                if not member.isfile() or ".." in parts or Path(member.name).is_absolute():
                    continue
                target = out.joinpath(*parts)
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(tar.extractfile(member).read())
        _docs_sources(root, ref, out, rel)
        return gen.load(out / rel)


def _docs_sources(root: Path, ref: str, out: Path, rel: str) -> None:
    """The `docs` files the services at ref name, from ref too: they live
    outside apis/ (a docs-only source). One that is not there stays
    missing, and gen.load says so."""
    for toml in sorted((out / rel).glob("*/service.toml")):
        try:
            source = tomllib.loads(toml.read_text(encoding="utf-8")).get("docs")
        except tomllib.TOMLDecodeError:
            continue
        if not isinstance(source, str):
            continue
        parts = Path(source).parts
        if not parts or ".." in parts or Path(source).is_absolute():
            continue
        try:
            data = _git(root, "show", f"{ref}:{Path(source).as_posix()}")
        except RefError:
            continue
        target = out.joinpath(*parts)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="gen.py semver", description="The per-service semver gate.")
    parser.add_argument("--base", required=True, help="the git ref to compare with (origin/staging)")
    parser.add_argument("--root", type=Path, default=gen.ROOT, help="the repo root")
    args = parser.parse_args(argv)
    try:
        base = load_ref(args.root, args.base)
    except RefError as err:
        print(f"semver: {err}")
        return 2
    except ApiError as err:
        print(f"semver: apis/ at {args.base}: {err}")
        return 2
    try:
        head = gen.load(args.root / "apis")
    except ApiError as err:
        print(f"semver: {err}")
        return 1
    if base is None:
        print(f"semver: no apis/ at {args.base}; every service is new")
    problems = check(base, head)
    for line in problems:
        print(line)
    if problems:
        return 1
    print(f"semver: {len(head.services)} services ok against {args.base}")
    return 0
