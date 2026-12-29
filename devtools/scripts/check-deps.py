#!/usr/bin/env python3
"""The layout and dependency rules of the source tree. Python 3.11 or newer,
standard library only; reads files (and `git ls-files`), never runs cargo
or node and never touches the network.

    python devtools/scripts/check-deps.py [ROOT]

Prints one `check-deps: ...` line per problem, each saying what to do, and
exits 1; prints `check-deps: ok ...` and exits 0 when there is none. CI runs
it in the `changes` job, so every pull request is checked.
0.6 crates (server/kernel, server/store, ...) are checked by
server/lints/tests/imports.rs, not here.

Zones, by path prefix (ZONES):

    protocol/rust/     wire       the wire types (crate h7-protocol)
    protocol/<other>/  protocol   client libraries built on the wire types
    server/            server
    clients/<name>/    client:<name>
    devtools/          devtools   test stand-ins, generators, QA tools
    tests/             tests      cross-crate test crates (tests/e2e-06)

Rust rules. An edge is any dependency on a workspace member: normal, dev and
build dependencies, the same tables under [target.'cfg(..)'], renamed
dependencies (`foo = { package = "h7-x", path = .. }`) and `foo.workspace =
true` (through the root [workspace.dependencies]).

    R1  a wire crate depends on no internal crate
    R2  a protocol crate depends only on wire and protocol crates
    R3  a server crate depends only on wire and server crates
    R4  a client crate depends only on wire and protocol crates
    R5  a devtools or tests crate depends on anything except client crates
    R6  nothing but a devtools crate depends on h7-server
    R7  every dependency on an h7-* name is a path dependency into a member
    R8  the root `members` is exactly the folders under protocol/, server/,
        clients/, devtools/ and tests/ that hold a tracked Cargo.toml, except
        the excluded workspaces of their own (STANDALONE: the desktop app's
        Rust core, cargo-fuzz's devtools/fuzz and the benches'
        devtools/bench); no other Cargo.toml is tracked except the root's
    R9  a leaf crate (LEAVES: the backend seam, server/h7-backend) depends
        on no internal crate, so every driver can use it without a cycle
    R10 h7-core has no normal or build dependency on a driver crate
        (DRIVERS, matched by package name wherever it lives), directly or
        through other internal crates: h7-server builds the drivers
        (BackendFactory); core's tests may still use one as a dev-dependency
    R11 a provider crate (WIRED_ONLY_IN: server/discord) is a dependency
        of its wiring crates (and devtools) only: h7-server wires it behind a
        neutral trait (PresenceProvider), and in 0.6.0 the activity service
        wires it behind ActivitySink (spec 15: re-pointed at the services),
        so h7-lua and core never name a provider
    R12 an L0 crate of the 0.6 core (L0, matched by package name wherever
        it lives) depends on no internal crate but its allowed list: h7-errors
        on none, h7-config on h7-errors, h7-trace on h7-errors and
        h7-config, h7-kernel on none. Every table counts, dev and build
        dependencies included, and so does a path dependency outside the
        workspace members: everything else in 0.6 builds on these crates.
        Two edges are not refused: a crate's dependency on itself (the
        `path = "."` dev-dependency that turns on its own `testing`
        feature) and a dev-dependency on h7-test-support (the shared
        test helpers, such as the proptest case count)

TypeScript rule.

    T1  in clients/<name>/, a relative import resolves inside
        clients/<name>/ or protocol/ts/

Layout rules.

    L1  nothing is tracked under crates/ or tui/ (moved in v0.3)
    L2  the public paths (PUBLIC_PATHS) exist: shipped tools and old
        updaters read them

An exception is an ALLOW entry, (from_dir, to_dir) -> a reviewed reason.
"""

from __future__ import annotations

import posixpath
import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

