#!/usr/bin/env python3
"""The Rust packages a change affects, for `cargo nextest run -p ...`.
Standard library only.

    affected.py --metadata META_JSON --files FILE
        Print `all`, or the affected workspace packages separated by
        spaces (empty when no Rust package is affected). META_JSON is
        `cargo metadata --no-deps --format-version 1`; FILE holds the
        changed paths, one per line.

    affected.py --metadata META_JSON --files FILE --touches PKG,... [--base DIR]
        Print `true` when the change reaches any of those packages or
        anything they depend on, else `false`. CI uses it to skip the jobs
        that build those packages' binaries. Without --base, any ALL path
        gives `true`. With --base (a folder holding the base commit's
        Cargo.toml and Cargo.lock), a change to the root manifest or the
        lock file gives `true` only when it can change how those packages
        build: a changed lock entry they resolve to, a changed workspace
        dependency they use, or any other root manifest change. Adding a
        workspace member does not count.

    affected.py --release-only
        Print the release-layer packages separated by spaces. A run of
        `all` tests the workspace without them (`--exclude`).

A package is affected when a file under its folder changed (the deepest
package folder owns a file), and so is every package that depends on it,
directly or not, by any kind of dependency (normal, dev or build): its
tests use it. The workspace root package, if any, is ignored.

Some changes affect everything (ALL): the workspace manifest and lock
file, the toolchain, cargo, clippy and rustfmt settings, nextest's
config and CI's own files. Paths that some crate's tests or build read
but that its folder does not hold are mapped to that crate in EXTRA. A
package whose tests start another package's binary brings that package
in too (NEEDS).
Release-layer packages (RELEASE_ONLY) are never in a package list, and
`all` means the workspace without them: their tests run on release PRs,
not in the PR gate.
"""

import argparse
import json
import sys
import tomllib
from fnmatch import fnmatchcase
from pathlib import PurePath

ALL = [
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "rust-toolchain",
    ".cargo/*",
    "rustfmt.toml",
    ".rustfmt.toml",
    ".config/nextest.toml",
    ".github/actions/rust/*",
    ".github/workflows/ci.yml",
    ".github/scripts/changes.py",
    ".github/scripts/affected.py",
]

# Paths that packages' tests or builds read outside their own folders.
EXTRA = {
    "devtools/fuzz/regressions/*": ["h7-fuzz-targets"],
    # h7-trace's and h7-wire's property tests replay their fuzz targets'
    # regressions.
    "devtools/fuzz/regressions/trace_*": ["h7-trace"],
    "devtools/fuzz/regressions/wire_*": ["h7-wire"],
    # The stand-in for `claude`: these packages' tests start the binary.
    "devtools/fake-claude/*": ["fake-claude", "h7-backend-claude", "h7-backend-codex"],
    # The plugin host's manifest tests check every registry plugin, and
    # h7-lints' plugin_levels.rs the default plugins' Luau.
    "plugins/*": ["h7-plugins-host", "h7-lints"],
    # The shared manifest and plugin check cases (the host's manifest tests
    # read them).
    "devtools/qa/fixtures/*": ["h7-plugins-host"],
    # h7-backend-claude's scenarios test checks backend.toml's
    # checked_version against this README's "Last drift check" line.
    "server/backends/claude/tests/fixtures/README.md": ["h7-backend-claude"],
    # h7-backend-claude's reads.rs checks the parser against the drift manifest.
    "devtools/drift/reads.toml": ["h7-backend-claude"],
    # h7-services-gen's tests read the service schema, which sits under no
    # crate, and sdk_ts_fresh checks the committed TS SDK against it.
    "server/services/schema/*": ["h7-services-gen"],
    "sdk/ts/src/gen/*": ["h7-services-gen"],
    # code_tables_are_fresh checks the generated error code tables.
    "packaging/h7up/codes.py": ["h7-services-gen"],
    "packaging/h7pkg/codes.py": ["h7-services-gen"],
    "devtools/docs/types/services/*": ["h7-services-gen"],
    # The errors page is generated too; emit_docs checks it is current.
    "docs/errors.md": ["h7-services-gen"],
    # So is the plugin reference, which code_tables_are_fresh checks.
    "docs/plugins/api/*": ["h7-services-gen"],
    # h7-server's plugin_cmd tests check the guide's table of commands.
    "docs/plugins/guide/first-plugin.md": ["h7-server"],
    # h7-lints scans the 0.6 core folders (no plain-string errors, no error
    # code literals); nothing depends on it, so map them to it.
    "server/kernel/*": ["h7-lints"],
    "server/wire/*": ["h7-lints"],
    "server/identity/*": ["h7-lints"],
    "server/warden/*": ["h7-lints"],
    "server/store/*": ["h7-lints"],
    "server/statetree/*": ["h7-lints"],
    "server/services/*": ["h7-lints"],
    "server/backends/*": ["h7-lints"],
    "server/plugins/*": ["h7-lints"],
    "server/gateway/*": ["h7-lints"],
    "server/placement/*": ["h7-lints"],
    "server/commands/*": ["h7-lints"],
    "server/config/*": ["h7-lints"],
    "server/errors/*": ["h7-lints"],
    "server/trace/*": ["h7-lints"],
    # Plan 11b: the import-rules lint (imports.rs) also covers these.
    "server/threads/*": ["h7-lints"],
    "server/accounts/*": ["h7-lints"],
    "server/h7-server/*": ["h7-lints"],
    # h7-lints checks SDK_ERRORS stays deleted (spec 7.5), and that the
    # TUI and the TS SDK hard-code only client facts (client_facts.rs).
    "sdk/ts/src/*": ["h7-lints"],
    "clients/tui/src/*": ["h7-lints"],
}

