#!/usr/bin/env python3
"""apigen: reads apis/ (apis.toml, each <key>/service.toml and .d.luau
file) and writes what is generated from it (design spec 12.2).

    python devtools/apigen/gen.py                  # rewrite the outputs
    python devtools/apigen/gen.py --check          # exit 1 if any is out of date
    python devtools/apigen/gen.py semver --base origin/staging
                                                   # the per-service semver gate

`--check` also fails when apis/ cannot be read: a bad service.toml, or a
.d.luau statement outside the subset luau_subset.py reads. The emitters
(EMITTERS, the emit_*.py files) write:

    server/h7-api/src/gen/registry.rs       emit_registry
    server/h7-manifest/src/gen/services.rs  emit_manifest
    server/h7-api/types/h7.d.luau, h7-test.d.luau, and the GetService
      overloads of apis/_shared/Global.d.luau  emit_bundle
    protocol/rust/src/view/components.json,
      clients/tui/src/view/components.ts    emit_components
    docs/plugins/api/*.md                   emit_docs

An output under apis/ is written to the --apis folder. The deep layout
checks stay in .github/scripts/apis_bundle.py.

Python 3.11 or newer, standard library only.
"""

from __future__ import annotations

import argparse
import re
import sys
import tomllib
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

sys.path.insert(0, str(Path(__file__).resolve().parent))

from luau_subset import ClassDecl, Module, ParseError, TypeDecl, parse  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
SUFFIX = ".d.luau"
# Outputs whose path starts with this are written into the apis/ folder read.
APIS_PREFIX = "apis/"
REQUIRED = ["name", "key", "version", "set", "sensitivity", "plain", "primitive"]
VERSION = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
# `## [2.1.0] - 2026-12-20` or `## [2.0.0] - unreleased`.
CHANGELOG_ENTRY = re.compile(r"^## \[([^\]]+)\](?:\s*-\s*(.*?))?\s*$", re.M)


class ApiError(Exception):
    """apis/ cannot be read: the message names the file."""


@dataclass
class Service:
    name: str
    key: str
    version: tuple[int, int, int]
    set: str
    stability: str
    sensitivity: str
    plain: str
    primitive: str
    scopes: dict[str, dict]
    params: dict[str, dict]
    depends: list[str]
    modules: list[Module]
    # Version -> what follows it in its heading ("unreleased", a date);
    # None when there is no CHANGELOG.md.
    changelog: dict[str, str] | None

    @property
    def version_text(self) -> str:
        return ".".join(map(str, self.version))

    @property
    def types(self) -> list[TypeDecl]:
        return [t for m in self.modules for t in m.types]

    @property
    def classes(self) -> list[ClassDecl]:
        return [c for m in self.modules for c in m.classes]


@dataclass
class Api:
    epoch: int
    bundle: str
    sets: dict[str, list[str]]
    shared: list[Module]
    test: list[Module]
    services: list[Service] = field(default_factory=list)
    # apis.toml [sensitivity]: level -> how the prompt shows it, in order.
    sensitivity: dict[str, str] = field(default_factory=dict)

    def service(self, name: str) -> Service | None:
        return next((s for s in self.services if s.name == name), None)


def _read(apis: Path, rel: str) -> str:
    path = apis / rel
    try:
        return path.read_text(encoding="utf-8")
    except FileNotFoundError:
        raise ApiError(f"{rel}: missing") from None
    except UnicodeDecodeError:
        raise ApiError(f"{rel}: not UTF-8") from None


def _toml(apis: Path, rel: str) -> dict:
    try:
        return tomllib.loads(_read(apis, rel))
    except tomllib.TOMLDecodeError as err:
        raise ApiError(f"{rel}: not valid TOML ({err})") from None


def _module(apis: Path, rel: str) -> Module:
    try:
        return parse(_read(apis, rel), rel)
    except ParseError as err:
        raise ApiError(str(err)) from None


def parse_version(text: object) -> tuple[int, int, int] | None:
    m = VERSION.match(text) if isinstance(text, str) else None
    return (int(m.group(1)), int(m.group(2)), int(m.group(3))) if m else None


def changelog_entries(text: str) -> dict[str, str]:
    return {m.group(1): (m.group(2) or "").strip() for m in CHANGELOG_ENTRY.finditer(text)}


def _service(apis: Path, name: str, set_name: str) -> Service:
    key = name.lower()
    rel = f"{key}/service.toml"
    meta = _toml(apis, rel)
    for k in REQUIRED:
        if k not in meta:
            raise ApiError(f"{rel}: missing {k}")
    if meta["name"] != name:
        raise ApiError(f"{rel}: name {meta['name']}, but apis.toml lists {name}")
    if meta["key"] != key:
        raise ApiError(f"{rel}: key {meta['key']}, but its folder is {key}")
    if meta["set"] != set_name:
        raise ApiError(f"{rel}: set {meta['set']}, but apis.toml lists it in {set_name}")
    version = parse_version(meta["version"])
    if version is None:
        raise ApiError(f"{rel}: version {meta['version']} is not MAJOR.MINOR.PATCH")
    main = f"{key}/{name}{SUFFIX}"
    if not (apis / main).is_file():
        raise ApiError(f"{main}: missing")
    rest = sorted(p.name for p in (apis / key).iterdir() if p.name.endswith(SUFFIX) and p.name != f"{name}{SUFFIX}")
    modules = [_module(apis, main), *(_module(apis, f"{key}/{n}") for n in rest)]
    for mod in modules:
        for g in mod.globals:
            # Spec 4.1: h7 is the only global; shared and test files declare it.
            raise ApiError(f"{mod.path}:{g.line}: declare {g.name}: a service file cannot declare a global")
    changelog_path = apis / key / "CHANGELOG.md"
    changelog = changelog_entries(_read(apis, f"{key}/CHANGELOG.md")) if changelog_path.is_file() else None
    return Service(
        name=name,
        key=key,
        version=version,
        set=set_name,
        stability=meta.get("stability", "stable"),
        sensitivity=meta["sensitivity"],
        plain=meta["plain"],
        primitive=meta["primitive"],
        scopes=dict(meta.get("scopes", {})),
        params=dict(meta.get("params", {})),
        depends=list(meta.get("depends", [])),
        modules=modules,
        changelog=changelog,
    )


