#!/usr/bin/env python3
"""Checks apis/ and writes the type bundles CI runs luau-lsp on. Python 3.11
or newer, standard library only.

    apis_bundle.py check [APIS]
        Prints one line per layout problem and exits 1; exits 0 when there
        is none.
    apis_bundle.py write OUT [APIS]
        Writes OUT/h7.d.luau (the author bundle), OUT/h7-test.d.luau (the
        bundle plus the test harness), OUT/probe.luau (gets every service
        from h7, so each GetService overload and class is used) and
        OUT/probe-test.luau (uses the test harness).
    apis_bundle.py analyze LSP OUT [APIS]
        Writes OUT as above and runs luau-lsp (the LSP binary) on it: the
        probe and every apis/<key>/examples/*.luau must pass, the test probe
        must pass with the test bundle only, and every apis/_fail/*.luau must
        fail with the error its `-- expect:` line names.

The bundle is the files apis.toml names, concatenated: `shared`, then each
service of each set in index order (its <Name>.d.luau first, then its other
.d.luau files by name), then `test` for the test bundle. This is a stand-in
until devtools/apigen (plan task M1.2/M1.3) writes the real
server/h7-api/types/ bundles.
"""

from __future__ import annotations

import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

STRICT = "--!strict"
SUFFIX = ".d.luau"
APIS = Path(__file__).resolve().parent.parent.parent / "apis"
# `--- @scope <name>` or `--- @scope <key>.<name>`, then optionally ` if <when>`.
SCOPE_TAG = re.compile(r"^\s*--- @scope ([a-z_]+)(?:\.([a-z_]+))?(?: if \S.*)?$")
SIGNAL_TAG = re.compile(r"^\s*--- @signal$")
# A member of a `declare extern type ... with` block: one tab in.
MEMBER = re.compile(r"^\t(?:function\s+)?[A-Za-z_]\w*\s*[:(]")
SIGNAL_MEMBER = re.compile(r"^\t[A-Za-z_]\w*\s*:\s*Signal\s*<")
EXPECT = re.compile(r"^-- expect: (\S.*)$", re.M)


class ApisError(Exception):
    """A file apis/ needs is missing or cannot be read."""


@dataclass
class Service:
    name: str
    key: str
    version: str
    set: str


def load_toml(path: Path) -> dict:
    try:
        return tomllib.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        raise ApisError(f"{path.name}: missing") from None
    except tomllib.TOMLDecodeError as err:
        raise ApisError(f"{path.name}: not valid TOML ({err})") from None


def index(apis: Path) -> dict:
    return load_toml(apis / "apis.toml")


def services(apis: Path) -> list[Service]:
    """The services apis.toml lists, in index order. A name's folder is its
    lowercase name; check() verifies the folder's service.toml agrees."""
    found = []
    sets = index(apis).get("sets", {})
    for set_name, names in (sets.items() if isinstance(sets, dict) else []):
        for name in names if isinstance(names, list) else []:
            if isinstance(name, str):
                found.append(Service(name=name, key=name.lower(), version="", set=set_name))
    for svc in found:
        path = apis / svc.key / "service.toml"
        if path.is_file():
            try:
                version = load_toml(path).get("version", "")
            except ApisError:
                version = ""
            svc.version = version if isinstance(version, str) else ""
    return found


def definition_files(folder: Path) -> list[Path]:
    """The folder's .d.luau files by exact name, so Windows (which globs
    case-insensitively and sorts casefolded) agrees with Linux."""
    if not folder.is_dir():
        return []
    return sorted((p for p in folder.iterdir() if p.name.endswith(SUFFIX) and p.is_file()), key=lambda p: p.name)


def service_files(apis: Path, svc: Service) -> list[Path]:
    main = apis / svc.key / f"{svc.name}{SUFFIX}"
    rest = [p for p in definition_files(apis / svc.key) if p.name != main.name]
    return [main, *rest]


def bundle_files(apis: Path, test: bool = False) -> list[Path]:
    idx = index(apis)
    files = [apis / rel for rel in strings(idx.get("shared"))]
    for svc in services(apis):
        files.extend(service_files(apis, svc))
    if test:
        files.extend(apis / rel for rel in strings(idx.get("test")))
    return files


