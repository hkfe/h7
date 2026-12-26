#!/usr/bin/env python3
"""Every ignored Rust test is a nightly test: fails on any `#[ignore`
whose reason is not exactly "nightly". Standard library only.

    check_ignores.py [--root DIR]

A heavy test leaves the pull request gate as `#[ignore = "nightly"]`,
and the nightly runs every ignored test (`--run-ignored all`). A bare
`#[ignore]`, or another reason ("flaky", "run by hand"), would hide a
test that no layer runs on purpose, so it fails here.

Scans the .rs files of the repo, apart from `target/`, `.git/`,
`node_modules/` and the folders in the root Cargo.toml's
`[workspace] exclude` (they are not in the workspace the nightly runs).
Lines that are `//` comments are skipped. Prints `path:line: ...` per
problem (a GitHub error annotation in Actions) and exits 1 when there
is one.
"""

import argparse
import os
import re
import sys
import tomllib
from pathlib import Path

SKIP_DIRS = {"target", ".git", "node_modules"}
IGNORE = re.compile(r"#\s*\[\s*ignore\b(?P<rest>[^\]]*)\]")
NIGHTLY = re.compile(r'\s*=\s*"nightly"\s*')


def excluded(root):
    try:
        with open(root / "Cargo.toml", "rb") as f:
            workspace = tomllib.load(f).get("workspace", {})
    except FileNotFoundError:
        return set()
    return {Path(p).as_posix().strip("/") for p in workspace.get("exclude", [])}


def rust_files(root):
    skip = excluded(root)
    for dirpath, dirnames, filenames in os.walk(root):
        rel = Path(dirpath).relative_to(root).as_posix()
        dirnames[:] = sorted(
            d for d in dirnames
            if d not in SKIP_DIRS and (f"{rel}/{d}" if rel != "." else d) not in skip
        )
        for name in sorted(filenames):
            if name.endswith(".rs"):
                yield Path(dirpath) / name


def problems_in(text):
    """(line, attribute) for each ignore whose reason is not "nightly"."""
    found = []
    for match in IGNORE.finditer(text):
        line_start = text.rfind("\n", 0, match.start()) + 1
        if text[line_start:match.start()].lstrip().startswith("//"):
            continue
        if not NIGHTLY.fullmatch(match.group("rest")):
            line = text.count("\n", 0, match.start()) + 1
            found.append((line, " ".join(match.group(0).split())))
    return found


def check(root):
    problems = []
    for path in rust_files(root):
        text = path.read_text(encoding="utf-8", errors="replace")
        for line, attribute in problems_in(text):
            problems.append((path.relative_to(root).as_posix(), line, attribute))
    return problems


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    args = parser.parse_args(argv)
    problems = check(args.root)
    actions = os.environ.get("GITHUB_ACTIONS") == "true"
    for path, line, attribute in problems:
        message = f'{attribute}: the reason must be exactly "nightly" (#[ignore = "nightly"])'
        if actions:
            print(f"::error file={path},line={line}::{message}")
        print(f"{path}:{line}: {message}")
    if problems:
        print(f"{len(problems)} ignored test(s) without the nightly reason", file=sys.stderr)
        return 1
    print('Every ignored test is #[ignore = "nightly"].')
    return 0


if __name__ == "__main__":
    sys.exit(main())
