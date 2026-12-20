#!/usr/bin/env python3
"""The parity ledger's coverage gate (spec §22.1). Python 3.11+, standard
library only.

    coverage.py check [--root DIR]
        The ledger (qa/parity/ledger.toml) is well formed, and every row
        marked done has a pull request and a test that names it.
    coverage.py pr --body FILE (--diff FILE | --removed FILE [--renamed FILE])
                   [--base-ledger FILE] [--pr N] [--merge] [--root DIR]
        `check`, plus a pull request's own rules. FILE (--body) is its
        description; its `Parity: P-GIT-01, P-GIT-02` lines tick rows. Each
        ticked row must be done in the ledger (with N in its prs when --pr
        is given), and each row the pull request marks done must be ticked.
        FILE (--removed) lists the paths it deletes, one per line; FILE
        (--renamed) lists `old<TAB>new` renames, and a rename out of an
        area's v1 paths counts as deleting `old` from that area. FILE
        (--diff) gives both as `git diff --raw --no-abbrev -z -M` output
        (as CI writes it); a file turned into a link or emptied to
        nothing counts as deleted, and so does a v1 file emptied but for
        whitespace (read with git in --root). --name-status output reads
        too, but it has no blob ids, so emptied files go unseen: it gives
        a warning. In PowerShell write it with `git diff --raw --no-abbrev
        -z -M --output FILE BASE`, not `>` (which writes UTF-16). Deleting
        v1 code of an area fails while that area has rows that are not
        done. FILE (--base-ledger) is the ledger of the base branch (an
        empty file means the base has none): its areas, v1 paths and rows
        are kept too. The pull request may not drop one of its rows, and
        while an area has rows that are not done it may not drop the area,
        one of its v1 paths or move one of its rows away. --merge is for
        a branch merge (v2 into staging, staging into v2, a release into
        master): its rows were ticked by the pull requests that did them,
        so it skips the tick rules and keeps the others.
    coverage.py report [--root DIR]
        Done rows per area, as a Markdown table.

A test names a row in a comment line: `-- parity: P-GIT-01` (Luau),
`// parity: ...` (Rust, TypeScript) or `# parity: ...` (Python, TOML).
Only files that a CI job runs count (ci.yml; tools/test_parity.py checks
that the two agree):
- Luau: `plugin-registry/<plugin>/tests/*.spec.luau`, not dotfiles (the
  luau job runs each plugin's tests/ folder, not its subfolders, with
  `h7-server plugin-test`);
- TypeScript and JavaScript: `*.test.*`, `*_test.*`, `*.spec.*` and
  `*_spec.*` under clients/tui/ (bun test);
- Python: the files `python -m unittest discover` finds in the folders
  the python job gives it, with its pattern (packages only below them);
- TOML: the scenarios CI runs with h7-qa (the qa job):
  protocol/conformance/ and qa/scenarios/smoke/;
- Rust, in a workspace crate: `tests/*.rs` and `tests/*/main.rs` and the
  modules they declare, the `#[cfg(test)] mod name { }` blocks of its
  other files, and the files of `#[cfg(test)] mod name;`; only files that
  `mod` items reach from a crate root (src/lib.rs, src/main.rs,
  src/bin/, tests/, or a manifest's target paths), since Cargo compiles
  no others.
The file (or Rust test module) must also hold a test case: `#[test]`
without `#[ignore]` (or a `#[cfg_attr(pred, ignore)]` whose pred holds),
`def test...` in a class based on TestCase (`async def test...` only on
IsolatedAsyncioTestCase) with neither under a `@skip` (nor in `if
__name__ == "__main__":`), `test(` or `it(` outside a `test.skip(`,
`test.todo(`, `describe.skip(` or bun conditional (`describe.if(c)(`,
`it.skipIf(c)(`) call, `it(` in Luau, or a scenario's `[[step]]`. A
conditional call runs with the literal that runs it, or in a file the e2e
job runs. A Rust case counts in the test builds CI runs, on each of its
platforms: each crate with its default features, and h7-core and
h7-server with testkit for the tests the ci-testkit filter picks; a cfg
false there removes the item, a module or the file. A marker inside a
skipped or removed case, or in the comment lines right above it, does not
count.
A marker inside a string (a Python triple-quoted string, a TypeScript
template or regular expression, a Luau `[[ ]]` string, a TOML multiline
string) or a block comment (`/* */`, `--[[ ]]`) does not count, nor does
a marker whose ids run into other text.
Problems are printed as GitHub `::error` lines and make the exit code 1.
A Markdown summary goes to $GITHUB_STEP_SUMMARY when that is set.
"""

import argparse
import ast
import fnmatch
import os
import posixpath
import re
import subprocess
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
TEST_SUFFIXES = {".luau", ".rs", ".ts", ".tsx", ".js", ".mjs", ".py", ".toml"}
SKIP_DIRS = {".git", "target", "target-lanes", "node_modules", "dist", "__pycache__"}
SKIP_PATHS = {"qa/parity"}
BUN_TEST = re.compile(r"[._](?:test|spec)\.(?:ts|tsx|js|mjs)$")
# Where the tui and e2e jobs run bun test.
BUN_DIRS = ("clients/tui/",)
# The folders whose plugins' specs the luau job runs. v1's layout: the
# pull request that moves plugins to plugins/<name>/ (M8, M9.1) adds
# "plugins" here and to ci.yml's luau loop, with the v2 runner. Until
# then a spec under plugins/ does not count (it fails closed).
PLUGIN_DIRS = ("plugin-registry",)
# The python job's `unittest discover -s START -p PATTERN` runs (the
# default pattern is test*.py).
PY_SUITES = (("tools", "test*.py"), ("devtools/drift", "test_*.py"),
             ("devtools/docs", "test*.py"), ("devtools/h7-snap", "test_*.py"))
# The h7-qa scenario folders CI runs (ci.yml, the qa job), searched in full.
SCENARIOS = ("protocol/conformance/", "qa/scenarios/smoke/")
# A test case, in code with its strings and comments blanked. A case
# that is always skipped (`test.skip(`, `test.todo(`, a Rust `#[ignore]`,
# a Python `@unittest.skip(...)`) is not one.
JS_CASE = re.compile(r"(?<![\w.$])(?:test|it)(?:\.(?!(?:skip|todo)\b)\w+)*\s*\(")
LUAU_CASE = re.compile(r"(?<![\w.])(?:\w+\.)?it\s*\(")
# A Rust fn and the attributes before it.
RUST_FN = re.compile(r"((?:#\[[^\]]*\]\s*)+)(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|const|unsafe)\s+)*fn\b")
RUST_TEST_ATTR = re.compile(r"#\[\s*(?:\w+::)*test\s*[\](]")
RUST_IGNORE_ATTR = re.compile(r"#\[\s*ignore\b")
# A JavaScript call that may not run its body: `describe.skip(`,
# `test.todo(`, and bun's conditional `test.if(c)(`, `it.skipIf(c)(`,
# `describe.todoIf(c)(` (group 1, before the condition).
JS_SKIPPED = re.compile(r"(?<![\w.$])(?:describe|test|it)(?:\.\w+)*?"
                        r"(?:\.(?:skip|todo)\b(?!\s*If)|\.(if|skipIf|todoIf)\s*\()")
JS_CHAIN = re.compile(r"\s*(?:\.\s*\w+|\()")
# The files the e2e job runs (`bun test e2e.test`, with H7_SERVER set and
# NO_SKIPS=1, so a skipped test fails it): a conditional case there runs.
E2E_FILTER = "e2e.test"