def exact_case(apis: Path, path: Path) -> bool:
    """True when path exists under apis/ spelled exactly as given, folder by
    folder: Windows finds _Shared/ui.d.luau as _shared/UI.d.luau, Linux not."""
    folder = apis
    for part in path.relative_to(apis).parts:
        if not folder.is_dir() or part not in {p.name for p in folder.iterdir()}:
            return False
        folder = folder / part
    return path.is_file()


def strings(value: object) -> list[str]:
    return [v for v in value if isinstance(v, str)] if isinstance(value, list) else []


def example_files(apis: Path) -> list[Path]:
    """apis/<key>/examples/*.luau: snippets that must type-check."""
    found = []
    for svc in services(apis):
        folder = apis / svc.key / "examples"
        if folder.is_dir():
            found.extend(sorted((p for p in folder.iterdir() if p.name.endswith(".luau")), key=lambda p: p.name))
    return found


def fail_files(apis: Path) -> list[Path]:
    """apis/_fail/*.luau: snippets that must not type-check."""
    folder = apis / "_fail"
    if not folder.is_dir():
        return []
    return sorted((p for p in folder.iterdir() if p.name.endswith(".luau")), key=lambda p: p.name)


def check(apis: Path) -> list[str]:
    try:
        return _check(apis)
    except ApisError as err:
        return [str(err)]


def _check(apis: Path) -> list[str]:
    problems: list[str] = []
    idx = index(apis)
    if idx.get("epoch") != 2:
        problems.append("apis.toml: epoch must be 2")
    for key in ("shared", "test"):
        value = idx.get(key)
        if not isinstance(value, list) or not value or not all(isinstance(v, str) for v in value):
            problems.append(f"apis.toml: `{key}` must be a non-empty list of files at the top level, before [sets]")
    sets = idx.get("sets")
    if not isinstance(sets, dict):
        return problems + ["apis.toml: [sets] is missing"]
    for set_name in ("shared", "test"):
        if set_name in sets:
            return problems + [f"apis.toml: [sets] has `{set_name}`; move it to the top level, before [sets]"]
    levels = idx.get("sensitivity")
    if not isinstance(levels, dict) or not levels:
        problems.append("apis.toml: [sensitivity] is missing")
        levels = {}
    # Lowest first, in the order apis.toml lists them.
    rank = {level: n for n, level in enumerate(levels)}
    seen: dict[str, str] = {}
    for set_name, names in sets.items():
        if not isinstance(names, list) or not all(isinstance(n, str) for n in names):
            problems.append(f"apis.toml: [sets] {set_name} must be a list of service names")
            continue
        for name in names:
            if name.lower() in seen:
                problems.append(f"apis.toml: {name} is listed twice (in {seen[name.lower()]} and {set_name})")
            seen.setdefault(name.lower(), set_name)
    listed = services(apis)
    keys = {svc.key for svc in listed}
    scopes: dict[str, set[str]] = {}
    for svc in listed:
        where = f"apis/{svc.key}"
        toml_path = apis / svc.key / "service.toml"
        if not toml_path.is_file():
            problems.append(f"{where}/service.toml: missing (apis.toml lists {svc.name})")
            continue
        try:
            meta = load_toml(toml_path)
        except ApisError as err:
            problems.append(f"{where}/{err}")
            continue
        if meta.get("name") != svc.name:
            problems.append(f"{where}/service.toml: name is {meta.get('name')!r}, apis.toml says {svc.name!r}")
        if meta.get("key") != svc.key:
            problems.append(f"{where}/service.toml: key is {meta.get('key')!r}, the folder is {svc.key!r}")
        if meta.get("set") != svc.set:
            problems.append(f"{where}/service.toml: set is {meta.get('set')!r}, apis.toml puts it in {svc.set!r}")
        base = meta.get("sensitivity")
        if not isinstance(base, str) or base not in rank:
            problems.append(f"{where}/service.toml: sensitivity {base!r} is not one of {list(levels)}")
        named = meta.get("scopes", {}) if isinstance(meta.get("scopes"), dict) else {}
        params = meta.get("params", {}) if isinstance(meta.get("params"), dict) else {}
        for scope, spec in named.items():
            level = spec.get("sensitivity") if isinstance(spec, dict) else None
            if level is None:
                continue
            if not isinstance(level, str) or level not in rank:
                problems.append(f"{where}/service.toml: [scopes.{scope}] sensitivity {level!r} is not one of {list(levels)}")
            elif isinstance(base, str) and base in rank and rank[level] < rank[base]:
                problems.append(f"{where}/service.toml: [scopes.{scope}] sensitivity {level!r} is lower than the service's {base!r}")
        scopes[svc.key] = set(named) | set(params)
        problems.extend(check_implies(where, named))
        version = meta.get("version", "")
        if not isinstance(version, str):
            problems.append(f"{where}/service.toml: version must be a string like \"2.0.0\", not {version!r}")
            continue
        if version.split(".")[0] != str(idx.get("epoch")):
            problems.append(f"{where}/service.toml: version {version!r} is not in epoch {idx.get('epoch')}")
        changelog = apis / svc.key / "CHANGELOG.md"
        if not changelog.is_file():
            problems.append(f"{where}/CHANGELOG.md: missing")
        elif f"## [{version}]" not in changelog.read_text(encoding="utf-8"):
            problems.append(f"{where}/CHANGELOG.md: no `## [{version}]` entry for the version in service.toml")
    for folder in sorted((p for p in apis.iterdir() if p.is_dir()), key=lambda p: p.name):
        if not folder.name.startswith("_") and folder.name not in keys:
            problems.append(f"apis/{folder.name}: not listed in apis.toml [sets]")
    for path in bundle_files(apis, test=True):
        rel = path.relative_to(apis).as_posix()
        if not exact_case(apis, path):
            problems.append(f"apis/{rel}: missing")
            continue
        lines = path.read_text(encoding="utf-8").splitlines()
        if lines[:1] != [STRICT]:
            problems.append(f"apis/{rel}: the first line must be {STRICT}")
        for number, line in enumerate(lines, 1):
            if re.match(r"\s*declare\s+class\b", line):
                problems.append(f"apis/{rel}:{number}: Luau no longer parses `declare class`; write `declare extern type <Name> with`")
    for svc in listed:
        if svc.key in scopes:
            problems.extend(check_tags(apis, svc, scopes))
    for path in example_files(apis) + fail_files(apis):
        if path.read_text(encoding="utf-8").splitlines()[:1] != [STRICT]:
            problems.append(f"apis/{path.relative_to(apis).as_posix()}: the first line must be {STRICT}")
    for path in fail_files(apis):
        if not EXPECT.search(path.read_text(encoding="utf-8")):
            problems.append(f"apis/{path.relative_to(apis).as_posix()}: needs an `-- expect: <error text>` line")
    return problems