ZONES: tuple[tuple[str, str], ...] = (
    ("protocol/rust/", "wire"),
    ("protocol/", "protocol"),
    ("server/", "server"),
    ("devtools/", "devtools"),
    ("tests/", "tests"),
)
FORBIDDEN_TOP = ("crates", "tui")
PUBLIC_PATHS: tuple[str, ...] = (
    "plugin-registry/index.json",
    # h7 update from 0.6.0 and older runs these in a source clone: one-release
    # forwarders to devtools/scripts/ (they go in 0.6.2).
    "scripts/build",
    "scripts/build.cmd",
    "devtools/scripts/build",
    "devtools/scripts/build.cmd",
    "install.py",
    "packaging/h7up/__main__.py",
    "packaging/h7pkg/__main__.py",
    "packaging/install/install.sh",
    "packaging/install/install.ps1",
)
#: R9: crates that depend on no internal crate, -> why.
LEAVES: dict[str, str] = {
    "server/h7-backend": "the backend seam: every driver (h7-claude, h7-codex, h7-acp) and h7-core use it",
}
#: R10: the driver crates by package name, one per agent CLI.
DRIVERS: tuple[str, ...] = ("h7-claude", "h7-codex", "h7-acp")
#: R10: crates (by package name) that build no driver themselves, -> who does.
NO_DRIVERS: dict[str, str] = {
    "h7-core": "h7-server builds the drivers through a BackendFactory",
}
#: R11: provider crates -> (the crates that may depend on them, why). Devtools may too.
WIRED_ONLY_IN: dict[str, tuple[tuple[str, ...], str]] = {
    "server/discord": (
        ("server/h7-server", "server/services/impl/activity"),
        "a presence provider: h7-server wires it behind PresenceProvider, the activity service behind ActivitySink",
    ),
}
#: Crates with a workspace of their own, which the root Cargo.toml excludes,
#: -> why. Each is allowed only while the root's exclude lists it. R1-R7 hold
#: for them too.
STANDALONE: dict[str, str] = {
    "clients/desktop/src-tauri": "Tauri links system libraries that building H7 must not need",
    "devtools/fuzz": "cargo-fuzz needs a workspace of its own",
    "devtools/bench": "the criterion benches, so no PR-gate build compiles criterion",
}
#: R12: the 0.6 L0 crates by package name -> (the internal crates each may
#: depend on, why). Any other internal or path dependency is refused.
L0: dict[str, tuple[tuple[str, ...], str]] = {
    "h7-errors": ((), "coded errors: every 0.6 crate uses them"),
    "h7-config": (("h7-errors",), "settings: every 0.6 crate reads them"),
    "h7-trace": (("h7-errors", "h7-config"), "tracing: every 0.6 crate logs through it"),
    "h7-kernel": ((), "the kernel types: every 0.6 crate builds on them"),
    "h7-test-support": ((), "dev-only test helpers: every L0 crate's tests may use them"),
}
#: R12: what any L0 crate may also use in [dev-dependencies]: test helpers
#: that hold no product code.
L0_DEV: tuple[str, ...] = ("h7-test-support",)
#: (from_dir, to_dir) -> the reviewed reason the edge is allowed. Keep empty.
ALLOW: dict[tuple[str, str], str] = {}

CRATE_ROOTS = ("protocol/", "server/", "clients/", "devtools/", "tests/")
DEP_KINDS = ("dependencies", "dev-dependencies", "build-dependencies")
TS_EXTENSIONS = (".ts", ".tsx", ".js", ".mjs")

#: What each zone may depend on (R1-R5). None: anything but client zones.
MAY_USE = {
    "wire": (),
    "protocol": ("wire", "protocol"),
    "server": ("wire", "server"),
    "client": ("wire", "protocol"),
    "devtools": None,
    "tests": None,
}
RULE = {"wire": "R1", "protocol": "R2", "server": "R3", "client": "R4", "devtools": "R5", "tests": "R5"}
SAYS = {
    "wire": "protocol/rust is the wire format and depends on no internal crate",
    "protocol": "protocol crates may depend only on protocol/rust and protocol/",
    "server": "server crates may depend only on protocol/rust and server/",
    "client": "clients may depend only on protocol/rust and protocol/",
    "devtools": "devtools may depend on anything except clients",
    "tests": "test crates may depend on anything except clients",
}
FIX = {
    "wire": "Move the code the wire types need into protocol/rust",
    "protocol": "Move the shared code to protocol/",
    "server": "Move the shared code to protocol/",
    "client": "Move the shared code to protocol/",
    "devtools": "Test the client through its own tests, or move the shared code to protocol/",
    "tests": "Test the client through its own tests, or move the shared code to protocol/",
}


@dataclass(frozen=True)
class Dep:
    name: str  # package name after `package =` resolution
    kind: str  # "dependencies" | "dev-dependencies" | "build-dependencies"
    path: str | None  # repo-relative posix dir, None if not a path dep
    source: str  # "path" | "git" | "registry" | "workspace"


@dataclass(frozen=True)
class Crate:
    name: str
    dir: str
    zone: str
    deps: tuple[Dep, ...]


