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
from pathlib import Path, PurePosixPath, PureWindowsPath

STRICT = "--!strict"
# The names a service folder may hold besides its .d.luau files.
SERVICE_ENTRIES = {"examples", "service.toml", "CHANGELOG.md"}
# The `_` folders at the top of apis/: shared definitions, the test harness
# and the fixtures that must not type-check.
UNDERSCORE_FOLDERS = {"_shared", "_test", "_fail"}
SUFFIX = ".d.luau"
APIS = Path(__file__).resolve().parent.parent.parent / "apis"
# `--- @scope <name>` or `--- @scope <key>.<name>`, then optionally ` if <when>`.
SCOPE_TAG = re.compile(r"^\s*--- @scope ([a-z_]+)(?:\.([a-z_]+))?(?: if \S.*)?$")
SIGNAL_TAG = re.compile(r"^\s*--- @signal$")
SINCE_TAG = re.compile(r"^\s*--- @since (\d+)\.(\d+)$")
# A member of a `declare extern type ... with` block, at any indentation,
# with or without a `read` or `write` modifier.
MEMBER = re.compile(r"^\s*(?:(?:read|write)\s+)?(function\s+)?([A-Za-z_]\w*)\s*[:(]")
# A Signal member; its type may sit in parentheses: `Name: (Signal<T>)`.
SIGNAL_MEMBER = re.compile(r"^\s*(?:(?:read|write)\s+)?[A-Za-z_]\w*\s*:\s*(?:\(\s*)*Signal\s*<")
# A string or a line comment, left out when counting brackets.
NOT_CODE = re.compile(r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|`(?:\\.|[^`\\])*`|--.*$')
# A service name in apis.toml [sets]: it names a folder, so letters and
# digits only (no drive, separator or dot).
SERVICE_NAME = re.compile(r"^[A-Za-z][A-Za-z0-9]*$")
TYPE_START = re.compile(r"^\s*declare\s+extern\s+type\b")
TYPE_END = re.compile(r"^\s*end\s*(?:--.*)?$")
EXPECT = re.compile(r"^-- expect: (\S.*)$", re.M)
# The keys service.toml may hold (see apis.toml); the rest are refused.
SERVICE_KEYS = {"name", "key", "version", "stability", "set", "sensitivity", "plain", "primitive", "scopes", "params", "depends", "docs"}
SCOPE_KEYS = {"plain", "sensitivity", "implies", "eager", "tiers"}
PARAM_KEYS = {"type", "required", "values", "plain", "token_tiers"}
# The tokens a `paths` parameter may start with.
PATH_TOKENS = {"$workspace", "$data", "$home"}
PARAM_TYPES = {"paths", "programs", "hosts", "enum-list", "tool-list"}
STABILITY = {"stable", "preview"}
TIERS = ["official", "verified", "community", "unverified"]
PLACEHOLDER = re.compile(r"\{([^{}]*)\}")
# Names Windows cannot hold as a file or folder, with any extension.
# COM0-9 and LPT0-9 with the superscript digits too, and the console's
# CONIN$ and CONOUT$.
RESERVED = {"con", "prn", "aux", "nul", "conin$", "conout$",
            *(f"{port}{n}" for port in ("com", "lpt") for n in [*"0123456789", "\u00b9", "\u00b2", "\u00b3"])}
# Characters no Windows name may hold (and every control character).
WINDOWS_BAD = set('<>:"/\\|?*')
BLOCK_OPEN = re.compile(r"\[(=*)\[")


class ApisError(Exception):
    """A file apis/ needs is missing or cannot be read."""


@dataclass
class Service:
    name: str
    key: str
    version: str
    set: str


def read_text(path: Path) -> str:
    """The file as UTF-8 text; ApisError naming it if it is not."""
    try:
        return path.read_text(encoding="utf-8")
    except UnicodeDecodeError:
        # Named from the apis/ folder: the nearest one holding apis.toml.
        root = next((parent for parent in path.parents if (parent / "apis.toml").is_file()), None)
        rel = f"apis/{path.relative_to(root).as_posix()}" if root else path.name
        raise ApisError(f"{rel}: not UTF-8") from None


def load_toml(path: Path) -> dict:
    try:
        return tomllib.loads(read_text(path))
    except FileNotFoundError:
        raise ApisError(f"{path.name}: missing") from None
    except tomllib.TOMLDecodeError as err:
        raise ApisError(f"{path.name}: not valid TOML ({err})") from None


def index(apis: Path) -> dict:
    """apis.toml, spelled exactly so: Windows also opens APIS.TOML."""
    path = child(apis, "apis.toml")
    if path is None:
        raise ApisError("apis.toml: missing")
    return load_toml(path)


def relative(rel: str) -> bool:
    """rel names a file inside apis/: not empty, not absolute, no `..`, and
    `/` between folders. A backslash is refused: Windows would find
    _shared\\Core.d.luau, Linux not."""
    parts = PurePosixPath(rel).parts
    return (bool(parts) and "\\" not in rel and not PureWindowsPath(rel).anchor
            and not rel.startswith("/") and ".." not in parts)


def flat(rel: str) -> bool:
    """rel is a relative() path at most one folder deep: _shared/ and _test/
    hold no subfolders."""
    return relative(rel) and len(PurePosixPath(rel).parts) <= 2


def listed_files(idx: dict, key: str) -> list[str]:
    """The valid entries of apis.toml `shared` or `test`; check() reports the rest."""
    return [rel for rel in strings(idx.get(key)) if flat(rel)]


def child(folder: Path, name: str) -> Path | None:
    """folder/name when an entry is spelled exactly so: Windows also finds
    Examples/ or Service.toml for it, Linux not."""
    if folder.is_dir() and name in {p.name for p in folder.iterdir()}:
        return folder / name
    return None


def services(apis: Path) -> list[Service]:
    """The services apis.toml lists, in index order. A name's folder is its
    lowercase name; check() verifies the folder's service.toml agrees and
    reports names that are not SERVICE_NAME, which are skipped here."""
    found = []
    sets = index(apis).get("sets", {})
    for set_name, names in (sets.items() if isinstance(sets, dict) else []):
        for name in names if isinstance(names, list) else []:
            if isinstance(name, str) and SERVICE_NAME.match(name):
                found.append(Service(name=name, key=name.lower(), version="", set=set_name))
    for svc in found:
        path = child(apis / svc.key, "service.toml")
        if path and path.is_file():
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
    files = [apis / rel for rel in listed_files(idx, "shared")]
    for svc in services(apis):
        files.extend(service_files(apis, svc))
    if test:
        files.extend(apis / rel for rel in listed_files(idx, "test"))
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
        folder = child(apis / svc.key, "examples")
        if folder and folder.is_dir():
            found.extend(sorted((p for p in folder.iterdir() if p.name.endswith(".luau")), key=lambda p: p.name))
    return found


def fail_files(apis: Path) -> list[Path]:
    """apis/_fail/*.luau: snippets that must not type-check."""
    folder = child(apis, "_fail")
    if not folder or not folder.is_dir():
        return []
    return sorted((p for p in folder.iterdir() if p.name.endswith(".luau")), key=lambda p: p.name)


def code_lines(text: str) -> list[str]:
    """text's lines with block comments (--[[ ]], --[==[ ]==]) blanked, one
    entry per line so numbers stay right: a declaration or tag inside one
    is not seen by luau-lsp, so it does not count here either. Line
    comments stay, since the doc tags live in them. Strings ("", '', ``
    and [[ ]]) are skipped, so a "--[[" inside one opens nothing."""
    lines: list[str] = []
    close, comment = None, False  # an open long bracket, and whether it is a comment
    for line in text.splitlines():
        kept, i = "", 0
        while i < len(line):
            if close is not None:
                end = line.find(close, i)
                stop = len(line) if end < 0 else end + len(close)
                if not comment:
                    kept += line[i:stop]
                if end < 0:
                    break
                i, close = stop, None
                continue
            c = line[i]
            if c in "\"'`":
                j = i + 1
                while j < len(line) and line[j] != c:
                    j += 2 if line[j] == "\\" else 1
                kept += line[i:j + 1]
                i = j + 1
            elif line.startswith("--", i):
                opened = BLOCK_OPEN.match(line, i + 2)
                if not opened:
                    kept += line[i:]
                    break
                i, close, comment = opened.end(), f"]{opened.group(1)}]", True
            elif opened := BLOCK_OPEN.match(line, i):
                kept += opened.group(0)
                i, close, comment = opened.end(), f"]{opened.group(1)}]", False
            else:
                kept += c
                i += 1
        lines.append(kept if kept.strip() else "")
    return lines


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
        for rel in strings(value):
            if not relative(rel):
                problems.append(f"apis.toml: `{key}` entry {rel!r} must be a relative path inside apis/")
            elif not flat(rel):
                problems.append(f"apis.toml: `{key}` entry {rel!r} must sit directly in a folder, "
                                f"like _shared/Core.d.luau; _shared/ and _test/ hold no subfolders")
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
            if not SERVICE_NAME.match(name):
                problems.append(f"apis.toml: [sets] {set_name} has {name!r}, which is not a service name (letters and digits)")
                continue
            if name.lower() in seen:
                problems.append(f"apis.toml: {name} is listed twice (in {seen[name.lower()]} and {set_name})")
            seen.setdefault(name.lower(), set_name)
    listed = services(apis)
    keys = {svc.key for svc in listed}
    scopes: dict[str, set[str]] = {}
    for svc in listed:
        where = f"apis/{svc.key}"
        toml_path = apis / svc.key / "service.toml"
        if not exact_case(apis, toml_path):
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
        problems.extend(check_shape(where, meta, {s.name for s in listed}))
        problems.extend(check_implies(where, named))
        version = meta.get("version", "")
        if not isinstance(version, str):
            problems.append(f"{where}/service.toml: version must be a string like \"2.0.0\", not {version!r}")
            continue
        if not re.fullmatch(rf"{re.escape(str(idx.get('epoch')))}\.\d+\.\d+", version):
            problems.append(f"{where}/service.toml: version {version!r} is not <major>.<minor>.<patch> "
                            f"in epoch {idx.get('epoch')}")
        changelog = apis / svc.key / "CHANGELOG.md"
        if not exact_case(apis, changelog):
            problems.append(f"{where}/CHANGELOG.md: missing")
        elif not re.search(rf"^## \[{re.escape(version)}\]", read_text(changelog), re.M):
            problems.append(f"{where}/CHANGELOG.md: no `## [{version}]` entry for the version in service.toml")
    for folder in sorted((p for p in apis.iterdir() if p.is_dir()), key=lambda p: p.name):
        if not folder.name.startswith("_") and folder.name not in keys:
            problems.append(f"apis/{folder.name}: not listed in apis.toml [sets]")
    listed_defs = set(listed_files(idx, "shared")) | set(listed_files(idx, "test"))
    for folder in sorted((p for p in apis.iterdir() if p.is_dir() and p.name.startswith("_") and p.name != "_fail"),
                         key=lambda p: p.name):
        # rglob's pattern ignores case on Windows only, so fold it here.
        for path in sorted((p for p in folder.rglob("*") if definition_name(p.name)), key=lambda p: p.as_posix()):
            rel = path.relative_to(apis).as_posix()
            if rel not in listed_defs:
                problems.append(f"apis/{rel}: not in apis.toml `shared` or `test`, so no bundle has it")
    # Anywhere else: at the top, or below a service's own folder. Folders
    # [sets] does not list are reported above.
    bundled = {path.relative_to(apis).as_posix() for path in bundle_files(apis, test=True)}
    for path in sorted((p for p in apis.rglob("*") if definition_name(p.name)), key=lambda p: p.as_posix()):
        parts = path.relative_to(apis).parts
        rel = "/".join(parts)
        # A `_` folder's files are reported above (_fail's below); a file at
        # the top is reported here whatever its name.
        if rel in bundled or (len(parts) > 1 and (parts[0].startswith("_") and parts[0] != "_fail" or
                                                  not parts[0].startswith("_") and parts[0] not in keys)):
            continue
        problems.append(f"apis/{rel}: in no bundle, so luau-lsp never checks it: a service's definitions sit "
                        f"directly in its folder, shared ones are listed in apis.toml")
    for folder in sorted((p for p in apis.iterdir() if p.is_dir()), key=lambda p: p.name):
        for path in sorted(folder.iterdir(), key=lambda p: p.name):
            if definition_name(path.name) and not path.name.endswith(SUFFIX):
                problems.append(f"apis/{folder.name}/{path.name}: spell the suffix {SUFFIX}")
    # Every other Luau file must be an example or a fail fixture, which
    # analyze runs; anything else luau-lsp would never see.
    checked = {path.relative_to(apis).as_posix() for path in example_files(apis) + fail_files(apis)}
    for path in sorted((p for p in apis.rglob("*") if p.is_file() and p.name.casefold().endswith(".luau")
                        and not definition_name(p.name)), key=lambda p: p.as_posix()):
        rel = path.relative_to(apis).as_posix()
        if rel not in checked:
            problems.append(f"apis/{rel}: luau-lsp never checks it: examples sit directly in apis/<key>/examples/ "
                            f"and fail fixtures in apis/_fail/, each spelled .luau")
    top = {"apis.toml", "_fail"} | keys | {PurePosixPath(rel).parts[0] for key in ("shared", "test") for rel in listed_files(idx, key)}
    problems.extend(case_problems(apis, top, "apis"))
    for svc in listed:
        problems.extend(case_problems(apis / svc.key, SERVICE_ENTRIES, f"apis/{svc.key}"))
    problems.extend(stray_entries(apis, listed, top))
    # Definitions, examples and fail fixtures, listed or not.
    # Every folder, at any depth.
    problems.extend(folder_clashes(apis, "apis"))
    for folder in sorted((p for p in apis.rglob("*") if p.is_dir()), key=lambda p: p.as_posix()):
        problems.extend(folder_clashes(folder, f"apis/{folder.relative_to(apis).as_posix()}"))
    for path in bundle_files(apis, test=True):
        rel = path.relative_to(apis).as_posix()
        if not exact_case(apis, path):
            problems.append(f"apis/{rel}: missing")
            continue
        text = read_text(path)
        if text.splitlines()[:1] != [STRICT]:
            problems.append(f"apis/{rel}: the first line must be {STRICT}")
        for number, line in enumerate(code_lines(text), 1):
            if re.match(r"\s*declare\s+class\b", line):
                problems.append(f"apis/{rel}:{number}: Luau no longer parses `declare class`; write `declare extern type <Name> with`")
    for svc in listed:
        if svc.key in scopes:
            problems.extend(check_tags(apis, svc, scopes))
    for rel in listed_files(idx, "shared") + listed_files(idx, "test"):
        if exact_case(apis, apis / rel):
            problems.extend(check_file(apis, apis / rel, "", scopes, set()))
    for path in example_files(apis) + fail_files(apis):
        if read_text(path).splitlines()[:1] != [STRICT]:
            problems.append(f"apis/{path.relative_to(apis).as_posix()}: the first line must be {STRICT}")
    for path in fail_files(apis):
        if not EXPECT.search(read_text(path)):
            problems.append(f"apis/{path.relative_to(apis).as_posix()}: needs an `-- expect: <error text>` line")
    return problems


