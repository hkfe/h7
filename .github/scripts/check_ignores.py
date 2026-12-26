#!/usr/bin/env python3
"""Every ignored Rust test is a nightly test: fails on any `#[ignore`
whose reason is not exactly "nightly". Standard library only.

    check_ignores.py [--root DIR]

A heavy test leaves the pull request gate as `#[ignore = "nightly"]`,
and the nightly runs every ignored test (`--run-ignored all`). A bare
`#[ignore]`, or another reason ("flaky", "run by hand"), would hide a
test that no layer runs on purpose, so it fails here.

The same goes for an ignore behind `cfg_attr`: `#[cfg_attr(windows,
ignore)]` hides a test from every layer on Windows, so it fails too. Only
`cfg_attr(miri, ignore ...)` passes (miri is not a layer). A file-wide
`#![cfg_attr(... feature = "nightly" ...)]` fails as well: no layer turns
on a `nightly` feature, so those tests would never run.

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
CFG_ATTR = re.compile(r"#\s*(?P<bang>!?)\s*\[\s*cfg_attr\s*\(")
NIGHTLY_FEATURE = re.compile(r'feature\s*=\s*"nightly"')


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


def commented(text, start):
    line_start = text.rfind("\n", 0, start) + 1
    return text[line_start:start].lstrip().startswith("//")


def top_level(args):
    """`args` split at the commas outside parentheses and strings."""
    out, depth, quoted, current = [], 0, False, ""
    for i, ch in enumerate(args):
        if ch == '"' and (i == 0 or args[i - 1] != "\\"):
            quoted = not quoted
        elif not quoted and ch == "(":
            depth += 1
        elif not quoted and ch == ")":
            depth -= 1
        elif not quoted and ch == "," and depth == 0:
            out.append(current.strip())
            current = ""
            continue
        current += ch
    out.append(current.strip())
    return out


def cfg_attr_problems(text):
    """(line, attribute) for each cfg_attr that hides a test from a layer."""
    found = []
    for match in CFG_ATTR.finditer(text):
        if commented(text, match.start()):
            continue
        depth, end = 1, match.end()
        while end < len(text) and depth:
            depth += {"(": 1, ")": -1}.get(text[end], 0)
            end += 1
        args = top_level(text[match.end():end - 1])
        cond, attrs = args[0], args[1:]
        attribute = " ".join(text[match.start():end].split()) + "]"
        line = text.count("\n", 0, match.start()) + 1
        if match.group("bang") and NIGHTLY_FEATURE.search(cond):
            found.append((line, attribute))
        elif any(re.match(r"ignore\b", a) for a in attrs) and cond != "miri":
            found.append((line, attribute))
    return found


def problems_in(text):
    """(line, attribute) for each ignore whose reason is not "nightly",
    and each cfg_attr that hides a test from every layer."""
    found = []
    for match in IGNORE.finditer(text):
        if commented(text, match.start()):
            continue
        if not NIGHTLY.fullmatch(match.group("rest")):
            line = text.count("\n", 0, match.start()) + 1
            found.append((line, " ".join(match.group(0).split())))
    return sorted(found + cfg_attr_problems(text))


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
        message = f'{attribute}: a test leaves the pull request gate only as #[ignore = "nightly"]'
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