def _js_paren_end(code, i):
    """After the `)` that closes the `(` before i."""
    depth, n = 1, len(code)
    while i < n and depth:
        depth += {"(": 1, ")": -1}.get(code[i], 0)
        i += 1
    return i


def _js_call_end(code, i):
    """After the calls and member names that follow i (`.each([1])("x",
    fn)`), with their parentheses balanced."""
    n = len(code)
    while (m := JS_CHAIN.match(code, i)):
        if not m.group().endswith("("):
            i = m.end()
            continue
        depth, i = 1, m.end()
        while i < n and depth:
            depth += {"(": 1, ")": -1}.get(code[i], 0)
            i += 1
    return i


def js_scan(code, e2e=False):
    """(whether there is a `test(` or `it(` call outside the skipped calls,
    [(start, end)] of the skipped calls). A conditional call is skipped
    unless its condition is the literal that runs it (`if(true)`,
    `skipIf(false)`), or the file is one the e2e job runs (`e2e`): the
    tui job runs every file without H7_SERVER, so `skipIf(!SERVER)`
    skips there."""
    out = list(code)
    dead = []
    for m in JS_SKIPPED.finditer(code):
        end = m.end()
        if m.group(1):
            end = _js_paren_end(code, end)
            cond = code[m.end():end - 1].strip()
            if e2e and cond != ("false" if m.group(1) == "if" else "true"):
                continue
            if cond == ("true" if m.group(1) == "if" else "false"):
                continue
        dead.append((m.start(), _js_call_end(code, end)))
        for k in range(*dead[-1]):
            if out[k] != "\n":
                out[k] = " "
    return bool(JS_CASE.search("".join(out))), dead



# A cfg predicate's words: a name, a string, or one other character.
CFG_TOKEN = re.compile(r'\s*(?:(\w+)|"((?:[^"\\]|\\.)*)"|(\S))')
CFG_BODY = re.compile(r"#!?\[\s*cfg\s*\((.*)\)\s*\]", re.DOTALL)
CFG_ATTR_BODY = re.compile(r"#\[\s*cfg_attr\s*\((.*)\)\s*\]", re.DOTALL)
# An attribute, outer or inner, in masked code (strings blanked).
RUST_ATTR = re.compile(r"#!?\[[^\]]*\]")
RUST_INNER_CFG = re.compile(r"#!\[\s*cfg\s*\([^\]]*\]")


# The platforms of CI's Rust test runs (ci.yml's rust job: Windows, Linux,
# macOS on Apple silicon), as their cfg values.
PLATFORMS = {
    "windows-latest": {"windows": True, "unix": False, "target_os": "windows", "target_family": "windows",
                       "target_arch": "x86_64", "target_env": "msvc", "target_vendor": "pc"},
    "ubuntu-latest": {"windows": False, "unix": True, "target_os": "linux", "target_family": "unix",
                      "target_arch": "x86_64", "target_env": "gnu", "target_vendor": "unknown"},
    "macos-latest": {"windows": False, "unix": True, "target_os": "macos", "target_family": "unix",
                     "target_arch": "aarch64", "target_env": "", "target_vendor": "apple"},
}
# The same on all of them; test builds use the dev profile.
CFG_COMMON = {"test": True, "debug_assertions": True, "target_pointer_width": "64",
              "target_endian": "little", "panic": "unwind"}


class Build(frozenset):
    """The features on in a crate's test build, with the cfg values of the
    platform it runs on (PLATFORMS), or none: then a platform cfg is
    unknown (None)."""

    def __new__(cls, features=(), platform=None):
        self = super().__new__(cls, features)
        self.platform = platform
        return self


def _cfg_tokens(body):
    return [(("name", t.group(1)) if t.group(1) is not None else ("str", t.group(2))
             if t.group(2) is not None else ("char", t.group(3)))
            for t in CFG_TOKEN.finditer(body) if t.group().strip()]


def _cfg_parse(tokens, pos, features):
    """(the value of the cfg predicate at tokens[pos], the position after
    it). Raises IndexError or ValueError on one that does not parse."""
    platform = getattr(features, "platform", None)
    values = {**CFG_COMMON, **platform} if platform is not None else {"test": True}
    kind, word = tokens[pos]
    pos += 1
    if kind != "name":
        raise ValueError(word)
    if pos < len(tokens) and tokens[pos] == ("char", "="):
        kind, value = tokens[pos + 1]
        pos += 2
        if kind != "str":
            raise ValueError(value)
        if word == "feature":
            return value in features, pos
        if platform is None:
            return None, pos
        if word == "target_has_atomic":
            return value in ("8", "16", "32", "64", "ptr"), pos
        # Any other key (one set with --cfg, say) is unset in CI.
        return values.get(word) == value, pos
    if pos < len(tokens) and tokens[pos] == ("char", "("):
        pos += 1
        args = []
        while tokens[pos] != ("char", ")"):
            value, pos = _cfg_parse(tokens, pos, features)
            args.append(value)
            if tokens[pos] == ("char", ","):
                pos += 1
        pos += 1
        if word == "not" and len(args) == 1:
            return (None if args[0] is None else not args[0]), pos
        if word == "all":
            return (False if False in args else (True if all(a is True for a in args) else None)), pos
        if word == "any":
            return (True if True in args else (False if all(a is False for a in args) else None)), pos
        return None, pos
    if platform is None:
        return (True if word == "test" else None), pos
    # A name no platform sets (miri, doc, one set with --cfg) is off in CI.
    return values.get(word) is True, pos


def cfg_value(attr, features):
    """What a `#[cfg(...)]` attribute's predicate is in a test build with
    `features` on: True or False. With no platform (a Build's), None when
    it depends on the platform (`unix`, `target_os = "macos"`). None too
    for an attribute that is no cfg or does not parse."""
    m = CFG_BODY.fullmatch(attr.strip())
    if not m:
        return None
    tokens = _cfg_tokens(m.group(1))
    try:
        value, pos = _cfg_parse(tokens, 0, features)
        return value if pos == len(tokens) else None
    except (IndexError, ValueError):
        return None


def cfg_attr_ignores(attr, features):
    """Whether a `#[cfg_attr(pred, ignore)]` attribute ignores its test in
    a test build with `features` on: unless pred is false (one that does
    not parse ignores it, failing closed)."""
    m = CFG_ATTR_BODY.fullmatch(attr.strip())
    if not m:
        return False
    tokens = _cfg_tokens(m.group(1))
    try:
        value, pos = _cfg_parse(tokens, 0, features)
    except (IndexError, ValueError):
        value, pos = None, 0
    return ("name", "ignore") in tokens[pos:] and value is not False


def cfg_off(code, raw, features):
    """Whether attributes (`code` masked, `raw` the same text as written)
    hold a cfg that is false in a test build with `features` on."""
    return any(cfg_value(raw[m.start():m.end()], features) is False for m in RUST_ATTR.finditer(code))


def rust_ignored(code, raw, features):
    """Whether attributes (as for cfg_off) ignore a test: `#[ignore]`, or
    a `#[cfg_attr(pred, ignore)]` whose pred is not false."""
    return bool(RUST_IGNORE_ATTR.search(code)) or any(
        cfg_attr_ignores(raw[m.start():m.end()], features) for m in RUST_ATTR.finditer(code))


def _rust_item_end(code, i):
    """The end of the item whose body (`{ }`) or `;` comes first after i."""
    n = len(code)
    while i < n and code[i] not in "{;":
        i += 1
    if i >= n or code[i] == ";":
        return min(i + 1, n)
    depth, i = 1, i + 1
    while i < n and depth:
        depth += {"{": 1, "}": -1}.get(code[i], 0)
        i += 1
    return i


