#!/usr/bin/env python3
"""The Rust packages a change affects, for `cargo nextest run -p ...`.
Standard library only.

    affected.py --metadata META_JSON --files FILE
        Print `all`, or the affected workspace packages separated by
        spaces (empty when no Rust package is affected). META_JSON is
        `cargo metadata --no-deps --format-version 1`; FILE holds the
        changed paths, one per line.

A package is affected when a file under its folder changed, and so is
every package that depends on it, directly or not, by any kind of
dependency (normal, dev or build): its tests use it. Some changes affect
everything (ALL): the workspace manifest and lock file, the toolchain and
cargo settings, the protocol (every crate speaks it), fake-claude (the
stand-in for `claude` that most tests start) and CI's own files.

Plugins are tested from Rust: plugins/ affects h7-lua and
h7-server (it embeds the defaults); tools/h7pkg affects h7-server, which
runs it (pkg.rs), and h7-manifest, whose tests read scaffold.py.
The 0.6 core folders affect h7-lints, which scans them.
"""

import argparse
import json
import sys
from fnmatch import fnmatchcase
from pathlib import PurePath

ALL = [
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "rust-toolchain",
    ".cargo/*",
    "clippy.toml",
    "rustfmt.toml",
    ".rustfmt.toml",
    ".config/nextest.toml",
    "protocol/rust/*",
    # Generated from h7-protocol, which checks it is current.
    "clients/tui/src/protocol.ts",
    "devtools/fake-claude/*",
    ".github/workflows/ci.yml",
    ".github/scripts/changes.py",
    ".github/scripts/affected.py",
]

# Paths outside the crates that packages' tests or builds read.
EXTRA = {
    "devtools/fuzz/regressions/*": ["h7-fuzz-targets"],
    "plugins/*": ["h7-lua", "h7-server", "h7-manifest"],
    # h7-manifest's tests check scaffold.py's copy of the reserved names.
    "tools/h7pkg/*": ["h7-server", "h7-manifest"],
    # The pinned Luau toolchain and its configs (toolchain.rs embeds them).
    "tools/plugin-toolchain*": ["h7-server"],
    # toolchain.rs's tests check that Luau files are checked out with LF.
    ".gitattributes": ["h7-server"],
    # The shared manifest and semver cases (h7-manifest's tests read them,
    # and every registry plugin's manifest).
    "qa/fixtures/*": ["h7-manifest"],
    # h7-qa's tests parse every scenario.
    "qa/scenarios/*": ["h7-qa"],
    "qa/fixtures/*.jsonl": ["h7-qa"],
    "qa/golden/*": ["h7-qa"],
    "protocol/conformance/*": ["h7-qa"],
    # h7-qa's golden clients declare the TUI's capabilities (a test
    # checks the list against it).
    "clients/tui/src/connection/declare.ts": ["h7-qa"],
    # h7-claude's reads.rs checks the parser against the drift manifest.
    "devtools/drift/reads.toml": ["h7-claude"],
    # h7-core's env.rs checks the TUI sends the variables it allows.
    "clients/tui/src/connection/env.ts": ["h7-core"],
    # h7-api's method-set test reads apis/<key>/*.d.luau.
    "apis/*": ["h7-api"],
    # h7-services-gen's tests read the service schema, which sits under no
    # crate, and sdk_ts_fresh checks the committed TS SDK against it.
    "server/services/schema/*": ["h7-services-gen"],
    "sdk/ts/src/gen/*": ["h7-services-gen"],
    # h7-lints scans the 0.6 core folders (no plain-string errors, every
    # error code registered); nothing depends on it, so map them to it.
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
}


def members(metadata):
    """{name: folder relative to the workspace root, with `/`}, and
    {name: set of workspace packages it depends on}."""
    root = PurePath(metadata["workspace_root"])
    folders = {}
    for package in metadata["packages"]:
        folder = PurePath(package["manifest_path"]).parent
        try:
            rel = folder.relative_to(root)
        except ValueError:
            continue
        folders[package["name"]] = rel.as_posix()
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
        if folder in ("", "."):
            continue
        if path == folder or path.startswith(folder + "/"):
            if best is None or len(folder) > len(folders[best]):
                best = name
    return best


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
    result = set()
    todo = list(changed)
    while todo:
        name = todo.pop()
        if name in result:
            continue
        result.add(name)
        todo.extend(dependents.get(name, ()))
    if result and result == set(folders):
        return "all"
    return sorted(result)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--metadata", required=True)
    parser.add_argument("--files", required=True)
    args = parser.parse_args(argv)
    with open(args.metadata, encoding="utf-8") as f:
        metadata = json.load(f)
    with open(args.files, encoding="utf-8") as f:
        files = [line.strip() for line in f if line.strip()]
    result = affected(metadata, files)
    print(result if result == "all" else " ".join(result))
    return 0


if __name__ == "__main__":
    sys.exit(main())