def stray_entries(apis: Path, listed: list[Service], top: set[str]) -> list[str]:
    """Files at the top other than apis.toml; `_` folders other than
    UNDERSCORE_FOLDERS; in those, any subfolder and any file but definition
    files (.luau files in _fail); entries in a service folder other than
    SERVICE_ENTRIES and .d.luau files; in examples/, anything but .luau
    files. Luau files and wrong-case spellings are reported elsewhere."""
    problems = []
    folded_top = {name.lower() for name in top}
    for path in sorted(apis.iterdir(), key=lambda p: p.name):
        if path.is_file() and path.name.lower() not in folded_top and not path.name.casefold().endswith(".luau"):
            problems.append(f"apis/{path.name}: only apis.toml and folders sit at the top of apis/")
        if not path.is_dir() or not path.name.startswith("_"):
            continue
        if path.name.lower() not in {name.lower() for name in UNDERSCORE_FOLDERS}:
            problems.append(f"apis/{path.name}: the only `_` folders are {', '.join(sorted(UNDERSCORE_FOLDERS))}")
            continue
        fail = path.name.lower() == "_fail"
        for entry in sorted(path.iterdir(), key=lambda p: p.name):
            if entry.is_file() and entry.name.casefold().endswith(".luau" if fail else SUFFIX):
                continue
            problems.append(f"apis/{path.name}/{entry.name}: apis/{path.name}/ holds only "
                            f"{'.luau fail fixtures' if fail else SUFFIX + ' files'}, no other files or folders")
    folded = {name.lower() for name in SERVICE_ENTRIES}
    for svc in listed:
        folder = apis / svc.key
        if not folder.is_dir():
            continue
        for path in sorted(folder.iterdir(), key=lambda p: p.name):
            name = path.name
            if name.lower() in folded or name.casefold().endswith(".luau"):
                continue
            problems.append(f"apis/{svc.key}/{name}: a service folder holds only its .d.luau files, "
                            f"{', '.join(sorted(SERVICE_ENTRIES))}")
        for examples in (p for p in folder.iterdir() if p.is_dir() and p.name.lower() == "examples"):
            for path in sorted(examples.iterdir(), key=lambda p: p.name):
                if path.is_file() and path.name.casefold().endswith(".luau"):
                    continue
                problems.append(f"apis/{svc.key}/{examples.name}/{path.name}: examples/ holds only .luau files, "
                                f"no other files or folders")
    return problems


