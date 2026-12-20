"""The per-service semver gate (design spec 4.4 and 12.4).

    python devtools/apigen/gen.py semver --base origin/staging

Compares each service in apis/ with the same service at the base ref and
asks for the bump its changes need:

    major   something removed, a signature or type changed, a required
            field added to a record, a scope or parameter removed
    minor   a member, type, class, optional field, scope or parameter added
    patch   a scope changed: a member's @scope tags, a scope's or
            parameter's settings, the service's sensitivity or depends

A bigger bump than needed is fine; the new version must be the next one
(no skipped versions), CHANGELOG.md must have its `## [x.y.z]` entry, and
what is added must say `@since` the new major.minor. A version whose
CHANGELOG entry on the base reads "unreleased" is still being written:
changes go into it without a bump. Doc text is not a change. Shared files
(_shared, _test) belong to no service and are not versioned here.

Python 3.11 or newer, standard library only.
"""

from __future__ import annotations

import argparse
import io
import subprocess
import sys
import tarfile
import tempfile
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


def _keyed(old: dict, new: dict, label: str) -> list[Change]:
    out = []
    for name in [*old, *(n for n in new if n not in old)]:
        if name not in new:
            out.append(Change("major", f"removed {label} {name}"))
        elif name not in old:
            out.append(Change("minor", f"added {label} {name}"))
        elif old[name] != new[name]:
            out.append(Change("patch", f"{label} {name}"))
    return out


def _types(old: Service, new: Service) -> list[Change]:
    out = []
    before = {t.name: t for t in old.types}
    after = {t.name: t for t in new.types}
    for name in [*before, *(n for n in after if n not in before)]:
        o, n = before.get(name), after.get(name)
        if n is None:
            out.append(Change("major", f"removed type {name}"))
        elif o is None:
            out.append(Change("minor", f"added type {name}", n.doc))
        elif o.generics != n.generics:
            out.append(Change("major", f"changed type {name}"))
        elif o.fields is not None and n.fields is not None:
            of = {f.name: f for f in o.fields}
            nf = {f.name: f for f in n.fields}
            for fname in [*of, *(k for k in nf if k not in of)]:
                a, b = of.get(fname), nf.get(fname)
                if b is None:
                    out.append(Change("major", f"removed {name}.{fname}"))
                elif a is None:
                    if b.optional:
                        out.append(Change("minor", f"added {name}.{fname}"))
                    else:
                        out.append(Change("major", f"added required {name}.{fname}"))
                elif (a.type, a.access) != (b.type, b.access):
                    out.append(Change("major", f"changed {name}.{fname}"))
        elif o.definition != n.definition:
            out.append(Change("major", f"changed type {name}"))
    return out


def _classes(old: Service, new: Service) -> list[Change]:
    out = []
    before = {c.name: c for c in old.classes}
    after = {c.name: c for c in new.classes}
    for cname in [*before, *(n for n in after if n not in before)]:
        oc, nc = before.get(cname), after.get(cname)
        if nc is None:
            out.append(Change("major", f"removed class {cname}"))
            continue
        if oc is None:
            out.append(Change("minor", f"added class {cname}"))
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
                out.append(Change("major", f"removed {where}"))
            elif not om:
                out.append(Change("minor", f"added {where}", nm[0].doc))
            elif len(om) == len(nm) == 1:
                if shape(om[0]) != shape(nm[0]) or om[0].doc.signal != nm[0].doc.signal:
                    out.append(Change("major", f"changed {where}"))
                elif om[0].doc.scopes != nm[0].doc.scopes:
                    out.append(Change("patch", f"scopes of {where}"))
            else:
                old_sigs = [shape(m) for m in om]
                new_sigs = [shape(m) for m in nm]
                for s in old_sigs:
                    if s not in new_sigs:
                        out.append(Change("major", f"removed {where} {s[2]}"))
                for s in new_sigs:
                    if s not in old_sigs:
                        out.append(Change("minor", f"added {where} {s[2]}"))
                if [m.doc.scopes for m in om] != [m.doc.scopes for m in nm] and old_sigs == new_sigs:
                    out.append(Change("patch", f"scopes of {where}"))
    return out


def diff(old: Service, new: Service) -> list[Change]:
    """What changed in the service's surface, in a stable order."""
    out = []
    if old.sensitivity != new.sensitivity:
        out.append(Change("patch", "sensitivity"))
    out += _keyed(old.scopes, new.scopes, "scope")
    out += _keyed(old.params, new.params, "parameter")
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
        if new.version < old.version:
            problems.append(f"{new.name}: version went down, {old.version_text} -> {new.version_text}")
            continue
        whats = "; ".join(c.what for c in changes)
        need = max((c.level for c in changes), key=RANK.__getitem__, default=None)
        if new.version == old.version:
            if (old.changelog or {}).get(old.version_text, "").lower() == "unreleased":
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
        return gen.load(out / rel)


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