def rust_scan(raw, code, features=frozenset(), runs=None):
    """(whether Rust code holds a test case, [(start, end)] of the code
    that never runs). `code` is `raw` masked. A case is a `#[test]` fn
    (or `#[tokio::test]` and the like) with no `#[ignore]` (nor a
    `#[cfg_attr(..., ignore)]` that applies) and no cfg that is false
    with `features` on, outside the modules whose cfg is. `runs(fn name,
    [names of the modules around it])`, when given, says whether the test
    run picks the case (a nextest filter); a case it does not pick never
    runs either."""
    mods = rust_mods(raw, code)
    if rust_cfg_off(raw, code, mods, features):
        return False, [(0, len(code))]
    dead = [(m["item_start"], m["body"][1]) for m in mods if m["inline"] and m["off"]]
    off_mods = list(dead)
    has = False
    for m in RUST_FN.finditer(code):
        start = m.start()
        if any(a <= start < b for a, b in off_mods):
            continue
        attrs, raw_attrs = m.group(1), raw[m.start(1):m.end(1)]
        if rust_ignored(attrs, raw_attrs, features) or cfg_off(attrs, raw_attrs, features):
            dead.append((start, _rust_item_end(code, m.end())))
            continue
        if not RUST_TEST_ATTR.search(attrs):
            continue
        name = re.match(r"\s*(\w*)", code[m.end():]).group(1)
        around = [x["name"] for x in mods if x["body"] and x["body"][0] <= start < x["body"][1]]
        if runs is None or runs(name, around):
            has = True
        else:
            dead.append((start, _rust_item_end(code, m.end())))
    return has, dead



def _py_skipped(node):
    """Whether a class or function has an unconditional skip decorator:
    `@skip`, `@skip("why")`, `@skipIf(True, ...)` or `@skipUnless(False,
    ...)`, bare or as `unittest.`."""
    for deco in node.decorator_list:
        call = deco if isinstance(deco, ast.Call) else None
        func = call.func if call else deco
        name = func.attr if isinstance(func, ast.Attribute) else getattr(func, "id", None)
        first = call.args[0] if call and call.args else None
        if name == "skip" or (isinstance(first, ast.Constant) and (
                (name == "skipIf" and first.value is True) or (name == "skipUnless" and first.value is False))):
            return True
    return False


def _py_main_guard(node):
    """Whether a node is `if __name__ == "__main__":`, whose body test
    discovery never runs."""
    test = node.test if isinstance(node, ast.If) else None
    if not isinstance(test, ast.Compare) or len(test.ops) != 1 or not isinstance(test.ops[0], ast.Eq):
        return False
    sides = [test.left, test.comparators[0]]
    return (any(isinstance(s, ast.Name) and s.id == "__name__" for s in sides)
            and any(isinstance(s, ast.Constant) and s.value == "__main__" for s in sides))


def _py_classes(body):
    """The classes a module defines at its top level, also under `if`,
    `try` and `with` (unittest loads only the module's own names), but
    not in the body of `if __name__ == "__main__":`."""
    for node in body:
        if isinstance(node, ast.ClassDef):
            yield node
        elif not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            fields = ("orelse",) if _py_main_guard(node) else ("body", "orelse", "finalbody", "handlers")
            for field in fields:
                yield from _py_classes(getattr(node, field, None) or [])


# unittest's test case classes: "async" for the one that awaits its
# `async def` tests.
PY_TEST_CASES = {"TestCase": "sync", "IsolatedAsyncioTestCase": "async"}


def _py_test_case(cls, local, seen=()):
    """Whether a class is a TestCase: "async" when it is an
    IsolatedAsyncioTestCase (which awaits `async def` tests), "sync" for
    another TestCase, None when it is none. A TestCase has a base named
    exactly so (`unittest.TestCase`, `IsolatedAsyncioTestCase`), or a
    class of the same module that is one. A base from another module is
    not followed (it fails closed)."""
    kinds = set()
    for base in cls.bases:
        name = base.attr if isinstance(base, ast.Attribute) else getattr(base, "id", None)
        if name in PY_TEST_CASES:
            kinds.add(PY_TEST_CASES[name])
        elif isinstance(base, ast.Name) and base.id in local and base.id not in seen:
            kinds.add(_py_test_case(local[base.id], local, {*seen, cls.name}))
    return "async" if "async" in kinds else ("sync" if "sync" in kinds else None)


def _line_starts(text):
    starts = [0]
    starts += [m.end() for m in re.finditer("\n", text)]
    return starts


def python_scan(text):
    """(whether the file has a case, [(start, end)] of the code that never
    runs as a test). A case is a `def test...` method in the body of a
    TestCase class (`async def` only in an IsolatedAsyncioTestCase: a
    plain TestCase never awaits it), neither one under an unconditional
    skip. The code that never runs: skipped classes and functions, with
    their decorators, those `async def` tests, and the `if __name__ ==
    "__main__":` block. `text` is the
    file itself (not masked): one that does not parse loads no tests."""
    try:
        module = ast.parse(text)
    except (SyntaxError, ValueError):
        return False, [(0, len(text))]
    starts = _line_starts(text)

    def span(node, first=None):
        first = node.lineno if first is None else first
        end = starts[node.end_lineno] if node.end_lineno < len(starts) else len(text)
        return starts[first - 1], end

    dead = [span(node, node.decorator_list[0].lineno if node.decorator_list else None)
            for node in ast.walk(module)
            if isinstance(node, (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)) and _py_skipped(node)]
    dead += [span(node) for node in module.body if _py_main_guard(node)]
    classes = list(_py_classes(module.body))
    local = {cls.name: cls for cls in classes}
    has = False
    for cls in classes:
        kind = _py_test_case(cls, local)
        if not kind or _py_skipped(cls):
            continue
        for node in cls.body:
            if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) or not node.name.startswith("test") \
                    or _py_skipped(node):
                continue
            if isinstance(node, ast.AsyncFunctionDef) and kind != "async":
                dead.append(span(node, node.decorator_list[0].lineno if node.decorator_list else None))
            else:
                has = True
    return has, dead



def scenario_has_steps(text):
    """Whether an h7-qa scenario has a step: one with none runs green
    and checks nothing. One that does not parse runs nothing."""
    try:
        steps = tomllib.loads(text).get("step")
    except tomllib.TOMLDecodeError:
        return False
    return isinstance(steps, list) and any(isinstance(s, dict) and s for s in steps)


JS_SUFFIXES = (".ts", ".tsx", ".js", ".mjs")
# How a comment line starts, by file type.
COMMENT = {".rs": "//", ".py": "#", ".toml": "#", ".luau": "--", **{s: "//" for s in JS_SUFFIXES}}


def scan(rel, code, text, features=frozenset(), runs=None):
    """(whether test code holds a test case, [(start, end)] of the code
    that never runs as a test: skipped calls, ignored fns, code a cfg
    removes). `code` is `text` with strings and comments blanked; Python
    and TOML are parsed from `text`. A scenario is a case when it has a
    step. `features` and `runs` are for Rust (rust_scan)."""
    suffix = "." + rel.rsplit(".", 1)[-1]
    if suffix == ".rs":
        return rust_scan(text, code, features, runs)
    if suffix == ".py":
        return python_scan(text)
    if suffix in JS_SUFFIXES:
        return js_scan(code, E2E_FILTER in rel)
    if suffix == ".luau":
        return bool(LUAU_CASE.search(code)), []
    return scenario_has_steps(text), []


