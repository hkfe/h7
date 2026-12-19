#!/usr/bin/env python3
"""The parity ledger's coverage gate (spec §22.1). Python 3.11+, standard
library only.

    coverage.py check [--root DIR]
        The ledger (qa/parity/ledger.toml) is well formed, and every row
        marked done has a pull request and a test that names it.
    coverage.py pr --body FILE --removed FILE [--renamed FILE]
                   [--base-ledger FILE] [--pr N] [--root DIR]
        `check`, plus a pull request's own rules. FILE (--body) is its
        description; its `Parity: P-GIT-01, P-GIT-02` lines tick rows, and
        each ticked row must be done in the ledger (with N in its prs when
        --pr is given). FILE (--removed) lists the paths it deletes, one
        per line; FILE (--renamed) lists `old<TAB>new` renames, and a
        rename out of every area's v1 paths counts as deleting `old`.
        Deleting v1 code of an area fails while that area has rows that are
        not done. FILE (--base-ledger) is the ledger of the base branch:
        its areas and rows are kept too, so a pull request cannot drop
        them to pass (an empty file means the base has no ledger).
    coverage.py report [--root DIR]
        Done rows per area, as a Markdown table.

A test names a row in a comment line: `-- parity: P-GIT-01` (Luau),
`// parity: ...` (Rust, TypeScript) or `# parity: ...` (Python, TOML).
Only test files count: those under a tests/, test/, __tests__/ or spec/
folder or qa/scenarios/, files named test_*, *_test.*, *.test.*,
*_spec.*, *.spec.* or tests.rs, and the `#[cfg(test)] mod ... { }`
blocks of other Rust files.
Problems are printed as GitHub `::error` lines and make the exit code 1.
A Markdown summary goes to $GITHUB_STEP_SUMMARY when that is set.
"""

import argparse
import os
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LEDGER = Path("qa") / "parity" / "ledger.toml"

ID = re.compile(r"P-([A-Z]+)-(\d{2,})")
FIELDS = {"id", "area", "given", "when", "then", "status", "prs"}
OPTIONAL = {"new", "note"}
STATUSES = ("open", "done")

# Where tests are looked for: source files, outside build output,
# dependencies and this folder (the ledger names every row).
TEST_SUFFIXES = {".luau", ".lua", ".rs", ".ts", ".tsx", ".js", ".mjs", ".py", ".toml"}
SKIP_DIRS = {".git", "target", "target-lanes", "node_modules", "dist", "__pycache__"}
SKIP_PATHS = {"qa/parity"}
TEST_DIRS = {"tests", "test", "__tests__", "spec"}
TEST_TREES = ("qa/scenarios/",)
RUST_TESTS = re.compile(r"#\[cfg\(test\)\]\s*mod\s+\w+\s*\{")
# A comment line: only whitespace before the comment, so a marker inside
# a string or after code does not count.
MARKER = re.compile(r"^[ \t]*(?:--|//|#)[ \t]*parity:[ \t]*(P-[A-Z]+-\d+(?:[ \t]*,[ \t]*P-[A-Z]+-\d+)*)",
                    re.MULTILINE)
PARITY_LINE = re.compile(r"^\s*Parity:(.*)$")


def load_ledger(root=ROOT):
    with open(Path(root) / LEDGER, "rb") as f:
        return tomllib.load(f)


def is_test_file(rel):
    """Whether a path (relative, `/` separators) is a test file."""
    parts = rel.split("/")
    if any(p in TEST_DIRS for p in parts[:-1]) or rel.startswith(TEST_TREES):
        return True
    name = parts[-1]
    stem = name.split(".", 1)[0]
    return (stem.startswith("test_") or stem.endswith(("_test", "_spec"))
            or ".test." in name or ".spec." in name or name == "tests.rs")


def rust_test_modules(text):
    """The `#[cfg(test)] mod name { ... }` blocks of a Rust file, joined
    (braces counted plainly: good enough for test modules)."""
    blocks = []
    for match in RUST_TESTS.finditer(text):
        depth, end = 1, match.end()
        while end < len(text) and depth:
            depth += {"{": 1, "}": -1}.get(text[end], 0)
            end += 1
        blocks.append(text[match.end():end])
    return "\n".join(blocks)


def test_text(rel, text):
    """The part of a file whose markers count: all of a test file, the
    test modules of another Rust file, else nothing."""
    if is_test_file(rel):
        return text
    if rel.endswith(".rs"):
        return rust_test_modules(text)
    return ""