# Packages whose tests start another package's binary: testing them tests
# that package too, so its binary is built (a package's integration tests
# build its binaries). h7-server's account and chat tests copy fake-claude
# in as `claude`.
NEEDS = {
    "h7-server": ["fake-claude"],
    "h7-backend-claude": ["fake-claude"],
    "h7-backend-codex": ["fake-claude"],
}

# Release-layer packages: never in a package list (devtools/e2e).
RELEASE_ONLY = {"h7-e2e"}


def members(metadata):
    """{name: folder relative to the workspace root, with `/`}, and
    {name: set of workspace packages it depends on}. The root package
    (folder `.`) and packages outside the root are left out."""
    root = PurePath(metadata["workspace_root"])
    folders = {}
    for package in metadata["packages"]:
        folder = PurePath(package["manifest_path"]).parent
        try:
            rel = folder.relative_to(root).as_posix()
        except ValueError:
            continue
        if rel in ("", "."):
            continue
        folders[package["name"]] = rel
    deps = {}
    for package in metadata["packages"]:
        if package["name"] not in folders:
            continue
        # `name` is the package's (`rename` is only the alias in code).
        deps[package["name"]] = {
            d["name"] for d in package.get("dependencies", []) if d.get("path") and d["name"] in folders
        }
    return folders, deps


def owner(path, folders):
    """The package whose folder holds `path` (the deepest one), or None."""
    best = None
    for name, folder in folders.items():
        if path == folder or path.startswith(folder + "/"):
            if best is None or len(folder) > len(folders[best]):
                best = name
    return best


def closure(starts, edges):
    """Every name reachable from `starts` through `edges`, starts included."""
    seen = set()
    todo = list(starts)
    while todo:
        name = todo.pop()
        if name in seen:
            continue
        seen.add(name)
        todo.extend(edges.get(name, ()))
    return seen


def affected(metadata, files):
    """`all`, or the sorted list of affected packages."""
    folders, deps = members(metadata)
    if any(fnmatchcase(f, p) for f in files for p in ALL):
        return "all"
    changed = set()
    for f in files:
        name = owner(f, folders)
        if name:
            changed.add(name)
        for pattern, names in EXTRA.items():
            if fnmatchcase(f, pattern):
                changed.update(n for n in names if n in folders)
    dependents = {name: set() for name in folders}
    for name, uses in deps.items():
        for used in uses:
            dependents[used].add(name)
    result = closure(changed, dependents) - RELEASE_ONLY
    for name in sorted(result):
        result.update(n for n in NEEDS.get(name, ()) if n in folders)
    if result and result == set(folders) - RELEASE_ONLY:
        return "all"
    return sorted(result)


# The ALL paths a --base comparison can narrow for --touches.
MANIFEST = "Cargo.toml"
LOCK = "Cargo.lock"