def widen(text, spans, comment):
    """Each span from the start of its line, and over the comment lines
    right above it: a marker there names the code below."""
    out = []
    for a, b in spans:
        a = text.rfind("\n", 0, a) + 1
        while a > 0:
            prev = text.rfind("\n", 0, a - 1) + 1
            if not text[prev:a - 1].strip().startswith(comment):
                break
            a = prev
        out.append((a, b))
    return out


# Rust: a `mod name {` (an inline module) or `mod name;` (a module in a
# file) item and the attributes before it (`#[cfg(test)]`, `#[path]`).
RUST_MOD = re.compile(r"((?:#\[[^\]]*\]\s*)*)(?:pub(?:\([^)]*\))?\s+)?\bmod\s+(\w+)\s*([{;])")
CFG_TEST = re.compile(r"#\[\s*cfg\s*\(\s*test\s*\)\s*\]")
RUST_PATH_ATTR = re.compile(r'#\[path\s*=\s*"([^"]*)"\s*\]')
RUST_CHAR = re.compile(r"b?'(?:[^'\\\n]|\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]{1,6}\}|.))'")
RUST_RAW_STRING = re.compile(r'[bc]?r(#*)"')
# A comment line: only whitespace before the comment, so a marker inside
# a string or after code does not count. The ids end at a space or the
# end of the line, so `P-GIT-01-typo` names nothing.
MARKER = re.compile(r"^[ \t]*(?:--|//|#)[ \t]*parity:[ \t]*(P-[A-Z]+-\d+(?:[ \t]*,[ \t]*P-[A-Z]+-\d+)*)"
                    r"(?=[ \t]|$)", re.MULTILINE)
PARITY_LINE = re.compile(r"^\s*Parity:(.*)$")


def read_text(path):
    """A text file, without a byte order mark."""
    with open(path, encoding="utf-8-sig") as f:
        return f.read()


def load_ledger(root=ROOT):
    return tomllib.loads(read_text(Path(root) / LEDGER))


def norm_path(path):
    """A path someone wrote (the ledger, a file of paths) as a repository
    path: `/` separators and no leading `./`. Paths from git -z are used
    as they are."""
    path = path.lstrip("\ufeff").replace("\\", "/")
    while path.startswith("./"):
        path = path[2:]
    return path


def join_path(folder, path):
    """`folder/path` with `.` and `..` resolved (a `#[path]` attribute)."""
    return posixpath.normpath(f"{folder}/{path}" if folder else path)


def workspace_crates(root):
    """The folders of the Cargo workspace's crates (`.` for a root
    package): the members of the root Cargo.toml, less its exclude."""
    root = Path(root)
    try:
        manifest = tomllib.loads(read_text(root / "Cargo.toml"))
    except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError):
        return set()
    workspace = manifest.get("workspace") or {}
    crates = {"."} if "package" in manifest else set()
    for member in workspace.get("members") or []:
        member = norm_path(member).rstrip("/")
        if any(c in member for c in "*?["):
            crates |= {p.relative_to(root).as_posix() for p in root.glob(member) if (p / "Cargo.toml").is_file()}
        else:
            crates.add(member)
    return crates - {norm_path(p).rstrip("/") for p in workspace.get("exclude") or []}


def crate_of(rel, crates):
    """The innermost crate folder that holds a file, or None."""
    owners = [c for c in crates if c == "." or rel.startswith(f"{c}/")]
    return max(owners, key=lambda c: 0 if c == "." else len(c), default=None)


def python_runs(rel, packages=()):
    """Whether one of the python job's unittest discover runs loads a file.
    Below its start folder, discover enters packages only: `packages` are
    the folders that hold an __init__.py."""
    folder, _, name = rel.rpartition("/")
    if not name[:-3].isidentifier():
        return False
    for start, pattern in PY_SUITES:
        if not fnmatch.fnmatchcase(name, pattern) or not (folder == start or folder.startswith(f"{start}/")):
            continue
        parts = folder[len(start):].strip("/").split("/") if folder != start else []
        if all(f"{start}/{'/'.join(parts[:k + 1])}" in packages for k in range(len(parts))):
            return True
    return False


def is_test_file(rel, crates=(), packages=()):
    """Whether a CI job runs a file as a test, by its path (relative, `/`
    separators). `crates` are the workspace's crate folders and `packages`
    the Python package folders. The modules a Rust test declares are found
    by rust_modules."""
    name = rel.rsplit("/", 1)[-1]
    parts = rel.split("/")
    if name.endswith(".luau"):
        # ci.yml's `compgen -G "tests/*.spec.luau"` skips dotfiles.
        return (name.endswith(".spec.luau") and not name.startswith(".") and len(parts) == 4
                and parts[0] in PLUGIN_DIRS and parts[2] == "tests")
    if name.endswith((".ts", ".tsx", ".js", ".mjs")):
        return rel.startswith(BUN_DIRS) and bool(BUN_TEST.search(name))
    if name.endswith(".py"):
        return python_runs(rel, packages)
    if name.endswith(".toml"):
        return rel.startswith(SCENARIOS)
    if name.endswith(".rs"):
        crate = crate_of(rel, crates)
        if crate is None:
            return False
        inner = (rel if crate == "." else rel[len(crate) + 1:]).split("/")
        # Cargo's test targets: tests/x.rs and tests/x/main.rs.
        return inner[0] == "tests" and (len(inner) == 2 or (len(inner) == 3 and inner[2] == "main.rs"))
    return False


def rust_mask(text, comments=True):
    """Rust source with its strings, char literals and block comments
    blanked, and its line comments too unless `comments` is false (same
    length, newlines kept), so braces, `mod` and markers in them do not
    count. With `comments` false, block comments are filled with
    BLOCK_FILL instead of spaces."""
    out = list(text)
    n = len(text)

    def blank(a, b, fill=" "):
        for k in range(a, b):
            if out[k] != "\n":
                out[k] = fill

    i = 0
    while i < n:
        c = text[i]
        block = False
        ident_before = i > 0 and (text[i - 1].isalnum() or text[i - 1] == "_")
        comment = False
        if text.startswith("//", i):
            comment = True
            j = text.find("\n", i)
            j = n if j < 0 else j
        elif text.startswith("/*", i):
            block = True
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
        elif c in "bcr" and not ident_before and (m := RUST_RAW_STRING.match(text, i)):
            end = text.find('"' + m.group(1), m.end())
            j = n if end < 0 else end + 1 + len(m.group(1))
        elif c == '"' or (c in "bc" and not ident_before and text.startswith('"', i + 1)):
            j = i + (1 if c == '"' else 2)
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            j = min(j + 1, n)
        elif c in "'b" and (c == "'" or not ident_before) and (m := RUST_CHAR.match(text, i)):
            j = m.end()
        else:
            i += 1
            continue
        if comments or not comment:
            blank(i, j, BLOCK_FILL if block and not comments else " ")
        i = j
    return "".join(out)


def _quoted_end(text, i, quote, escapes=True, multiline=False):
    """The end of a quoted string whose body starts at i: after the
    closing quote, at the newline of an unclosed one-line string, or at
    the end of the text."""
    n = len(text)
    while i < n:
        if escapes and text[i] == "\\":
            i += 2
        elif text.startswith(quote, i):
            return i + len(quote)
        elif text[i] == "\n" and not multiline:
            return i
        else:
            i += 1
    return n


def _js_code_end(text, i):
    """After the `}` that closes the `${` before i, in a JavaScript
    template."""
    n, depth = len(text), 0
    while i < n:
        end = _js_comment_end(text, i) or _js_string_end(text, i)
        if end:
            i = end
            continue
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            if not depth:
                return i + 1
            depth -= 1
        i += 1
    return n