def tracked(root: Path) -> list[str]:
    out = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True).stdout
    return [p for p in out.decode("utf-8").split("\0") if p]


def zone_of(rel: str) -> str | None:
    """The zone of a repo-relative posix path, or None."""
    if rel.startswith("clients/"):
        name = rel[len("clients/") :].split("/", 1)[0]
        return f"client:{name}" if name else None
    for prefix, zone in ZONES:
        if rel.startswith(prefix):
            return zone
    return None


def _base(zone: str | None) -> str | None:
    return zone.split(":", 1)[0] if zone else None


def _load(path: Path) -> dict:
    return tomllib.loads(path.read_text(encoding="utf-8"))


def _norm(crate_dir: str, rel: str) -> str:
    joined = posixpath.normpath(posixpath.join(crate_dir, rel.replace("\\", "/")))
    return "" if joined == "." else joined


def _deps(crate_dir: str, data: dict, workspace_deps: dict, workspace_dir: str = "") -> list[Dep]:
    tables = [data] + [t for t in (data.get("target") or {}).values() if isinstance(t, dict)]
    deps = []
    for table in tables:
        for kind in DEP_KINDS:
            for key, spec in (table.get(kind) or {}).items():
                base_dir = crate_dir
                source = "registry"
                if isinstance(spec, dict) and spec.get("workspace") is True:
                    # Resolved through the crate's workspace, whose paths are
                    # relative to that workspace's folder.
                    root_spec = workspace_deps.get(key, {})
                    merged = dict(root_spec) if isinstance(root_spec, dict) else {"version": root_spec}
                    if "package" in spec:
                        merged["package"] = spec["package"]
                    spec, base_dir, source = merged, workspace_dir, "workspace"
                name = key
                path = None
                if isinstance(spec, dict):
                    name = spec.get("package", key)
                    if "path" in spec:
                        path = _norm(base_dir, spec["path"])
                        source = "path"
                    elif "git" in spec:
                        source = "git"
                deps.append(Dep(name=name, kind=kind, path=path, source=source))
    return deps


def crates(root: Path, files: list[str]) -> list[Crate]:
    """Every tracked Cargo.toml with a [package], except the root's."""
    root_data = _load(root / "Cargo.toml") if (root / "Cargo.toml").is_file() else {}
    workspace_deps = (root_data.get("workspace") or {}).get("dependencies") or {}
    found = []
    for rel in sorted(files):
        if not rel.endswith("Cargo.toml") or rel == "Cargo.toml" or posixpath.basename(rel) != "Cargo.toml":
            continue
        data = _load(root / rel)
        package = data.get("package")
        if not package:
            continue
        crate_dir = posixpath.dirname(rel)
        # A crate that is its own workspace (STANDALONE) inherits from itself.
        own = data.get("workspace")
        if isinstance(own, dict):
            deps = _deps(crate_dir, data, own.get("dependencies") or {}, crate_dir)
        else:
            deps = _deps(crate_dir, data, workspace_deps)
        found.append(
            Crate(
                name=package.get("name", crate_dir),
                dir=crate_dir,
                zone=zone_of(crate_dir + "/") or "",
                deps=tuple(deps),
            )
        )
    return found