def case_problems(folder: Path, names: set[str], where: str) -> list[str]:
    """Entries spelled like one of names but in another case: Windows finds
    them under the right name, Linux skips them."""
    folded = {name.lower(): name for name in names}
    if not folder.is_dir():
        return []
    return [f"{where}/{p.name}: spell it {folded[p.name.lower()]}"
            for p in sorted(folder.iterdir(), key=lambda p: p.name) if p.name not in names and p.name.lower() in folded]


def clashes(names: list[str], where: str) -> list[str]:
    """Names that differ only in case: Linux keeps both, Windows cannot."""
    first: dict[str, str] = {}
    problems = []
    for name in sorted(names):
        other = first.setdefault(name.casefold(), name)
        if other != name:
            problems.append(f"{where}/{name}: differs from {other} only in case, which Windows cannot hold")
    return problems


def definition_name(name: str) -> bool:
    """Whether name ends in .d.luau in any case, the same on every OS."""
    return name.casefold().endswith(SUFFIX)


def reserved(names: list[str], where: str) -> list[str]:
    """Names Windows cannot hold (aux.luau, CON, com1.d.luau, CONIN$,
    COM¹, bad?.luau, a trailing dot or space): Linux makes them, Windows
    cannot check them out."""
    problems = []
    for name in sorted(names):
        base = name.split(".")[0].rstrip(" ").casefold()
        bad = sorted({c for c in name if c in WINDOWS_BAD or ord(c) < 32})
        if base in RESERVED:
            problems.append(f"{where}/{name}: Windows cannot hold a file or folder named {name.split('.')[0]}")
        elif bad:
            problems.append(f"{where}/{name}: Windows cannot hold {' '.join(map(repr, bad))} in a name")
        elif name.endswith((".", " ")):
            problems.append(f"{where}/{name}: Windows cannot hold a name ending in a dot or a space")
    return problems