def _js_comment_end(text, i):
    if text.startswith("//", i):
        j = text.find("\n", i)
        return len(text) if j < 0 else j
    if text.startswith("/*", i):
        j = text.find("*/", i + 2)
        return len(text) if j < 0 else j + 2
    return None


# A `/` after one of these (or a keyword below, or nothing) starts a
# regular expression; after a value it divides.
JS_REGEX_AFTER = set("(,=:[!&|?{};+-*%~^<>")
JS_REGEX_WORDS = {"return", "typeof", "case", "do", "else", "in", "instanceof", "new", "void",
                  "delete", "throw", "yield", "await", "of"}


def _js_regex_end(text, i):
    """The end of a regular expression literal at i, or None when the `/`
    there divides."""
    j = i - 1
    while j >= 0 and text[j] in " \t\r\n":
        j -= 1
    if j >= 1 and text[j] in "+-" and text[j - 1] == text[j]:
        return None
    if j >= 0 and text[j] not in JS_REGEX_AFTER:
        k = j
        while k >= 0 and (text[k].isalnum() or text[k] in "_$"):
            k -= 1
        if text[k + 1:j + 1] not in JS_REGEX_WORDS:
            return None
    i, n, in_class = i + 1, len(text), False
    while i < n and text[i] != "\n":
        c = text[i]
        if c == "\\":
            i += 2
            continue
        if in_class:
            in_class = c != "]"
        elif c == "[":
            in_class = True
        elif c == "/":
            return i + 1
        i += 1
    return min(i, n)


def _js_string_end(text, i):
    c = text[i]
    if c in "'\"":
        return _quoted_end(text, i + 1, c)
    if c == "/":
        return _js_regex_end(text, i)
    if c != "`":
        return None
    i, n = i + 1, len(text)
    while i < n:
        if text[i] == "\\":
            i += 2
        elif text[i] == "`":
            return i + 1
        elif text.startswith("${", i):
            i = _js_code_end(text, i + 2)
        else:
            i += 1
    return n


LUA_LONG = re.compile(r"\[(=*)\[")


def _lua_long_end(text, m):
    j = text.find("]" + m.group(1) + "]", m.end())
    return len(text) if j < 0 else j + len(m.group(1)) + 2


def _lua_comment_end(text, i):
    if not text.startswith("--", i):
        return None
    if m := LUA_LONG.match(text, i + 2):
        return _lua_long_end(text, m)
    j = text.find("\n", i)
    return len(text) if j < 0 else j


def _lua_string_end(text, i):
    if text[i] in "'\"`":
        return _quoted_end(text, i + 1, text[i])
    if m := LUA_LONG.match(text, i):
        return _lua_long_end(text, m)
    return None


def _hash_comment_end(text, i):
    if text[i] != "#":
        return None
    j = text.find("\n", i)
    return len(text) if j < 0 else j


def _py_string_end(text, i):
    for quote in ('"""', "'''", '"', "'"):
        if text.startswith(quote, i):
            return _quoted_end(text, i + len(quote), quote, multiline=len(quote) == 3)
    return None


def _toml_string_end(text, i):
    for quote in ('"""', "'''", '"', "'"):
        if text.startswith(quote, i):
            return _quoted_end(text, i + len(quote), quote, escapes=quote[0] == '"', multiline=len(quote) == 3)
    return None


# (comment end, string end) by file type: each gives the end of a comment
# or string that starts at i, or None.
SCANNERS = {
    ".py": (_hash_comment_end, _py_string_end),
    ".toml": (_hash_comment_end, _toml_string_end),
    ".luau": (_lua_comment_end, _lua_string_end),
    ".ts": (_js_comment_end, _js_string_end),
    ".tsx": (_js_comment_end, _js_string_end),
    ".js": (_js_comment_end, _js_string_end),
    ".mjs": (_js_comment_end, _js_string_end),
}


# What a block comment turns into when line comments are kept: not
# whitespace, so a comment after it on its line is no comment line.
BLOCK_FILL = "*"
# How a block comment starts, by file type (Python and TOML have none).
BLOCK_COMMENT = {".luau": re.compile(r"--\[=*\["), **{s: re.compile(r"/\*") for s in JS_SUFFIXES}}


def mask_strings(text, suffix, comments=False):
    """A Python, TOML, Luau or JavaScript file with its strings blanked
    and its block comments filled with BLOCK_FILL (same length, newlines
    kept), and all its comments blanked when `comments`, so a marker line
    inside a multiline string or a block comment does not count."""
    comment_end, string_end = SCANNERS[suffix]
    block = BLOCK_COMMENT.get(suffix)
    out = list(text)

    def blank(a, b, fill=" "):
        for k in range(a, b):
            if out[k] != "\n":
                out[k] = fill

    i, n = 0, len(text)
    while i < n:
        end = comment_end(text, i)
        if end is not None:
            if comments:
                blank(i, end)
            elif block and block.match(text, i):
                blank(i, end, BLOCK_FILL)
            i = end
            continue
        end = string_end(text, i)
        if end is None:
            i += 1
            continue
        blank(i, end)
        i = end
    return "".join(out)


def rust_mods(text, masked=None):
    """The `mod` items of a Rust file: dicts of name, attrs (their text),
    inline (whether `mod name { }`), body (start, end of the text between
    the braces), path (the names of the inline modules around it) and test
    (whether it is under `#[cfg(test)]`, its own or an outer module's)."""
    masked = rust_mask(text) if masked is None else masked
    mods = []
    for match in RUST_MOD.finditer(masked):
        item = {"name": match.group(2), "attrs": text[match.start(1):match.end(1)], "code_attrs": match.group(1),
                "inline": match.group(3) == "{", "start": match.start(2), "item_start": match.start(),
                "body": None}
        item["test"] = bool(CFG_TEST.search(match.group(1)))
        if item["inline"]:
            depth, end = 1, match.end()
            while end < len(masked) and depth:
                depth += {"{": 1, "}": -1}.get(masked[end], 0)
                end += 1
            item["body"] = (match.end(), end - 1 if not depth else end)
        mods.append(item)
    for item in mods:
        outer = [m for m in mods if m["body"] and m["body"][0] <= item["start"] < m["body"][1]]
        outer.sort(key=lambda m: m["body"][0])
        item["path"] = [m["name"] for m in outer]
        item["outer"] = outer
        item["test"] = item["test"] or any(m["test"] for m in outer)
        item["outer_test"] = any(m["test"] for m in outer)
    return mods


def rust_cfg_off(text, masked, mods, features):
    """Sets each of `mods` (rust_mods) "off" when a cfg that is false with
    `features` on removes it: its own (`#[cfg(feature = "x")] mod t`), one
    inside it (`#![cfg(...)]`) or an outer module's. Returns whether an
    inner cfg removes the whole file (`#![cfg(feature = "discord")]`)."""
    inner_off, file_off = set(), False
    for m in RUST_INNER_CFG.finditer(masked):
        if cfg_value(text[m.start():m.end()], features) is not False:
            continue
        around = [k for k, x in enumerate(mods) if x["body"] and x["body"][0] <= m.start() < x["body"][1]]
        if around:
            inner_off.add(max(around, key=lambda k: mods[k]["body"][0]))
        else:
            file_off = True
    for k, item in enumerate(mods):
        item["off"] = k in inner_off or cfg_off(item["code_attrs"], item["attrs"], features)
    for item in mods:
        item["off"] = item["off"] or any(m["off"] for m in item["outer"])
    return file_off