def load(apis: Path) -> Api:
    """apis/ as a model; ApiError naming the first file that cannot be read."""
    idx = _toml(apis, "apis.toml")
    epoch = idx.get("epoch")
    if not isinstance(epoch, int):
        raise ApiError("apis.toml: epoch must be a number")
    sets = idx.get("sets", {})
    if not isinstance(sets, dict) or not all(
        isinstance(v, list) and all(isinstance(n, str) for n in v) for v in sets.values()
    ):
        raise ApiError("apis.toml: [sets] must map set names to lists of service names")
    api = Api(
        epoch=epoch,
        bundle=str(idx.get("bundle", "")),
        sets={k: list(v) for k, v in sets.items()},
        shared=[_module(apis, rel) for rel in idx.get("shared", [])],
        test=[_module(apis, rel) for rel in idx.get("test", [])],
        sensitivity={str(k): str(v) for k, v in idx.get("sensitivity", {}).items()},
    )
    for set_name, names in api.sets.items():
        for name in names:
            api.services.append(_service(apis, name, set_name))
    return api


# Each emitter maps the model to {path relative to the repo root: content}.
Emitter = Callable[[Api], dict[str, str]]



def default_emitters() -> list[Emitter]:
    # Imported here: the emitters import this module.
    import emit_bundle
    import emit_components
    import emit_docs
    import emit_manifest
    import emit_registry

    return [emit_registry.emit, emit_manifest.emit, emit_bundle.emit, emit_components.emit, emit_docs.emit]


# None runs default_emitters(); tests set a list.
EMITTERS: list[Emitter] | None = None


def default_owned() -> list[str]:
    """The folders only the default emitters write: a file in one that they
    did not emit is stale (a removed or renamed service's page)."""
    import emit_docs
    import emit_manifest
    import emit_registry

    return [emit_docs.DIR, emit_manifest.PATH.rsplit("/", 1)[0], emit_registry.PATH.rsplit("/", 1)[0]]


# None: default_owned() with the default emitters, none with EMITTERS set.
OWNED: list[str] | None = None


def outputs(api: Api, emitters: list[Emitter]) -> dict[str, str]:
    found: dict[str, str] = {}
    for emit in emitters:
        for rel, text in emit(api).items():
            if rel in found:
                raise ApiError(f"{rel}: written by two emitters")
            found[rel] = text
    return found


def main(argv: list[str]) -> int:
    if argv[:1] == ["semver"]:
        import semver

        return semver.main(argv[1:])
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="fail if an output is out of date")
    parser.add_argument("--apis", type=Path, help="the apis/ folder (default: <root>/apis)")
    parser.add_argument("--root", type=Path, default=ROOT, help="the repo root outputs are written under")
    args = parser.parse_args(argv)
    apis = args.apis or args.root / "apis"
    try:
        files = outputs(load(apis), default_emitters() if EMITTERS is None else EMITTERS)
    except ApiError as err:
        print(f"apigen: {err}")
        return 1
    stale = []
    for rel, text in sorted(files.items()):
        path = apis / rel[len(APIS_PREFIX):] if rel.startswith(APIS_PREFIX) else args.root / rel
        current = path.read_bytes() if path.is_file() else None
        # git may check files out with CRLF (core.autocrlf); it stores LF.
        if current is not None and current.replace(b"\r\n", b"\n") == text.encode("utf-8"):
            continue
        if args.check:
            stale.append(rel)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(text.encode("utf-8"))
    owned = OWNED if OWNED is not None else (default_owned() if EMITTERS is None else [])
    gone = []
    for folder in owned:
        base = args.root / folder
        if not base.is_dir():
            continue
        for path in sorted(p for p in base.rglob("*") if p.is_file()):
            rel = path.relative_to(args.root).as_posix()
            if rel in files:
                continue
            if args.check:
                gone.append(rel)
            else:
                path.unlink()
    for rel in stale:
        print(f"{rel} is out of date: run devtools/apigen/gen.py")
    for rel in gone:
        print(f"{rel} is no longer generated: run devtools/apigen/gen.py to remove it")
    return 1 if stale or gone else 0


if __name__ == "__main__":
    # Run as the module `gen`, the one the emitters and semver import, so
    # there is one ApiError class.
    import gen

    sys.exit(gen.main(sys.argv[1:]))