def rust_problems(root: Path, crates: list[Crate], files: list[str]) -> list[str]:
    problems = []
    workspace = _load(root / "Cargo.toml").get("workspace", {})
    member_set = {m.rstrip("/") for m in workspace.get("members", [])}
    # Excluded workspaces of their own (the desktop app, cargo-fuzz, the
    # benches). Still check their dependencies.
    standalone = set(STANDALONE).intersection(workspace.get("exclude", []))
    by_dir = {c.dir: c for c in crates if c.dir in member_set}
    for crate in crates:
        if crate.dir not in member_set and crate.dir not in standalone:
            continue
        zone = _base(crate.zone)
        for dep in crate.deps:
            target = by_dir.get(dep.path) if dep.path is not None else None
            if dep.name.startswith("h7-") and target is None:
                problems.append(
                    f"check-deps: {crate.dir} -> {dep.name} ({dep.kind}): R7: an h7-* dependency must be a "
                    "path dependency into a workspace member. Point it at the member's folder with `path = ...`."
                )
                continue
            if crate.name in L0 and dep.path is not None:
                allowed, why = L0[crate.name]
                to = target.name if target is not None else dep.path
                to_dir = target.dir if target is not None else dep.path
                own = to_dir == crate.dir
                helper = dep.kind == "dev-dependencies" and to in L0_DEV
                if not own and not helper and to not in allowed and (crate.dir, to_dir) not in ALLOW:
                    may = ", ".join(allowed) if allowed else "no internal crate"
                    problems.append(
                        f"check-deps: {crate.dir} -> {to_dir} ({dep.kind}): R12: {crate.name} is an L0 crate "
                        f"({why}) and may depend on {may}. Move what it needs into it, "
                        "or add an ALLOW entry with a reason."
                    )
                    continue
            if target is None:
                continue
            if (crate.dir, target.dir) in ALLOW:
                continue
            if crate.dir in LEAVES:
                problems.append(
                    f"check-deps: {crate.dir} -> {target.dir} ({dep.kind}): R9: {crate.dir} is a leaf "
                    f"({LEAVES[crate.dir]}) and depends on no internal crate. Move what it needs into it, "
                    "or add an ALLOW entry with a reason."
                )
                continue
            if crate.name in NO_DRIVERS and target.name in DRIVERS and dep.kind != "dev-dependencies":
                problems.append(
                    f"check-deps: {crate.dir} -> {target.dir} ({dep.kind}): R10: {crate.name} depends on no "
                    f"driver crate ({NO_DRIVERS[crate.name]}). Take the driver as an `Arc<dyn Backend>`, "
                    "or add an ALLOW entry with a reason."
                )
                continue
            to_zone = _base(target.zone)
            allowed = MAY_USE.get(zone or "", ())
            ok = (to_zone != "client") if allowed is None else (to_zone in allowed)
            if not ok:
                problems.append(
                    f"check-deps: {crate.dir} -> {target.dir} ({dep.kind}): {RULE.get(zone or '', 'R8')}: "
                    f"{SAYS.get(zone or '', 'this crate is in no zone')}. {FIX.get(zone or '', 'Move it')}, "
                    "or add an ALLOW entry with a reason."
                )
            elif target.dir in WIRED_ONLY_IN and zone != "devtools" and crate.dir not in WIRED_ONLY_IN[target.dir][0]:
                users, why = WIRED_ONLY_IN[target.dir]
                problems.append(
                    f"check-deps: {crate.dir} -> {target.dir} ({dep.kind}): R11: {target.dir} is {why}; "
                    f"only {', '.join(users)} may depend on it. Go through the neutral trait instead, "
                    "or add an ALLOW entry with a reason."
                )
            elif target.name == "h7-server" and zone != "devtools":
                problems.append(
                    f"check-deps: {crate.dir} -> {target.dir} ({dep.kind}): R6: only devtools may depend on "
                    "h7-server. Move the shared code out of h7-server into another server crate, "
                    "or add an ALLOW entry with a reason."
                )
    problems += _indirect_drivers(by_dir)
    # R8: members against the tracked manifests.
    manifests = {posixpath.dirname(f) for f in files if posixpath.basename(f) == "Cargo.toml" and f != "Cargo.toml"}
    expected = {d for d in manifests if d.startswith(tuple(r.rstrip("/") + "/" for r in CRATE_ROOTS))}
    for d in sorted(manifests - expected):
        problems.append(
            f"check-deps: {d}/Cargo.toml: R8: a crate must live under protocol/, server/, clients/, devtools/ or tests/. "
            "Move it there and list it in the root members."
        )
    for d in sorted(expected - member_set - standalone):
        problems.append(
            f"check-deps: {d}: R8: has a Cargo.toml but is not in the root Cargo.toml's members. Add it to members."
        )
    for d in sorted(member_set - expected):
        problems.append(
            f"check-deps: {d}: R8: is in the root Cargo.toml's members but holds no tracked Cargo.toml "
            "under protocol/, server/, clients/, devtools/ or tests/. Fix the members entry."
        )
    return problems