def rust_test_blocks(text, masked=None, features=frozenset()):
    """[(start, end)] of the outermost `#[cfg(test)] mod name { ... }`
    blocks of a Rust file that no false cfg removes: the text between
    the braces."""
    masked = rust_mask(text) if masked is None else masked
    mods = rust_mods(text, masked)
    if rust_cfg_off(text, masked, mods, features):
        return []
    return [m["body"] for m in mods if m["inline"] and m["test"] and not m["outer_test"] and not m["off"]]


# The ci-testkit run (ci.yml's Testkit tests step, its profile in
# .config/nextest.toml): these crates built with the testkit feature,
# and only the tests the profile's filter names (`binary(testkit) |
# binary(crash) | binary(/^chaos_/) | test(testkit)`). tools/test_parity.py
# checks that they agree.
TESTKIT_CRATES = ("server/h7-core", "server/h7-server")
TESTKIT_FEATURE = "testkit"
TESTKIT_BINARY = re.compile(r"testkit|crash|chaos_\w*")


def crate_features(manifest, extra=()):
    """The features a test build turns on in a crate: `default` (when the
    crate has it), its default ones and `extra`, with those they turn on
    in the same crate. A feature that only another crate turns on is off
    (it fails closed)."""
    table = (manifest or {}).get("features") or {}
    on, todo = {"default"} & set(table), [*(table.get("default") or []), *extra]
    while todo:
        name = todo.pop()
        if isinstance(name, str) and name != "default" and name in table and name not in on:
            on.add(name)
            todo += [f for f in table[name] or [] if isinstance(f, str)]
    return on


def testkit_picks(places, name, around):
    """Whether the ci-testkit filter picks a case: by its test binary, or
    by `testkit` in its test name, `a::b::name` (the module path of its
    file in the binary, the modules around the case in the file, its fn
    name). `places` are the (binary, module path) the file is compiled
    at; the binary is "" for a crate's own (unit test) binary."""
    return any(TESTKIT_BINARY.fullmatch(binary) or TESTKIT_FEATURE in "::".join([*path, *around, name])
               for binary, path in places)


def rust_builds(crates, manifests):
    """The Rust test runs of CI, on each platform (PLATFORMS): [(crates,
    {crate: Build}, picks)]. `picks(places, fn name, module names)` says
    whether the run picks a case (testkit_picks); None when it runs them
    all."""
    manifests = manifests or {}
    kit = {c for c in TESTKIT_CRATES if c in crates}
    builds = []
    for platform in PLATFORMS.values():
        builds.append((set(crates), {c: Build(crate_features(manifests.get(c)), platform) for c in crates}, None))
        if kit:
            builds.append((kit, {c: Build(crate_features(manifests.get(c), [TESTKIT_FEATURE]), platform)
                                 for c in kit}, testkit_picks))
    return builds


def test_binary(target):
    """The name of a test target's binary (tests/x.rs, tests/x/main.rs,
    a [[test]] path: x)."""
    folder, _, name = target.rpartition("/")
    return folder.rpartition("/")[2] if name == "main.rs" else name[:-3]


def rust_mod_dir(rel, root=False):
    """The folder of the files of a Rust file's `mod name;` modules: its
    own folder for a crate root (`root`) or a mod.rs, else the folder named
    after it (src/a.rs: src/a/; tests/common.rs reached as a module:
    tests/common/)."""
    folder, _, name = rel.rpartition("/")
    stem = name[:-3]
    if root or stem == "mod":
        return folder
    return f"{folder}/{stem}" if folder else stem


def rust_mod_file(rel, item, files, root=False):
    """The file of a `mod name;` item of `rel` (a crate root when `root`),
    or None."""
    inline = "/".join([rust_mod_dir(rel, root)] + item["path"]).strip("/")
    path = RUST_PATH_ATTR.search(item["attrs"])
    if path:
        # Relative to the file's folder, or inside inline modules to theirs.
        folder = inline if item["path"] else rel.rpartition("/")[0]
        candidates = [join_path(folder, norm_path(path.group(1)))]
    else:
        prefix = f"{inline}/" if inline else ""
        candidates = [f"{prefix}{item['name']}.rs", f"{prefix}{item['name']}/mod.rs"]
    return next((c for c in candidates if c in files), None)


def crate_targets(crates, files, manifests=None):
    """{path: whether it is a test target} of the workspace's Rust crate
    roots: src/lib.rs, src/main.rs, src/bin/x.rs, src/bin/x/main.rs,
    tests/x.rs and tests/x/main.rs, and the `path` of a crate manifest's
    [lib], [[bin]] and [[test]] tables. `files` are the repository's Rust
    files; `manifests` maps a crate folder to its parsed Cargo.toml."""
    targets = {}
    for rel in files:
        crate = crate_of(rel, crates)
        if crate is None:
            continue
        inner = (rel if crate == "." else rel[len(crate) + 1:]).split("/")
        if is_test_file(rel, crates):
            targets[rel] = True
        elif inner in (["src", "lib.rs"], ["src", "main.rs"]) or (
                inner[:2] == ["src", "bin"] and (len(inner) == 3 or (len(inner) == 4 and inner[3] == "main.rs"))):
            targets.setdefault(rel, False)
    for crate, manifest in (manifests or {}).items():
        tables = [(manifest.get("lib") or {}, False)]
        tables += [(t, False) for t in manifest.get("bin") or []]
        tables += [(t, True) for t in manifest.get("test") or []]
        for table, test in tables:
            path = table.get("path") if isinstance(table, dict) else None
            if isinstance(path, str):
                rel = join_path("" if crate == "." else crate, norm_path(path))
                if rel in files:
                    targets[rel] = targets.get(rel, False) or test
    return targets


def rust_modules(sources, crates=(), manifests=None, features=None, only=None):
    """(reached, tests, places): the Rust files Cargo compiles, walking
    `mod name;` items from the crate roots (crate_targets), those of them
    that are test code (test targets, the files of `#[cfg(test)] mod
    name;` and every module below either) and {file: {(crate root, its
    module path there, a tuple of names)}}. A file no crate root reaches is not compiled, so
    nothing in it counts; nor does one that a cfg false with `features`
    ({crate: features on}) removes. `only` limits the crate roots to
    some crates. `sources` maps paths to text."""
    features = features or {}
    roots = crate_targets(crates, sources, manifests)
    # (path, test, whether it is reached as a crate root, the root, the
    # module path from the root)
    pending = [(rel, test, True, rel, ()) for rel, test in roots.items()
               if only is None or crate_of(rel, crates) in only]
    seen, live = set(), set()
    while pending:
        entry = pending.pop()
        if entry in seen:
            continue
        seen.add(entry)
        rel, test, root, target, modpath = entry
        text = sources[rel]
        code = rust_mask(text)
        mods = rust_mods(text, code)
        if rust_cfg_off(text, code, mods, features.get(crate_of(rel, crates), set())):
            continue
        live.add(entry)
        for item in mods:
            if not item["inline"] and not item["off"]:
                path = rust_mod_file(rel, item, sources, root)
                if path is not None:
                    pending.append((path, test or item["test"], False, target,
                                    (*modpath, *item["path"], item["name"])))
    places = {}
    for rel, _, _, target, modpath in live:
        places.setdefault(rel, set()).add((target, modpath))
    return {e[0] for e in live}, {e[0] for e in live if e[1]}, places