def check_implies(where: str, named: dict) -> list[str]:
    """`implies` lists other named scopes of the same service, with no cycle."""
    problems = []
    graph: dict[str, list[str]] = {}
    for scope, spec in named.items():
        implies = spec.get("implies", []) if isinstance(spec, dict) else []
        if not isinstance(implies, list) or not all(isinstance(i, str) for i in implies):
            problems.append(f"{where}/service.toml: [scopes.{scope}] implies must be a list of scope names")
            continue
        graph[scope] = []
        for implied in implies:
            if implied not in named:
                problems.append(f"{where}/service.toml: [scopes.{scope}] implies {implied!r}, which is not a scope of this service")
            else:
                graph[scope].append(implied)
    done: set[str] = set()

    def visit(scope: str, path: list[str]) -> None:
        if scope in path:
            cycle = " -> ".join(path[path.index(scope):] + [scope])
            problems.append(f"{where}/service.toml: implies has a cycle: {cycle}")
            return
        if scope in done:
            return
        for implied in graph.get(scope, []):
            visit(implied, path + [scope])
        done.add(scope)

    for scope in graph:
        visit(scope, [])
    return problems


def check_tags(apis: Path, svc: Service, scopes: dict[str, set[str]]) -> list[str]:
    """@scope names a scope or parameter of the service (or <key>.<scope> of
    another); every scope and parameter is named by at least one @scope; a
    member has @signal exactly when it is a Signal."""
    problems = []
    used: set[str] = set()
    for path in service_files(apis, svc):
        if not path.is_file():
            continue
        rel = path.relative_to(apis).as_posix()
        in_type = False
        tagged_signal = 0
        pending: list[tuple[int, str, str]] = []  # @scope tags waiting for their member
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if line.startswith("declare extern type"):
                in_type = True
            elif line == "end":
                in_type = False
            if "@scope" in line:
                match = SCOPE_TAG.match(line)
                if not match:
                    problems.append(f"apis/{rel}:{number}: write `--- @scope <name>` or `--- @scope <key>.<name> if <when>`")
                    continue
                key, name = (match.group(1), match.group(2)) if match.group(2) else (svc.key, match.group(1))
                if name not in scopes.get(key, set()):
                    problems.append(f"apis/{rel}:{number}: @scope {match.group(0).split('@scope ')[1]}: "
                                    f"apis/{key}/service.toml has no scope or parameter {name!r}")
                else:
                    pending.append((number, key, name))
            elif SIGNAL_TAG.match(line):
                tagged_signal = number
            elif in_type and MEMBER.match(line):
                signal = bool(SIGNAL_MEMBER.match(line))
                if signal and not tagged_signal:
                    problems.append(f"apis/{rel}:{number}: a Signal member needs `--- @signal` in its doc comment")
                if tagged_signal and not signal:
                    problems.append(f"apis/{rel}:{tagged_signal}: @signal on a member that is not a Signal")
                used.update(name for _, key, name in pending if key == svc.key)
                tagged_signal, pending = 0, []
            elif not line.lstrip().startswith("---"):
                for tag_line, _, _ in pending:
                    problems.append(f"apis/{rel}:{tag_line}: @scope is not in the doc comment of a member")
                if tagged_signal:
                    problems.append(f"apis/{rel}:{tagged_signal}: @signal is not in the doc comment of a member")
                tagged_signal, pending = 0, []
        for tag_line, _, _ in pending:
            problems.append(f"apis/{rel}:{tag_line}: @scope is not in the doc comment of a member")
    for name in sorted(scopes.get(svc.key, set()) - used):
        problems.append(f"apis/{svc.key}: scope or parameter {name!r} has no `--- @scope {name}` on any member")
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