def folder_clashes(folder: Path, where: str) -> list[str]:
    if not folder.is_dir():
        return []
    names = [p.name for p in folder.iterdir()]
    return clashes(names, where) + reserved(names, where)


def check_shape(where: str, meta: dict, services: set[str]) -> list[str]:
    """The keys service.toml may hold and their types (see apis.toml). The
    service's plain fills in only required parameters, and a parameter's
    plain only itself, so the prompt never shows an empty clause."""
    problems = []
    at = f"{where}/service.toml"
    for key in sorted(set(meta) - SERVICE_KEYS):
        problems.append(f"{at}: unknown key {key!r}")
    for key in ("plain", "primitive"):
        if not isinstance(meta.get(key), str) or not meta.get(key, "").strip():
            problems.append(f"{at}: `{key}` must be a non-empty string")
    if "docs" in meta and (not isinstance(meta["docs"], str) or not meta["docs"].endswith(".d.luau")):
        problems.append(f"{at}: docs must be the path of a .d.luau file from the repo root")
    if "stability" in meta and (not isinstance(meta["stability"], str) or meta["stability"] not in STABILITY):
        problems.append(f"{at}: stability {meta['stability']!r} is not one of {sorted(STABILITY)}")
    depends = meta.get("depends", [])
    if not isinstance(depends, list) or not all(isinstance(d, str) for d in depends):
        problems.append(f"{at}: depends must be a list of service names")
    else:
        for name in depends:
            if name not in services:
                problems.append(f"{at}: depends on {name!r}, which apis.toml does not list")
    named, params = meta.get("scopes", {}), meta.get("params", {})
    for table, value in (("scopes", named), ("params", params)):
        if not isinstance(value, dict) or not all(isinstance(v, dict) for v in value.values()):
            problems.append(f"{at}: [{table}.<name>] must be tables")
    named = {k: v for k, v in named.items() if isinstance(v, dict)} if isinstance(named, dict) else {}
    params = {k: v for k, v in params.items() if isinstance(v, dict)} if isinstance(params, dict) else {}
    for name in sorted(set(named) & set(params)):
        problems.append(f"{at}: {name!r} is both a scope and a parameter")
    for scope, spec in named.items():
        head = f"{at}: [scopes.{scope}]"
        for key in sorted(set(spec) - SCOPE_KEYS):
            problems.append(f"{head} has unknown key {key!r}")
        if not isinstance(spec.get("plain"), str) or not spec.get("plain", "").strip():
            problems.append(f"{head} needs a plain")
        if "eager" in spec and spec["eager"] is not True:
            problems.append(f"{head} eager must be true, or left out")
        if "tiers" in spec:
            tiers = spec["tiers"]
            if not isinstance(tiers, list) or not tiers or not all(t in TIERS for t in tiers):
                problems.append(f"{head} tiers must be a non-empty list of {TIERS}")
    for param, spec in params.items():
        head = f"{at}: [params.{param}]"
        for key in sorted(set(spec) - PARAM_KEYS):
            problems.append(f"{head} has unknown key {key!r}")
        if not isinstance(spec.get("type"), str) or spec["type"] not in PARAM_TYPES:
            problems.append(f"{head} type {spec.get('type')!r} is not one of {sorted(PARAM_TYPES)}")
        if not isinstance(spec.get("required"), bool):
            problems.append(f"{head} required must be true or false")
        values = spec.get("values")
        if (values is not None or spec.get("type") == "enum-list") and (
                not isinstance(values, list) or not values or not all(isinstance(v, str) for v in values)):
            problems.append(f"{head} values must be a non-empty list of strings, for an enum-list")
        if "token_tiers" in spec:
            limits = spec["token_tiers"]
            if spec.get("type") != "paths":
                problems.append(f"{head} token_tiers is only for a paths parameter")
            elif not isinstance(limits, dict) or not limits:
                problems.append(f"{head} token_tiers must be a table of path tokens")
            else:
                for token, tiers in limits.items():
                    if token not in PATH_TOKENS:
                        problems.append(f"{head} token_tiers names {token!r}, which is not one of {sorted(PATH_TOKENS)}")
                    elif not isinstance(tiers, list) or not tiers or not all(t in TIERS for t in tiers):
                        problems.append(f"{head} token_tiers {token!r} must be a non-empty list of {TIERS}")
        if "plain" in spec:
            text = spec["plain"]
            if not isinstance(text, str) or not text.strip():
                problems.append(f"{head} plain must be a non-empty string")
            elif any(name != param for name in PLACEHOLDER.findall(text)):
                problems.append(f"{head} plain may fill in only {{{param}}}")
    shown = set(PLACEHOLDER.findall(meta["plain"])) if isinstance(meta.get("plain"), str) else set()
    for param, spec in params.items():
        own = spec.get("plain")
        if param not in shown and not (isinstance(own, str) and f"{{{param}}}" in own):
            problems.append(f"{at}: [params.{param}] is in no prompt: name {{{param}}} in the service's plain, "
                            f"or give [params.{param}] a plain that does")
    if isinstance(meta.get("plain"), str):
        for name in PLACEHOLDER.findall(meta["plain"]):
            if name not in params:
                problems.append(f"{at}: plain names {{{name}}}, which is not a parameter")
            elif params[name].get("required") is not True:
                problems.append(f"{at}: plain names {{{name}}}, which is optional: an empty clause when it is "
                                f"not declared; give [params.{name}] its own plain")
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
    another); every scope and parameter is named by at least one @scope."""
    problems = []
    used: set[str] = set()
    for path in service_files(apis, svc):
        if path.is_file():
            problems.extend(check_file(apis, path, svc.key, scopes, used, svc.version))
    for name in sorted(scopes.get(svc.key, set()) - used):
        problems.append(f"apis/{svc.key}: scope or parameter {name!r} has no `--- @scope {name}` on any member")
    return problems


def check_file(apis: Path, path: Path, key: str, scopes: dict[str, set[str]], used: set[str],
               version: str = "") -> list[str]:
    """The doc tags of one file. Every member of a `declare extern type` has
    `--- @since <version>` (an overload may share the one above it) whose
    major is the epoch and, in a service, no later than its version; a
    member has @signal exactly when it is a Signal, and every tag sits in a
    member's doc comment. Adds the scopes of `key` it names to used."""
    problems = []
    rel = path.relative_to(apis).as_posix()
    epoch = index(apis).get("epoch")
    current = tuple(int(n) for n in version.split(".")[:2]) if re.fullmatch(r"\d+\.\d+\.\d+", version) else None
    in_type = False
    tagged_signal = 0
    since = False
    previous = ""  # the member above, for overloads
    pending: list[tuple[int, str, str]] = []  # @scope tags waiting for their member

    def detached() -> None:
        for tag_line, _, _ in pending:
            problems.append(f"apis/{rel}:{tag_line}: @scope is not in the doc comment of a member")
        if tagged_signal:
            problems.append(f"apis/{rel}:{tagged_signal}: @signal is not in the doc comment of a member")

    lines = code_lines(read_text(path))
    depth = 0  # brackets a member left open: its later lines are not members
    for number, line in enumerate(lines, 1):
        if depth > 0:
            depth = max(0, depth + bracket_depth(line))
            continue
        if TYPE_START.match(line):
            in_type, previous = True, ""
        elif TYPE_END.match(line):
            in_type = False
        member = MEMBER.match(line) if in_type else None
        if "@scope" in line:
            match = SCOPE_TAG.match(line)
            if not match:
                problems.append(f"apis/{rel}:{number}: write `--- @scope <name>` or `--- @scope <key>.<name> if <when>`")
                continue
            owner, name = (match.group(1), match.group(2)) if match.group(2) else (key, match.group(1))
            if name not in scopes.get(owner, set()):
                problems.append(f"apis/{rel}:{number}: @scope {match.group(0).split('@scope ')[1]}: "
                                f"apis/{owner}/service.toml has no scope or parameter {name!r}")
            else:
                pending.append((number, owner, name))
        elif SIGNAL_TAG.match(line):
            tagged_signal = number
        elif "@since" in line:
            tag = SINCE_TAG.match(line)
            if not tag:
                problems.append(f"apis/{rel}:{number}: write `--- @since <major>.<minor>`")
            elif int(tag.group(1)) != epoch:
                problems.append(f"apis/{rel}:{number}: @since {tag.group(1)}.{tag.group(2)}: the major must be the epoch, {epoch}")
            elif current and (int(tag.group(1)), int(tag.group(2))) > current:
                problems.append(f"apis/{rel}:{number}: @since {tag.group(1)}.{tag.group(2)} is later than "
                                f"apis/{key}/service.toml version {version}")
            since = True
        elif member:
            # A member split after its colon (its type is on the next line),
            # or over several lines inside brackets: read it whole.
            whole = line
            if line.rstrip().endswith(":"):
                rest = next((later for later in lines[number:] if later.strip()), "")
                whole = f"{line.rstrip()} {rest.strip()}"
            depth = max(0, bracket_depth(line))
            open_now, later = depth, number
            while open_now > 0 and later < len(lines):
                whole = f"{whole.rstrip()} {lines[later].strip()}"
                open_now += bracket_depth(lines[later])
                later += 1
            signal = bool(SIGNAL_MEMBER.match(whole))
            if signal and not tagged_signal:
                problems.append(f"apis/{rel}:{number}: a Signal member needs `--- @signal` in its doc comment")
            if tagged_signal and not signal:
                problems.append(f"apis/{rel}:{tagged_signal}: @signal on a member that is not a Signal")
            overload = bool(member.group(1)) and member.group(2) == previous
            if not since and not overload:
                problems.append(f"apis/{rel}:{number}: {member.group(2)} needs `--- @since <version>` in its doc comment")
            used.update(name for _, owner, name in pending if owner == key)
            previous = member.group(2) if member.group(1) else ""
            tagged_signal, since, pending = 0, False, []
        elif not line.lstrip().startswith("---"):
            detached()
            tagged_signal, since, pending = 0, False, []
    detached()
    return problems