def test_parts(rel, text, rust=(set(), set()), packages=(), features=frozenset()):
    """[(text, code, raw)]: the parts of a file whose markers count, each
    with its strings blanked (so a marker line inside one does not count),
    again as code, with its comments blanked too, and as written. All of
    a test file; each test module of another Rust file that a crate
    compiles; else none. `rust` is rust_modules' (reached, tests), with
    `features` on in the file's crate."""
    if rel.endswith(".rs"):
        reached, tests = rust[:2]
        if rel in tests:
            return [(rust_mask(text, comments=False), rust_mask(text), text)]
        if rel not in reached:
            return []  # no crate root reaches it: Cargo never compiles it
        code = rust_mask(text)
        keep = rust_mask(text, comments=False)
        return [(keep[a:b], code[a:b], text[a:b]) for a, b in rust_test_blocks(text, code, features)]
    if not is_test_file(rel, packages=packages):
        return []
    suffix = "." + rel.rsplit(".", 1)[-1]
    return [(mask_strings(text, suffix), mask_strings(text, suffix, comments=True), text)]


def find_tests(root=ROOT):
    """{row id: [paths of files whose comments name it]}, paths relative
    to root with `/` separators."""
    root = Path(root)
    sources = {}
    packages = set()
    crates = workspace_crates(root)
    for dirpath, dirnames, filenames in os.walk(root):
        rel_dir = Path(dirpath).relative_to(root).as_posix()
        dirnames[:] = sorted(
            d for d in dirnames
            if d not in SKIP_DIRS and (d if rel_dir == "." else f"{rel_dir}/{d}") not in SKIP_PATHS
        )
        if "__init__.py" in filenames:
            packages.add(rel_dir)
        for name in sorted(filenames):
            path = Path(dirpath) / name
            if path.suffix not in TEST_SUFFIXES:
                continue
            try:
                text = read_text(path)
            except (UnicodeDecodeError, OSError):
                continue
            if path.suffix == ".rs" or "parity:" in text:
                sources[path.relative_to(root).as_posix()] = text
    manifests = {}
    for crate in crates:
        try:
            manifests[crate] = tomllib.loads(read_text(root / crate / "Cargo.toml"))
        except (OSError, UnicodeDecodeError, tomllib.TOMLDecodeError):
            pass
    rust_sources = {rel: text for rel, text in sources.items() if rel.endswith(".rs")}
    runs = [(rust_modules(rust_sources, crates, manifests, features, only), features, picks)
            for only, features, picks in rust_builds(crates, manifests)]
    test_roots = {rel for rel, test in crate_targets(crates, rust_sources, manifests).items() if test}
    found = {}

    def add(rel, counted, code, raw, features=frozenset(), picks=None):
        has, dead = scan(rel, code, raw, features, picks)
        if not has:
            return
        dead = widen(counted, dead, COMMENT["." + rel.rsplit(".", 1)[-1]])
        for match in MARKER.finditer(counted):
            if any(a <= match.start() < b for a, b in dead):
                continue  # in code that never runs as a test
            for rid in re.split(r"\s*,\s*", match.group(1)):
                paths = found.setdefault(rid, [])
                if rel not in paths:
                    paths.append(rel)

    for rel, text in sources.items():
        if "parity:" not in text:
            continue
        if not rel.endswith(".rs"):
            for part in test_parts(rel, text, packages=packages):
                add(rel, *part)
            continue
        crate = crate_of(rel, crates)
        for (reached, tests, places), features, picks in runs:
            on = features.get(crate, set())
            if picks is not None:
                # A crate's own test binary matches no binary() filter.
                at = [(test_binary(t) if t in test_roots else "", path) for t, path in places.get(rel, ())]
                picks = (lambda name, around, picks=picks, at=at: picks(at, name, around))
            for part in test_parts(rel, text, (reached, tests), features=on):
                add(rel, *part, on, picks)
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
        for field in ("given", "when", "then", "note"):
            if field in row and not isinstance(row[field], str):
                problems.append(f"{rid}: {field} must be a string")
        if "new" in row and not isinstance(row["new"], bool):
            problems.append(f"{rid}: new must be true or false")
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
        match = PARITY_LINE.match(line.lstrip("\ufeff"))
        if not match:
            continue
        for word in re.split(r"[,\s]+", match.group(1)):
            if not word:
                continue
            (ids if ID.fullmatch(word) else junk).append(word)
    return ids, junk


def under(path, prefixes):
    return any(path.startswith(p) for p in prefixes)


def v1_paths(area):
    """An area table's v1 path prefixes, each ending in `/`."""
    paths = []
    for p in (area.get("v1") if isinstance(area, dict) else None) or []:
        if isinstance(p, str) and p:
            p = norm_path(p).rstrip("/") + "/"
            if p not in paths:
                paths.append(p)
    return paths


def v1_prefixes(*ledgers):
    """{area: [v1 path prefixes]} over all the ledgers given."""
    areas = {}
    for ledger in ledgers:
        for name, area in (ledger.get("areas") or {}).items():
            paths = areas.setdefault(name, [])
            paths.extend(p for p in v1_paths(area) if p not in paths)
    return areas


def deletions(removed, renamed, areas):
    """[(path, area)]: each removed path under an area's v1 paths, and the
    old path of each rename that leaves an area's v1 paths. A move within
    one area's v1 paths (plugin-registry/git/ to plugins/git/ once both are
    listed) is not a deletion; a move into another area's is. Paths are
    repository paths, as git gives them (read_lines and read_renames
    normalize what people write)."""
    out = []
    for path in removed:
        out += [(path, name) for name, prefixes in areas.items() if under(path, prefixes)]
    for old, new in renamed:
        out += [(old, name) for name, prefixes in areas.items()
                if under(old, prefixes) and not under(new, prefixes)]
    return out


def check_pr(ledger, tests, body, removed, renamed=(), base=None, pr=None, merge=False):
    """(problems, ticked ids) for a pull request. `ledger` is the pull
    request's ledger, `base` the base branch's (None or {} when it has
    none). `merge` is for a branch merge (v2 into staging, a release into
    master), which brings rows other pull requests did: it skips the rule
    that a ticked row lists `pr` and the rule that a row marked done is
    ticked."""
    base = base or {}
    problems = check_ledger(ledger, tests)
    ticked, junk = parity_ids(body)
    for word in junk:
        problems.append(f'Parity line: "{word}" is not a row id (P-AREA-NN)')
    rows = {row.get("id"): row for row in ledger.get("rows") or []}
    base_rows = {row.get("id"): row for row in base.get("rows") or []}
    for rid in ticked:
        row = rows.get(rid)
        if row is None:
            problems.append(f"{rid}: ticked, but the ledger has no such row")
        elif row.get("status") != "done":
            problems.append(f'{rid}: ticked, but its status in the ledger is not "done"')
        elif pr is not None and not merge and pr not in (row.get("prs") or []):
            problems.append(f"{rid}: ticked, but its prs in the ledger do not list {pr}")
    # A row this pull request marks done must be ticked, so it lists the PR.
    for rid, row in rows.items():
        if not merge and row.get("status") == "done" and (base_rows.get(rid) or {}).get("status") != "done" \
                and rid not in ticked:
            problems.append(f"{rid}: marked done, but no `Parity:` line in the description ticks it")

    # Rows of the base ledger count even when this pull request drops them;
    # a dropped row keeps its base status.
    area_rows = {}
    for row in (base.get("rows") or []) + (ledger.get("rows") or []):
        ids = area_rows.setdefault(row.get("area"), [])
        if isinstance(row.get("id"), str) and row.get("id") not in ids:
            ids.append(row.get("id"))

    def left(name):
        return [rid for rid in area_rows.get(name, [])
                if (rows.get(rid) or base_rows.get(rid) or {}).get("status") != "done"]

    # A row stays once the base has it, done or not: dropping a done row
    # would let a later pull request delete its test (spec §22.1).
    for rid in base_rows:
        if isinstance(rid, str) and rid not in rows:
            problems.append(f"{rid}: dropped, but the base branch's ledger has it (rows are never removed)")

    # An area with rows left keeps its v1 paths and rows: dropping them
    # here would let a later pull request delete its code. A finished
    # area may drop its v1 paths (its code goes once its rows are done).
    head_areas = ledger.get("areas") or {}
    for name, area in (base.get("areas") or {}).items():
        rest = left(name)
        if not rest:
            continue
        why = f"area {name} has rows that are not done: {', '.join(rest)}"
        if name not in head_areas:
            problems.append(f"[areas.{name}]: removed, but {why}")
            continue
        kept = v1_paths(head_areas[name])
        for path in v1_paths(area):
            if path not in kept:
                problems.append(f"[areas.{name}]: drops v1 path {path}, but {why}")
        for rid, row in base_rows.items():
            if row.get("area") == name and rid in rows and rows[rid].get("area") != name:
                problems.append(f"{rid}: removed from area {name}, but {why}")

    for path, name in deletions(removed, renamed, v1_prefixes(base, ledger)):
        rest = left(name)
        if rest:
            problems.append(f"{path}: deletes v1 code of area {name}, "
                            f"which has rows that are not done: {', '.join(rest)}")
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
    """The non-empty lines of a file of paths, with `/` separators."""
    return [norm_path(line) for line in read_text(path).splitlines() if line.strip()]