def lock_graph(text):
    """{(name, version, source): entry} for a Cargo.lock, and
    {(name, version, source): set of keys it depends on}."""
    entries = {}
    for entry in tomllib.loads(text).get("package", []):
        entries[(entry["name"], entry.get("version"), entry.get("source"))] = entry
    by_name = {}
    for key in entries:
        by_name.setdefault(key[0], []).append(key)
    edges = {}
    for key, entry in entries.items():
        uses = set()
        for dep in entry.get("dependencies", []):
            # "name", "name version" or "name version (source)".
            name, *rest = dep.split(" ")
            for candidate in by_name.get(name, []):
                if not rest or candidate[1] == rest[0]:
                    uses.add(candidate)
        edges[key] = uses
    return entries, edges


def lock_touches(base, head, packages):
    """Whether a lock entry that `packages` resolve to (in either lock)
    was added, removed or changed."""
    base_entries, base_edges = lock_graph(base)
    head_entries, head_edges = lock_graph(head)
    changed = {
        key
        for key in base_entries.keys() | head_entries.keys()
        if base_entries.get(key) != head_entries.get(key)
    }
    reached = set()
    for entries, edges in [(base_entries, base_edges), (head_entries, head_edges)]:
        starts = [key for key in entries if key[0] in packages and key[2] is None]
        reached |= closure(starts, edges)
    return bool(changed & reached)


def manifest_touches(base, head, dep_names):
    """Whether a root manifest change can change how packages that use
    `dep_names` build. Members may change; a workspace dependency may be
    added, or changed when none of `dep_names` uses it."""
    base, head = tomllib.loads(base), tomllib.loads(head)
    base_deps = base.get("workspace", {}).pop("dependencies", {})
    head_deps = head.get("workspace", {}).pop("dependencies", {})
    for doc in (base, head):
        doc.get("workspace", {}).pop("members", None)
    if base != head:
        return True
    return any(base_deps[key] != head_deps.get(key) for key in base_deps if key in dep_names)


def touches(metadata, files, packages, base=None, head=None):
    """Whether the change reaches `packages` or anything they depend on.
    `base` and `head`, when given, map MANIFEST and LOCK to their text at
    the base commit and now."""
    folders, deps = members(metadata)
    packages = [p for p in packages if p in folders]
    narrowed = [MANIFEST, LOCK] if base is not None and head is not None else []
    rest = [f for f in files if f not in narrowed]
    result = affected(metadata, rest)
    if result == "all":
        return True
    # `result` holds every dependent of what changed, so a change to a
    # dependency of a package puts the package itself in it.
    if set(result) & set(packages):
        return True
    if not narrowed or not set(narrowed) & set(files):
        return False
    users = closure(packages, deps)
    dep_names = set()
    for package in metadata["packages"]:
        if package["name"] in users:
            for dep in package.get("dependencies", []):
                dep_names.add(dep["name"])
                dep_names.add(dep.get("rename") or dep["name"])
    try:
        if MANIFEST in files and manifest_touches(base.get(MANIFEST, ""), head.get(MANIFEST, ""), dep_names):
            return True
        return LOCK in files and lock_touches(base.get(LOCK, ""), head.get(LOCK, ""), users)
    except (tomllib.TOMLDecodeError, KeyError, AttributeError, TypeError):
        return True


def read(path):
    """A file's text, or "" when it does not exist."""
    try:
        with open(path, encoding="utf-8") as f:
            return f.read()
    except FileNotFoundError:
        return ""


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--release-only", action="store_true")
    parser.add_argument("--metadata")
    parser.add_argument("--files")
    parser.add_argument("--touches", metavar="PKG,...")
    parser.add_argument("--base", metavar="DIR")
    args = parser.parse_args(argv)
    if args.release_only:
        print(" ".join(sorted(RELEASE_ONLY)))
        return 0
    if not args.metadata or not args.files:
        parser.error("--metadata and --files are required")
    with open(args.metadata, encoding="utf-8") as f:
        metadata = json.load(f)
    with open(args.files, encoding="utf-8") as f:
        files = [line.strip() for line in f if line.strip()]
    if args.touches is not None:
        packages = [p.strip() for p in args.touches.split(",") if p.strip()]
        base = head = None
        if args.base is not None:
            root = metadata["workspace_root"]
            base = {name: read(f"{args.base}/{name}") for name in (MANIFEST, LOCK)}
            head = {name: read(f"{root}/{name}") for name in (MANIFEST, LOCK)}
        print("true" if touches(metadata, files, packages, base, head) else "false")
        return 0
    result = affected(metadata, files)
    print(result if result == "all" else " ".join(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