def bracket_depth(line: str) -> int:
    """How many ( and { the line opens minus those it closes, outside
    strings and comments."""
    code = NOT_CODE.sub("", line)
    return code.count("(") + code.count("{") - code.count(")") - code.count("}")


def bundle(apis: Path, test: bool = False) -> str:
    parts = [STRICT, "-- Made from apis/ by .github/scripts/apis_bundle.py. Do not edit."]
    for path in bundle_files(apis, test):
        lines = read_text(path).splitlines()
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
    """Uses the harness and each of its globals: passes with the test
    bundle, fails without it."""
    return "\n".join([
        STRICT,
        "-- The test harness, only in the test bundle.",
        "describe(\"probe\", function()",
        "\tlocal harness: H7TestHarness = H7Test.new()",
        "\tbeforeEach(function()",
        "\t\tharness = H7Test.new()",
        "\tend)",
        "\tit(\"runs\", function()",
        "\t\tlocal _window: FakeWindow = harness:Window()",
        "\t\texpect(harness.Logs):toEqual({})",
        "\t\texpect(1).never:toBe(2)",
        "\tend)",
        "\tit(\"drives scopes, narrowers, tools and dependencies\", function()",
        "\t\tharness:Grant(\"fs.write\")",
        "\t\tharness:Deny(\"net\")",
        "\t\tharness:Provide(\"groups\", { Count = 1 })",
        "\t\tlocal out: ToolOutput = harness:CallTool(\"status\", { path = \".\" }, harness:Session({ Cwd = \"/repo\" }))",
        "\t\texpect(out):toBeTruthy()",
        "\tend)",
        "\tlocal function ask(req: ApprovalRequest): Verdict?",
        "\t\treturn harness:Approve(req)",
        "\tend",
        "\tlocal _ = ask",
        "end)",
    ]) + "\n"