def read_renames(path):
    """[(old, new)] from `old<TAB>new` lines."""
    if not path:
        return []
    out = []
    for line in read_text(path).splitlines():
        if not line.strip():
            continue
        old, _, new = line.partition("\t")
        out.append((norm_path(old), norm_path(new)))
    return out


# A git diff status: a letter, and a score after R and C.
GIT_STATUS = re.compile(r"[ACDMTUXB]|[RC]\d{0,3}")
# The empty blob, in SHA-1 and SHA-256 repositories.
EMPTY_BLOBS = {"e69de29bb2d1d6434b8b29ae775ad8c2e48c5391",
               "473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813"}
REGULAR_MODES = {"100644", "100755"}


class DiffError(ValueError):
    """A --diff file that is not `git diff -z` output."""


def is_raw_diff(path):
    """Whether a --diff file is `git diff --raw` output (or empty)."""
    with open(path, "rb") as f:
        first = f.read(1)
    return first in (b"", b":")


def read_name_status(path, modified=None):
    """(removed, [(old, new)]) from `git diff --raw --no-abbrev -z -M` or
    `git diff --name-status -z -M` output, with each path exactly as git
    gives it. Removed counts a deleted file, one whose type changed away
    from a regular file (to a link, say) and, with --raw, one emptied to
    nothing. With --raw, the other edited files go to the list `modified`
    as (path, new blob), for blank_blobs. Raises DiffError on anything
    else (a UTF-16 file from a PowerShell redirect: use `git diff --output
    FILE` there)."""
    # Bytes: no newline translation, and a name that is not UTF-8 still
    # reads (its odd bytes kept as surrogates).
    with open(path, "rb") as f:
        words = f.read().decode("utf-8", "surrogateescape").split("\0")
    removed, renamed = [], []
    i = 0
    while i < len(words) and words[i]:
        meta = words[i].split(" ")
        raw = meta[0].startswith(":")
        if raw and len(meta) != 5:
            raise DiffError(f"not git diff -z output: {words[i]!r}")
        status = meta[-1] if raw else words[i]
        if not GIT_STATUS.fullmatch(status):
            raise DiffError(f"not a git diff status: {status!r}")
        count = 2 if status[0] in "RC" else 1
        paths = words[i + 1:i + 1 + count]
        if len(paths) != count or not all(paths):
            raise DiffError(f"a {status} entry without its paths")
        new_mode, new_blob = (meta[1], meta[3]) if raw else ("", "")
        if status[0] == "R":
            renamed.append((paths[0], paths[1]))
        elif status == "D":
            removed.append(paths[0])
        elif status == "T" and new_mode not in REGULAR_MODES:
            removed.append(paths[0])
        elif status == "M" and new_blob in EMPTY_BLOBS:
            removed.append(paths[0])
        elif status == "M" and raw and modified is not None:
            modified.append((paths[0], new_blob))
        i += 1 + count
    if any(words[i:]):
        raise DiffError("not git diff -z output: an empty entry before the end")
    return removed, renamed


# What a file emptied but for whitespace (and a byte order mark) holds.
BLANK = b" \t\r\n\v\f"


def blank_blobs(blobs, root):
    """The blobs among `blobs` that hold only whitespace, read with `git
    cat-file --batch` in `root`. Raises DiffError when git cannot read
    one, so an unread file does not pass as edited."""
    blobs = sorted(set(blobs))
    if not blobs:
        return set()
    try:
        done = subprocess.run(["git", "cat-file", "--batch"], cwd=root, capture_output=True,
                              input="".join(f"{b}\n" for b in blobs).encode(), check=True)
    except (OSError, subprocess.CalledProcessError) as e:
        raise DiffError(f"git cat-file could not read the edited files: {e}") from e
    out, i, blank = done.stdout, 0, set()
    for blob in blobs:
        end = out.find(b"\n", i)
        head = out[i:end].split(b" ")
        if end < 0 or len(head) != 3 or head[1] != b"blob":
            raise DiffError(f"git cat-file could not read blob {blob}")
        size = int(head[2])
        body = out[end + 1:end + 1 + size]
        i = end + 2 + size
        if not body.removeprefix(b"\xef\xbb\xbf").strip(BLANK):
            blank.add(blob)
    return blank


def read_base(path):
    """The base ledger, or {} when there is none (no file, or empty)."""
    if not path:
        return {}
    return tomllib.loads(read_text(path))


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
    # Paths may be any Unicode; a redirected Windows stdout is cp1252.
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ["check", "pr", "report"]:
        p = sub.add_parser(name)
        p.add_argument("--root", default=str(ROOT))
        if name == "pr":
            p.add_argument("--body", required=True)
            p.add_argument("--removed")
            p.add_argument("--diff")
            p.add_argument("--renamed")
            p.add_argument("--base-ledger")
            p.add_argument("--pr", type=int)
            p.add_argument("--merge", action="store_true")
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

    if not args.removed and not args.diff:
        parser.error("pr needs --removed or --diff")
    removed = read_lines(args.removed) if args.removed else []
    renamed = read_renames(args.renamed)
    base = read_base(args.base_ledger)
    if args.diff:
        modified = []
        try:
            more = read_name_status(args.diff, modified)
            # A v1 file emptied but for whitespace is deleted too.
            prefixes = [p for paths in v1_prefixes(base, ledger).values() for p in paths]
            modified = [(path, blob) for path, blob in modified if under(path, prefixes)]
            blank = blank_blobs([blob for _, blob in modified], args.root)
            raw = is_raw_diff(args.diff)
        except DiffError as e:
            return finish([f"--diff {args.diff}: {e}"])
        if not raw:
            print(f"::warning title=parity::--diff {args.diff} is not `git diff --raw` output, so files "
                  "emptied to nothing are not checked: write it with `git diff --raw --no-abbrev -z -M`")
        removed = removed + more[0] + [path for path, blob in modified if blob in blank]
        renamed = renamed + more[1]
    problems, ticked = check_pr(ledger, tests, read_text(args.body), removed, renamed,
                                base, args.pr, args.merge)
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