def probe_test() -> str:
    """Uses the harness: passes with the test bundle, fails without it."""
    return "\n".join([STRICT, "-- The test harness, only in the test bundle.", "local _harness: H7TestHarness = H7Test.new()"]) + "\n"


def write_outputs(apis: Path, out: Path) -> None:
    out.mkdir(parents=True, exist_ok=True)
    (out / "h7.d.luau").write_text(bundle(apis), encoding="utf-8", newline="\n")
    (out / "h7-test.d.luau").write_text(bundle(apis, test=True), encoding="utf-8", newline="\n")
    (out / "probe.luau").write_text(probe(apis), encoding="utf-8", newline="\n")
    (out / "probe-test.luau").write_text(probe_test(), encoding="utf-8", newline="\n")


def run_lsp(lsp: str, definitions: Path, files: list[Path]) -> tuple[int, str]:
    result = subprocess.run(
        [lsp, "analyze", "--platform=standard", f"--definitions=@h7={definitions}", *map(str, files)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    return result.returncode, result.stdout + result.stderr


def analyze(lsp: str, apis: Path, out: Path) -> list[str]:
    """Runs luau-lsp over the bundles; returns one line per failure."""
    write_outputs(apis, out)
    author, test = out / "h7.d.luau", out / "h7-test.d.luau"
    failures = []
    for definitions in (author, test):
        code, output = run_lsp(lsp, definitions, [out / "probe.luau", *example_files(apis)])
        if code != 0:
            failures.append(f"probe and examples with {definitions.name}:\n{output}")
    code, output = run_lsp(lsp, test, [out / "probe-test.luau"])
    if code != 0:
        failures.append(f"probe-test.luau with h7-test.d.luau:\n{output}")
    code, output = run_lsp(lsp, author, [out / "probe-test.luau"])
    if code == 0 or "H7Test" not in output:
        failures.append(f"probe-test.luau passed with h7.d.luau: the author bundle has the test harness\n{output}")
    for path in fail_files(apis):
        expect = EXPECT.search(path.read_text(encoding="utf-8"))
        code, output = run_lsp(lsp, test, [path])
        if code == 0 or not expect or expect.group(1).strip() not in output:
            failures.append(f"apis/_fail/{path.name} should fail with {expect.group(1).strip() if expect else '?'!r}:\n{output}")
    return failures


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
    if argv[:1] == ["analyze"] and len(argv) in (3, 4):
        failures = analyze(argv[1], Path(argv[3]) if len(argv) == 4 else APIS, Path(argv[2]))
        for failure in failures:
            print(f"apis: {failure}")
        if not failures:
            print("apis: luau-lsp ok")
        return 1 if failures else 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