# A global or type the test files declare: `declare function describe`,
# `declare H7Test:`, `export type FakeWindow`, `declare extern type H with`.
TEST_GLOBAL = re.compile(r"^declare\s+function\s+([A-Za-z_]\w*)|^declare\s+(?!extern\b|function\b)([A-Za-z_]\w*)\s*:")
TEST_TYPE = re.compile(r"^export\s+type\s+([A-Za-z_]\w*)|^declare\s+extern\s+type\s+([A-Za-z_]\w*)")


def test_only_probes(apis: Path) -> list[tuple[str, str]]:
    """One probe per global and type of the test files, each using only that
    name: each must fail with the author bundle, so a test global that leaks
    into the shared definitions is caught on its own."""
    probes = []
    for rel in listed_files(index(apis), "test"):
        path = apis / rel
        if not path.is_file():
            continue
        for line in code_lines(read_text(path)):
            value, kind = TEST_GLOBAL.match(line), TEST_TYPE.match(line)
            if value:
                name = value.group(1) or value.group(2)
                probes.append((name, f"{STRICT}\nlocal _ = {name}\n"))
            elif kind:
                name = kind.group(1) or kind.group(2)
                probes.append((name, f"{STRICT}\nlocal _: {name}? = nil\n"))
    return probes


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
    # Each test-only name on its own: valid with the test bundle, unknown
    # without it.
    only = out / "test-only"
    only.mkdir(exist_ok=True)
    probes = []
    for n, (name, text) in enumerate(test_only_probes(apis)):
        path = only / f"only-{n}.luau"
        path.write_text(text, encoding="utf-8", newline="\n")
        probes.append((name, path))
    if probes:
        code, output = run_lsp(lsp, test, [path for _, path in probes])
        if code != 0:
            failures.append(f"test-only probes with h7-test.d.luau:\n{output}")
        code, output = run_lsp(lsp, author, [path for _, path in probes])
        lines = output.splitlines()
        for name, path in probes:
            if code == 0 or not any(path.name in line and f"'{name}'" in line for line in lines):
                failures.append(f"{name} is known with h7.d.luau: the author bundle has a test-only name\n{output}")
    for path in fail_files(apis):
        expect = EXPECT.search(read_text(path))
        code, output = run_lsp(lsp, test, [path])
        if code == 0 or not expect or expect.group(1).strip() not in output:
            failures.append(f"apis/_fail/{path.name} should fail with {expect.group(1).strip() if expect else '?'!r}:\n{output}")
    return failures


def main(argv: list[str]) -> int:
    # A Windows console's code page cannot print every name: escape what it
    # cannot, rather than lose the problem line to a UnicodeEncodeError.
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(errors="backslashreplace")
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