def find_tests(root=ROOT):
    """{row id: [paths of files whose comments name it]}, paths relative
    to root with `/` separators."""
    root = Path(root)
    found = {}
    for dirpath, dirnames, filenames in os.walk(root):
        rel_dir = Path(dirpath).relative_to(root).as_posix()
        dirnames[:] = sorted(
            d for d in dirnames
            if d not in SKIP_DIRS and (d if rel_dir == "." else f"{rel_dir}/{d}") not in SKIP_PATHS
        )
        for name in sorted(filenames):
            if Path(name).suffix not in TEST_SUFFIXES:
                continue
            path = Path(dirpath) / name
            try:
                text = path.read_text(encoding="utf-8")
            except (UnicodeDecodeError, OSError):
                continue
            if "parity:" not in text:
                continue
            rel = path.relative_to(root).as_posix()
            for match in MARKER.finditer(test_text(rel, text)):
                for rid in re.split(r"\s*,\s*", match.group(1)):
                    paths = found.setdefault(rid, [])
                    if rel not in paths:
                        paths.append(rel)
    return found


def no_test(rid):
    return f"no test names it (a `parity: {rid}` comment)"


def check_ledger(ledger, tests):
    """Problems with the ledger; empty when it is good."""
    problems = []
    areas = ledger.get("areas") or {}
    for name, area in areas.items():
        v1 = area.get("v1") if isinstance(area, dict) else None
        if not v1 or not isinstance(v1, list) or not all(isinstance(p, str) and p for p in v1):
            problems.append(f"[areas.{name}]: v1 must list the area's v1 code paths")
    seen = set()
    for row in ledger.get("rows") or []:
        rid = row.get("id", "?")
        if rid in seen:
            problems.append(f"{rid}: listed twice")
            continue
        seen.add(rid)
        for field in sorted(FIELDS - set(row)):
            problems.append(f"{rid}: missing field {field}")
        for field in sorted(set(row) - FIELDS - OPTIONAL):
            problems.append(f"{rid}: unknown field {field}")
        area = row.get("area")
        match = ID.fullmatch(rid)
        if area not in areas:
            problems.append(f'{rid}: area "{area}" has no [areas.{area}] table')
        elif not match or match.group(1) != str(area).upper():
            problems.append(f'{rid}: the id does not match area "{area}" (P-{str(area).upper()}-NN)')
        status = row.get("status")
        if "status" in row and status not in STATUSES:
            problems.append(f'{rid}: status must be "open" or "done", not "{status}"')
        prs = row.get("prs")
        prs_ok = isinstance(prs, list) and all(isinstance(n, int) and not isinstance(n, bool) and n > 0 for n in prs)
        if "prs" in row and not prs_ok:
            problems.append(f"{rid}: prs must be a list of pull request numbers")
        if status == "done":
            if prs_ok and not prs:
                problems.append(f"{rid}: done, but prs is empty")
            if rid not in tests:
                problems.append(f"{rid}: done, but {no_test(rid)}")
    return problems


def parity_ids(body):
    """(row ids, other words) from a pull request body's `Parity:` lines."""
    ids, junk = [], []
    for line in (body or "").splitlines():
        match = PARITY_LINE.match(line)
        if not match:
            continue
        for word in re.split(r"[,\s]+", match.group(1)):
            if not word:
                continue
            (ids if ID.fullmatch(word) else junk).append(word)
    return ids, junk


def under(path, prefixes):
    return any(path.startswith(p) for p in prefixes)


def v1_prefixes(*ledgers):
    """{area: [v1 path prefixes]} over all the ledgers given."""
    areas = {}
    for ledger in ledgers:
        for name, area in (ledger.get("areas") or {}).items():
            paths = areas.setdefault(name, [])
            for p in (area.get("v1") if isinstance(area, dict) else None) or []:
                p = p if p.endswith("/") else p + "/"
                if p not in paths:
                    paths.append(p)
    return areas


def deleted_paths(removed, renamed, areas):
    """Removed paths, plus the old path of each rename that leaves every
    area's v1 paths. A move between v1 paths (plugin-registry/git/ to
    plugins/git/ once both are listed) is not a deletion."""
    every = [p for paths in areas.values() for p in paths]
    out = list(removed)
    for old, new in renamed:
        if under(old, every) and not under(new, every):
            out.append(old)
    return out