def _indirect_drivers(by_dir: dict[str, Crate]) -> list[str]:
    """R10 through other internal crates: a NO_DRIVERS crate reaches no
    driver along normal and build dependencies. The direct edge is
    reported in rust_problems."""
    problems = []
    for start in sorted(d for d, c in by_dir.items() if c.name in NO_DRIVERS):
        why = NO_DRIVERS[by_dir[start].name]
        # The internal crates reached so far, -> the chain that reached them.
        seen: dict[str, list[str]] = {}
        todo = [(d.path, [start]) for d in by_dir[start].deps if d.kind != "dev-dependencies" and d.path in by_dir]
        while todo:
            here, chain = todo.pop()
            if here in seen or by_dir[here].name in DRIVERS:
                continue
            seen[here] = chain + [here]
            for dep in by_dir[here].deps:
                if dep.kind == "dev-dependencies" or dep.path not in by_dir:
                    continue
                if by_dir[dep.path].name in DRIVERS and (start, dep.path) not in ALLOW:
                    problems.append(
                        f"check-deps: {start} -> {dep.path} (through {' -> '.join(seen[here][1:])}): R10: "
                        f"{start} depends on no driver crate ({why}), not even through another "
                        "internal crate. Take the driver as an `Arc<dyn Backend>`, or add an ALLOW entry with a reason."
                    )
                todo.append((dep.path, seen[here]))
    return sorted(set(problems))


def _strip_comments(text: str) -> str:
    """The text with // and /* */ comments and the insides of template
    literals blanked (an import specifier is never a template literal, and
    a template can hold code as text); other strings are kept."""
    out = []
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if c in "\"'`":
            j = i + 1
            while j < n and text[j] != c:
                if text[j] == "\\":
                    j += 1
                elif c != "`" and text[j] == "\n":
                    break
                j += 1
            if c == "`":
                out.append("``" + "\n" * text.count("\n", i, j))
            else:
                out.append(text[i : j + 1])
            i = j + 1
        elif text.startswith("//", i):
            j = text.find("\n", i)
            i = n if j == -1 else j
        elif text.startswith("/*", i):
            j = text.find("*/", i + 2)
            end = n if j == -1 else j + 2
            out.append("\n" * text.count("\n", i, end))
            i = end
        else:
            out.append(c)
            i += 1
    return "".join(out)


_IMPORT = re.compile(
    r"""(?:\bfrom\s*|\bimport\s*\(?\s*|\brequire\s*\(\s*|\bexport\s*\*\s*from\s*)(["'])([^"'\n]+)\1"""
)


def ts_imports(text: str) -> list[str]:
    """Every module specifier imported, re-exported or required."""
    return [m.group(2) for m in _IMPORT.finditer(_strip_comments(text))]


def ts_problems(root: Path, files: list[str]) -> list[str]:
    problems = []
    for rel in files:
        if not rel.startswith("clients/") or not rel.endswith(TS_EXTENSIONS) or "/node_modules/" in rel:
            continue
        client = "clients/" + rel.split("/")[1] + "/"
        try:
            text = (root / rel).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        for spec in ts_imports(text):
            if not spec.startswith("."):
                continue
            target = posixpath.normpath(posixpath.join(posixpath.dirname(rel), spec))
            if (target + "/").startswith(client) or (target + "/").startswith("protocol/ts/"):
                continue
            if (posixpath.dirname(rel), posixpath.dirname(target)) in ALLOW:
                continue
            problems.append(
                f"check-deps: {rel} imports {spec!r} ({target}): T1: a client imports only its own files "
                f"({client}) and protocol/ts/. Move the shared code to protocol/, "
                "or add an ALLOW entry with a reason."
            )
    return problems


def layout_problems(root: Path, files: list[str]) -> list[str]:
    problems = []
    for top in FORBIDDEN_TOP:
        stale = [f for f in files if f.startswith(top + "/")]
        if stale:
            where = {"crates": "protocol/, server/ or devtools/", "tui": "clients/tui/"}[top]
            problems.append(
                f"check-deps: {top}/ holds {len(stale)} tracked file(s), e.g. {stale[0]}: L1: {top}/ moved in v0.3. "
                f"Move them to {where} (git -c merge.directoryRenames=true merge origin/staging does most of it)."
            )
    tracked_set = set(files)
    for path in PUBLIC_PATHS:
        if path not in tracked_set:
            problems.append(
                f"check-deps: {path} is missing: L2: it is a public path that shipped tools, installers or old "
                "updaters read. Restore it."
            )
    return problems


def main(argv: list[str]) -> int:
    root = Path(argv[0]) if argv else Path(__file__).resolve().parents[2]
    files = tracked(root)
    found = crates(root, files)
    problems = (
        rust_problems(root, found, files)
        + ts_problems(root, files)
        + layout_problems(root, files)
    )
    for line in problems:
        print(line)
    if problems:
        return 1
    print(f"check-deps: ok ({len(found)} crates, {len(files)} tracked files)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
