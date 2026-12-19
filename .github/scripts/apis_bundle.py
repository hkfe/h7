#!/usr/bin/env python3
"""Checks apis/ and writes the type bundles CI runs luau-lsp on. Python 3.11
or newer, standard library only.

    apis_bundle.py check [APIS]
        Prints one line per layout problem and exits 1; exits 0 when there
        is none.
    apis_bundle.py write OUT [APIS]
        Writes OUT/h7.d.luau (the author bundle), OUT/h7-test.d.luau (the
        bundle plus the test harness) and OUT/probe.luau (gets every
        service from h7, so each GetService overload and class is used).

The bundle is the files apis.toml names, concatenated: `shared`, then each
service of each set in index order (its <Name>.d.luau first, then its other
.d.luau files by name), then `test` for the test bundle. This is a stand-in
until devtools/apigen (plan task M1.2/M1.3) writes the real
server/h7-api/types/ bundles.
"""

from __future__ import annotations

import re
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

STRICT = "--!strict"
APIS = Path(__file__).resolve().parent.parent.parent / "apis"


@dataclass
class Service:
    name: str
    key: str
    version: str
    set: str


def index(apis: Path) -> dict:
    return tomllib.loads((apis / "apis.toml").read_text(encoding="utf-8"))


def services(apis: Path) -> list[Service]:
    """The services apis.toml lists, in index order. A name's folder is its
    lowercase name; check() verifies the folder's service.toml agrees."""
    found = []
    for set_name, names in index(apis)["sets"].items():
        for name in names:
            found.append(Service(name=name, key=name.lower(), version="", set=set_name))
    for svc in found:
        path = apis / svc.key / "service.toml"
        if path.is_file():
            svc.version = tomllib.loads(path.read_text(encoding="utf-8")).get("version", "")
    return found


def service_files(apis: Path, svc: Service) -> list[Path]:
    main = apis / svc.key / f"{svc.name}.d.luau"
    rest = sorted(p for p in (apis / svc.key).glob("*.d.luau") if p != main)
    return [main, *rest]


def bundle_files(apis: Path, test: bool = False) -> list[Path]:
    idx = index(apis)
    files = [apis / rel for rel in idx.get("shared", [])]
    for svc in services(apis):
        files.extend(service_files(apis, svc))
    if test:
        files.extend(apis / rel for rel in idx.get("test", []))
    return files


def check(apis: Path) -> list[str]:
    problems: list[str] = []
    idx = index(apis)
    if idx.get("epoch") != 2:
        problems.append("apis.toml: epoch must be 2")
    for key in ("shared", "test"):
        if not isinstance(idx.get(key), list):
            problems.append(f"apis.toml: `{key}` must be a list at the top level, before [sets]")
    for set_name in ("shared", "test"):
        if set_name in idx.get("sets", {}):
            return problems + [f"apis.toml: [sets] has `{set_name}`; move it to the top level, before [sets]"]
    listed = services(apis)
    keys = {svc.key for svc in listed}
    for svc in listed:
        where = f"apis/{svc.key}"
        toml_path = apis / svc.key / "service.toml"
        if not toml_path.is_file():
            problems.append(f"{where}/service.toml: missing (apis.toml lists {svc.name})")
            continue
        meta = tomllib.loads(toml_path.read_text(encoding="utf-8"))
        if meta.get("name") != svc.name:
            problems.append(f"{where}/service.toml: name is {meta.get('name')!r}, apis.toml says {svc.name!r}")
        if meta.get("key") != svc.key:
            problems.append(f"{where}/service.toml: key is {meta.get('key')!r}, the folder is {svc.key!r}")
        if meta.get("set") != svc.set:
            problems.append(f"{where}/service.toml: set is {meta.get('set')!r}, apis.toml puts it in {svc.set!r}")
        version = meta.get("version", "")
        if version.split(".")[0] != str(idx.get("epoch")):
            problems.append(f"{where}/service.toml: version {version!r} is not in epoch {idx.get('epoch')}")
        changelog = apis / svc.key / "CHANGELOG.md"
        if not changelog.is_file():
            problems.append(f"{where}/CHANGELOG.md: missing")
        elif f"## [{version}]" not in changelog.read_text(encoding="utf-8"):
            problems.append(f"{where}/CHANGELOG.md: no `## [{version}]` entry for the version in service.toml")
    for folder in sorted(p for p in apis.iterdir() if p.is_dir()):
        if not folder.name.startswith("_") and folder.name not in keys:
            problems.append(f"apis/{folder.name}: not listed in apis.toml [sets]")
    for path in bundle_files(apis, test=True):
        rel = path.relative_to(apis).as_posix()
        if not path.is_file():
            problems.append(f"apis/{rel}: missing")
            continue
        lines = path.read_text(encoding="utf-8").splitlines()
        if lines[:1] != [STRICT]:
            problems.append(f"apis/{rel}: the first line must be {STRICT}")
        for number, line in enumerate(lines, 1):
            if re.match(r"\s*declare\s+class\b", line):
                problems.append(f"apis/{rel}:{number}: Luau no longer parses `declare class`; write `declare extern type <Name> with`")
    return problems


def bundle(apis: Path, test: bool = False) -> str:
    parts = [STRICT, "-- Made from apis/ by .github/scripts/apis_bundle.py. Do not edit."]
    for path in bundle_files(apis, test):
        lines = path.read_text(encoding="utf-8").splitlines()
        if lines[:1] == [STRICT]:
            lines = lines[1:]
        parts.append("")
        parts.append(f"-- apis/{path.relative_to(apis).as_posix()}")
        parts.extend(lines)
    return "\n".join(parts) + "\n"


def probe(apis: Path) -> str:
    lines = [STRICT, "-- Every service, through its GetService overload."]
    for svc in services(apis):
        lines.append(f'local _{svc.name}: {svc.name} = h7:GetService("{svc.name}")')
    return "\n".join(lines) + "\n"


def write_outputs(apis: Path, out: Path) -> None:
    out.mkdir(parents=True, exist_ok=True)
    (out / "h7.d.luau").write_text(bundle(apis), encoding="utf-8", newline="\n")
    (out / "h7-test.d.luau").write_text(bundle(apis, test=True), encoding="utf-8", newline="\n")
    (out / "probe.luau").write_text(probe(apis), encoding="utf-8", newline="\n")


def main(argv: list[str]) -> int:
    if argv[:1] == ["check"] and len(argv) <= 2:
        problems = check(Path(argv[1]) if len(argv) == 2 else APIS)
        for problem in problems:
            print(f"apis: {problem}")
        if not problems:
            print("apis: ok")
        return 1 if problems else 0
    if argv[:1] == ["write"] and len(argv) in (2, 3):
        write_outputs(Path(argv[2]) if len(argv) == 3 else APIS, Path(argv[1]))
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