def check_pr(ledger, tests, body, removed, renamed=(), base=None, pr=None):
    """(problems, ticked ids) for a pull request. `ledger` is the pull
    request's ledger, `base` the base branch's (None or {} when it has
    none)."""
    base = base or {}
    problems = check_ledger(ledger, tests)
    ticked, junk = parity_ids(body)
    for word in junk:
        problems.append(f'Parity line: "{word}" is not a row id (P-AREA-NN)')
    rows = {row.get("id"): row for row in ledger.get("rows") or []}
    for rid in ticked:
        row = rows.get(rid)
        if row is None:
            problems.append(f"{rid}: ticked, but the ledger has no such row")
        elif row.get("status") != "done":
            problems.append(f'{rid}: ticked, but its status in the ledger is not "done"')
        elif pr is not None and pr not in (row.get("prs") or []):
            problems.append(f"{rid}: ticked, but its prs in the ledger do not list {pr}")
    # Rows of the base ledger count even when this pull request drops them.
    area_rows = {}
    for row in (base.get("rows") or []) + (ledger.get("rows") or []):
        ids = area_rows.setdefault(row.get("area"), [])
        if row.get("id") not in ids:
            ids.append(row.get("id"))
    areas = v1_prefixes(base, ledger)
    for path in deleted_paths(removed, renamed, areas):
        for name, prefixes in areas.items():
            if not under(path, prefixes):
                continue
            left = [rid for rid in area_rows.get(name, [])
                    if (rows.get(rid) or {}).get("status") != "done"]
            if left:
                problems.append(f"{path}: deletes v1 code of area {name}, "
                                f"which has rows that are not done: {', '.join(left)}")
    return problems, ticked


def report(ledger):
    """Done rows per area, as a Markdown table."""
    counts = {name: [0, 0] for name in ledger.get("areas") or {}}
    for row in ledger.get("rows") or []:
        c = counts.setdefault(row.get("area"), [0, 0])
        c[1] += 1
        c[0] += row.get("status") == "done"
    lines = ["| Area | Done | Rows | Coverage |", "| --- | --- | --- | --- |"]

    def line(name, done, total):
        pct = f"{done * 100 // total}%" if total else "-"
        return f"| {name} | {done} | {total} | {pct} |"

    for name, (done, total) in counts.items():
        lines.append(line(name, done, total))
    lines.append(line("all", sum(c[0] for c in counts.values()), sum(c[1] for c in counts.values())))
    return "\n".join(lines) + "\n"


def read_lines(path):
    with open(path, encoding="utf-8") as f:
        return [line.strip() for line in f if line.strip()]


def read_renames(path):
    """[(old, new)] from `old<TAB>new` lines."""
    if not path:
        return []
    out = []
    for line in read_lines(path):
        old, _, new = line.partition("\t")
        out.append((old.strip(), new.strip()))
    return out


def read_base(path):
    """The base ledger, or {} when there is none (no file, or empty)."""
    if not path:
        return {}
    with open(path, "rb") as f:
        return tomllib.load(f)


def write_summary(text):
    path = os.environ.get("GITHUB_STEP_SUMMARY")
    if path:
        with open(path, "a", encoding="utf-8") as f:
            f.write(text)


def finish(problems):
    for problem in problems:
        print(f"::error title=parity::{problem}")
    return 1 if problems else 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ["check", "pr", "report"]:
        p = sub.add_parser(name)
        p.add_argument("--root", default=str(ROOT))
        if name == "pr":
            p.add_argument("--body", required=True)
            p.add_argument("--removed", required=True)
            p.add_argument("--renamed")
            p.add_argument("--base-ledger")
            p.add_argument("--pr", type=int)
    args = parser.parse_args(argv)
    ledger = load_ledger(args.root)

    if args.command == "report":
        print(report(ledger), end="")
        return 0

    tests = find_tests(args.root)
    if args.command == "check":
        problems = check_ledger(ledger, tests)
        if not problems:
            print(f"parity: the ledger is good ({len(ledger.get('rows') or [])} rows)")
        return finish(problems)

    with open(args.body, encoding="utf-8") as f:
        body = f.read()
    problems, ticked = check_pr(ledger, tests, body, read_lines(args.removed),
                                read_renames(args.renamed), read_base(args.base_ledger), args.pr)
    if ticked:
        print(f"parity: this pull request ticks {', '.join(ticked)}")
    else:
        print("parity: this pull request ticks no rows")
    summary = ["### Parity", ""]
    summary.append(f"Ticked: {', '.join(f'`{rid}`' for rid in ticked)}" if ticked else "Ticked: none")
    summary += ["", report(ledger)]
    write_summary("\n".join(summary))
    return finish(problems)


if __name__ == "__main__":
    sys.exit(main())
