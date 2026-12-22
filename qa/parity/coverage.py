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
        nothing counts as deleted, and so does a v1 file left with only
        whitespace, or only comments and strings in a language the gate
        reads (read with git in --root). --name-status output reads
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
  src/bin/, tests/, or a manifest's target paths, by Cargo's target
  rules: autotests, required-features, test and harness), since Cargo
  compiles no others.
The file (or Rust test module) must also hold a test case: `#[test]`
without `#[ignore]` (or a `#[cfg_attr(pred, ignore)]` whose pred holds),
`def test...` in a class based on TestCase (`async def test...` only on
IsolatedAsyncioTestCase) with neither under a `@skip` (nor in `if
__name__ == "__main__":` or `if False:`, nor a setUp or test that always
skips, nor a skip on a local base), `test(` or `it(` outside a `test.skip(`,
`test.todo(`, `describe.skip(` or bun conditional (`describe.if(c)(`,
`it.skipIf(c)(`) call, `it(` in Luau, or a scenario's step that sends
or expects something (or its `assert.never`). A
conditional call runs with the literal that runs it, or in a file the e2e
job runs. A Rust case counts in the test builds CI runs, on each of its
platforms: each crate with its default features, and h7-core and
h7-server with testkit for the tests the ci-testkit filter picks; a cfg
false there (or one the gate cannot read, or one a cfg_attr adds)
removes the item, a module or the file. A marker inside a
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
             ("devtools/docs", "test*.py"), ("devtools/h7-snap", "test_*.py"),
             ("devtools/apigen/tests", "test*.py"))
# The h7-qa scenario folders CI runs (ci.yml, the qa job), searched in full.
SCENARIOS = ("protocol/conformance/", "qa/scenarios/smoke/")
# A test case, in code with its strings and comments blanked. A case
# that is always skipped (`test.skip(`, `test.todo(`, `xit(`, a Rust `#[ignore]`,
# a Python `@unittest.skip(...)`) is not one.
JS_CASE = re.compile(r"(?<![\w.$])(?:test|it)(?:\s*\.\s*(?!(?:skip|todo)\b)\w+)*\s*\(")
LUAU_CASE = re.compile(r"(?<![\w.])(?:\w+\.)?it\s*\(")
# A Rust fn and the attributes before it.
RUST_FN = re.compile(r"((?:#\[[^\]]*\]\s*)+)(?:pub(?:\([^)]*\))?\s+)?(?:(?:async|const|unsafe)\s+)*fn\b")
RUST_TEST_ATTR = re.compile(r"#\[\s*(?:\w+::)*test\s*[\](]")
RUST_IGNORE_ATTR = re.compile(r"#\[\s*ignore\b")
# A JavaScript call that may not run its body: `describe.skip(`,
# `test.todo(`, and bun's conditional `test.if(c)(`, `it.skipIf(c)(`,
# `describe.todoIf(c)(` (group 1, before the condition), also with
# whitespace (a line break, a blanked comment) around the dots; and
# bun's `xdescribe(`, `xtest(`, `xit(` (also `xdescribe.each(...)(`).
JS_SKIPPED = re.compile(r"(?<![\w.$])(?:x(?:describe|test|it)\b(?=\s*[.(])|(?:describe|test|it)(?:\s*\.\s*\w+)*?"
                        r"(?:\s*\.\s*(?:skip|todo)\b(?!\s*If)|\s*\.\s*(if|skipIf|todoIf)\s*\())")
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


# An `if (` statement, and the `else` after its branch.
JS_IF = re.compile(r"(?<![\w.$])if\s*\(")
JS_ELSE = re.compile(r"\s*else\b")


def _js_statement_end(code, i):
    """After the statement at i: a `{ }` block, or code up to a `;` or a
    line break outside brackets."""
    n = len(code)
    while i < n and code[i] in " \t\r\n":
        i += 1
    if i < n and code[i] == "{":
        depth, i = 1, i + 1
        while i < n and depth:
            depth += {"{": 1, "}": -1}.get(code[i], 0)
            i += 1
        return i
    depth = 0
    while i < n:
        c = code[i]
        if c in "([{":
            depth += 1
        elif c in ")]}":
            if not depth:
                return i
            depth -= 1
        elif c == ";" and not depth:
            return i + 1
        elif c == "\n" and not depth:
            return i
        i += 1
    return i


def _js_if_dead(code):
    """[(start, end)] of the branches of `if` statements that may not run
    when the test file loads: the tui job runs every file without
    H7_SERVER, the e2e job with it, so only a literal condition is known.
    `if (true)` runs its branch, `if (false)` its else; any other runs
    neither (it fails closed)."""
    dead = []
    for m in JS_IF.finditer(code):
        close = _js_paren_end(code, m.end())
        cond = code[m.end():close - 1].strip()
        end = _js_statement_end(code, close)
        if cond != "true":
            dead.append((m.start(), end))
        other = JS_ELSE.match(code, end)
        if other and cond != "false":
            dead.append((other.start(), _js_statement_end(code, other.end())))
    return dead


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
    for a, b in _js_if_dead(code):
        dead.append((a, b))
        for k in range(a, b):
            if out[k] != "\n":
                out[k] = " "
    return bool(JS_CASE.search("".join(out))), dead


# A Luau token in code with its strings and comments blanked.
LUAU_TOKEN = re.compile(r"[A-Za-z_]\w*|\d[\w.]*|\.\.\.|\.\.=?|[-+*/%^=~<>]=|//=?|\S")
# The tokens after which an `if` starts an expression (`x = if c then
# a else b`), not a statement.
LUAU_EXPR_BEFORE = {"=", "(", ",", "{", "[", "return", "and", "or", "not", "if", "elseif", "while", "until",
                    "+", "-", "*", "/", "//", "%", "^", "..", "#", "==", "~=", "<", ">", "<=", ">=",
                    "+=", "-=", "*=", "/=", "//=", "%=", "^=", "..="}
# An if expression's else value goes on past a line break after these
# (they need another operand) or before these (they need one before).
LUAU_BINARY = {"and", "or", "+", "-", "*", "/", "//", "%", "^", "..", "==", "~=", "<", ">", "<=", ">="}
LUAU_GO_ON_AFTER = LUAU_BINARY | {"not", "#", "else", "(", "[", "{", ",", "."}
LUAU_GO_ON_BEFORE = LUAU_BINARY | {".", ":", "(", "[", "{"}
# The tokens that end an if expression's else value at its own level.
LUAU_EXPR_END = {")", "]", "}", ",", ";", "end", "until", "then", "else", "elseif", "do",
                 "local", "return", "for", "while", "repeat", "break", "continue"}


def _luau_if_dead(code):
    """[(start, end)] of the branches of `if` statements and expressions
    that may not run when the spec loads, as _js_if_dead: only a literal
    condition is known. `if true then` runs its branch, `if false then`
    its `else`; an `elseif` is never known. A `while` body is dead in the
    same way unless its condition is `true`. An `end` closes the innermost
    function, do, while, then (of a statement) or repeat (until) block.
    `code` has its strings filled with operands (luau_scan), so a line
    that ends in one does not make the next `if` an expression."""
    tokens = list(LUAU_TOKEN.finditer(code))
    dead, stack, kinds = [], [], {}

    def close(item, end):
        if item["kind"] in ("bracket", "block"):
            return
        cond, follow = item.get("cond", ""), item.get("follow")
        if cond != "true":
            dead.append((item["start"], follow[1] if follow else end))
        if follow and (cond != "false" or follow[0] == "elseif"):
            dead.append((follow[1], end))

    def finished(item):
        # An if expression whose else value has a token.
        return item["kind"] == "ifexpr" and item.get("has_else") and item["after_else"]

    for i, m in enumerate(tokens):
        t, prev = m.group(), tokens[i - 1] if i else None
        top = stack[-1] if stack else None
        if top and finished(top):
            newline = "\n" in code[prev.end():m.start()]
            if t in LUAU_EXPR_END or (newline and prev.group() not in LUAU_GO_ON_AFTER
                                      and t not in LUAU_GO_ON_BEFORE):
                # The else value ends here; pop every if expression it
                # ends (`if a then b else if c then d else e`).
                while stack and finished(stack[-1]):
                    close(stack.pop(), prev.end())
                top = stack[-1] if stack else None
        if t in ("(", "[", "{"):
            stack.append({"kind": "bracket"})
        elif t in (")", "]", "}"):
            while stack and stack[-1]["kind"] != "bracket":
                close(stack.pop(), m.start())
            if stack:
                stack.pop()
        elif t == "while":
            stack.append({"kind": "while", "start": m.start(), "if_end": m.end()})
        elif t == "do" and top and top["kind"] == "while" and "cond" not in top:
            top["cond"] = code[top["if_end"]:m.start()].strip()
        elif t in ("function", "do", "repeat"):
            stack.append({"kind": "block"})
        elif t == "if":
            p = prev.group() if prev else ""
            expr = p in LUAU_EXPR_BEFORE or (p in ("then", "else") and kinds.get(i - 1) == "ifexpr")
            stack.append({"kind": "ifexpr" if expr else "if", "start": m.start(), "if_end": m.end(),
                          "after_else": False})
        elif t in ("then", "else", "elseif"):
            if top and top["kind"] in ("if", "ifexpr"):
                kinds[i] = top["kind"]
                if t == "then" and "cond" not in top:
                    top["cond"] = code[top["if_end"]:m.start()].strip()
                elif t != "then":
                    top.setdefault("follow", (t, m.start()))
                    top["has_else"] = t == "else"
                    top["else_at"] = i
        elif t in ("end", "until"):
            if top and top["kind"] in ("if", "while", "block"):
                item = stack.pop()
                close(item, m.end())
        if stack and stack[-1]["kind"] == "ifexpr" and stack[-1].get("has_else") and stack[-1]["else_at"] != i:
            stack[-1]["after_else"] = True
    while stack:
        close(stack.pop(), len(code))
    return dead


def luau_scan(code, text):
    """(whether there is an `it(` call outside the `if` branches and
    `while` bodies that may not run, [(start, end)] of those). `text` is
    the spec as written: the branches are found in it with its comments
    blanked and its strings filled with an operand."""
    out = list(code)
    dead = _luau_if_dead(mask_strings(text, ".luau", comments=True, operand=True))
    for a, b in dead:
        for k in range(a, b):
            if out[k] != "\n":
                out[k] = " "
    return bool(LUAU_CASE.search("".join(out))), dead



# A cfg predicate's words: a name, a string, or one other character.
CFG_TOKEN = re.compile(r'\s*(?:(\w+)|"((?:[^"\\]|\\.)*)"|(\S))')
CFG_BODY = re.compile(r"#!?\[\s*cfg\s*\((.*)\)\s*\]", re.DOTALL)
CFG_ATTR_BODY = re.compile(r"#!?\[\s*cfg_attr\s*\((.*)\)\s*\]", re.DOTALL)
# An attribute, outer or inner, in masked code (strings blanked).
RUST_ATTR = re.compile(r"#!?\[[^\]]*\]")
RUST_INNER_CFG = re.compile(r"#!\[\s*cfg(?:_attr)?\s*\([^\]]*\]")
RUST_IGNORE = re.compile(r"#\[\s*ignore\b.*\]", re.DOTALL)


# The atomic widths every CI platform has. 128 differs between targets
# and Rust versions, so it is unknown (None).
ATOMIC = {"8": True, "16": True, "32": True, "64": True, "ptr": True}
# The platforms of CI's Rust test runs (ci.yml's rust job: Windows, Linux,
# macOS on Apple silicon), as their cfg values.
PLATFORMS = {
    "windows-latest": {"windows": True, "unix": False, "target_os": "windows", "target_family": "windows",
                       "target_arch": "x86_64", "target_env": "msvc", "target_vendor": "pc",
                       "target_has_atomic": ATOMIC},
    "ubuntu-latest": {"windows": False, "unix": True, "target_os": "linux", "target_family": "unix",
                      "target_arch": "x86_64", "target_env": "gnu", "target_vendor": "unknown",
                      "target_has_atomic": ATOMIC},
    "macos-latest": {"windows": False, "unix": True, "target_os": "macos", "target_family": "unix",
                     "target_arch": "aarch64", "target_env": "", "target_vendor": "apple",
                     "target_has_atomic": ATOMIC},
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


# Not a test build, with nothing else known: a cfg false then is one
# that only a test build turns on (cfg_needs_test).
NOT_TEST = Build()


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
            return (None if features is NOT_TEST else value in features), pos
        if platform is None:
            return None, pos
        if isinstance(values.get(word), dict):
            return values[word].get(value, None if value.isdigit() and int(value) > 64 else False), pos
        # Any other key (target_feature, which .cargo/config.toml sets on
        # Windows, or one set with --cfg) is unknown, also under not().
        if word not in values:
            return None, pos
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
        return ((features is not NOT_TEST) if word == "test" else None), pos
    # A name no platform sets (miri, doc, one set with --cfg) is off in CI.
    return values.get(word) is True, pos


def _split_args(body):
    """A cfg or cfg_attr body split at its top-level commas (a trailing
    comma is allowed)."""
    parts, depth, start, i = [], 0, 0, 0
    while i < len(body):
        c = body[i]
        if c == '"':
            i = _quoted_end(body, i + 1, '"')
            continue
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
        elif c == "," and not depth:
            parts.append(body[start:i])
            start = i + 1
        i += 1
    parts.append(body[start:])
    return [p.strip() for p in parts if p.strip()]


def _cfg_pred(text, features):
    """A cfg predicate's value: True, False or None (unknown)."""
    tokens = _cfg_tokens(text)
    try:
        value, pos = _cfg_parse(tokens, 0, features)
        return value if pos == len(tokens) else None
    except (IndexError, ValueError):
        return None


def cfg_value(attr, features):
    """What a `#[cfg(...)]` attribute's predicate is in a test build with
    `features` on: True or False. With no platform (a Build's), None when
    it depends on the platform (`unix`, `target_os = "macos"`); with one,
    a predicate the gate cannot read (`target_has_atomic = "128"`, one
    that does not parse) is False: it fails closed. None for an attribute
    that is no cfg."""
    m = CFG_BODY.fullmatch(attr.strip())
    if not m:
        return None
    parts = _split_args(m.group(1))
    value = _cfg_pred(parts[0], features) if len(parts) == 1 else None
    if value is None and getattr(features, "platform", None) is not None:
        return False
    return value


def cfg_needs_test(attr):
    """Whether a `#[cfg(...)]` attribute holds only in a test build:
    `cfg(test)`, `cfg(all(test, windows))`."""
    m = CFG_BODY.fullmatch(attr.strip())
    parts = _split_args(m.group(1)) if m else []
    return len(parts) == 1 and _cfg_pred(parts[0], NOT_TEST) is False


def cfg_attr_applied(attr, features):
    """The attributes a `#[cfg_attr(pred, a, b)]` adds in a test build
    with `features` on, as `#[a]`, `#[b]` (nested cfg_attr expanded):
    none when pred is false. A pred that does not parse adds them (it
    fails closed)."""
    m = CFG_ATTR_BODY.fullmatch(attr.strip())
    if not m:
        return []
    parts = _split_args(m.group(1))
    if len(parts) < 2 or _cfg_pred(parts[0], features) is False:
        return []
    out = []
    for part in parts[1:]:
        out += [f"#[{part}]"] + cfg_attr_applied(f"#[{part}]", features)
    return out


def rust_attrs(code, raw, features):
    """The attributes (`code` masked, `raw` the same text as written), with
    those their cfg_attr add in a test build with `features` on."""
    out = []
    for m in RUST_ATTR.finditer(code):
        attr = raw[m.start():m.end()]
        out += [attr] + cfg_attr_applied(attr, features)
    return out


def cfg_off(code, raw, features):
    """Whether attributes (as for rust_attrs) hold a cfg that is false in
    a test build with `features` on."""
    return any(cfg_value(attr, features) is False for attr in rust_attrs(code, raw, features))


def rust_ignored(code, raw, features):
    """Whether attributes (as for rust_attrs) ignore a test: `#[ignore]`,
    or one a cfg_attr adds."""
    return bool(RUST_IGNORE_ATTR.search(code)) or any(
        RUST_IGNORE.fullmatch(attr.strip()) for attr in rust_attrs(code, raw, features))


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
    `@skip`, `@skip("why")`, `@skipIf(c, ...)` with a true constant c
    (`True`, `1`) or `@skipUnless(c, ...)` with a false one (`False`,
    `0`, `""`), bare or as `unittest.`."""
    for deco in node.decorator_list:
        call = deco if isinstance(deco, ast.Call) else None
        func = call.func if call else deco
        name = func.attr if isinstance(func, ast.Attribute) else getattr(func, "id", None)
        first = call.args[0] if call and call.args else None
        if name == "skip" or (isinstance(first, ast.Constant) and (
                (name == "skipIf" and first.value) or (name == "skipUnless" and not first.value))):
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


def _py_dead_branch(node):
    """The branch of an `if` or `while` that never runs: "body" under
    `if __name__ == "__main__":` (test discovery imports the module) or a
    constant false test (`if False:`, `while 0:`), "orelse" under a
    constant true `if`; else None."""
    if not isinstance(node, (ast.If, ast.While)):
        return None
    if _py_main_guard(node):
        return "body"
    if isinstance(node.test, ast.Constant):
        if not node.test.value:
            return "body"
        if isinstance(node, ast.If):
            return "orelse"
    return None


def _py_classes(body):
    """The classes a module defines at its top level, also under `if`,
    `try` and `with` (unittest loads only the module's own names), but
    not in a branch that never runs (_py_dead_branch)."""
    for node in body:
        if isinstance(node, ast.ClassDef):
            yield node
        elif not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            dead = _py_dead_branch(node)
            for field in ("body", "orelse", "finalbody", "handlers"):
                if field != dead:
                    yield from _py_classes(getattr(node, field, None) or [])


def _py_always_skips(func):
    """Whether a function skips whatever runs it: a statement of its own
    body (not one inside an `if`) calls `self.skipTest(...)` or raises
    SkipTest."""
    for stmt in func.body:
        call = stmt.value if isinstance(stmt, ast.Expr) else None
        if isinstance(stmt, ast.Raise):
            call = stmt.exc
            target = call.func if isinstance(call, ast.Call) else call
            name = target.attr if isinstance(target, ast.Attribute) else getattr(target, "id", None)
            if name == "SkipTest":
                return True
        elif isinstance(call, ast.Call) and isinstance(call.func, ast.Attribute) and call.func.attr == "skipTest":
            return True
    return False


# The fixtures that run before each test of a class: one that always skips
# skips them all.
PY_SETUPS = {"setUp", "setUpClass", "asyncSetUp"}


def _py_class_skipped(cls, local, seen=()):
    """Whether every test of a class is skipped: by a skip decorator or a
    setUp that always skips, its own or a local base's (unittest's skip
    marks the class, and subclasses inherit it)."""
    if _py_skipped(cls) or any(isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef)) and n.name in PY_SETUPS
                               and _py_always_skips(n) for n in cls.body):
        return True
    return any(isinstance(base, ast.Name) and base.id in local and base.id not in seen
               and _py_class_skipped(local[base.id], local, {*seen, cls.name}) for base in cls.bases)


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
    skip (a skip decorator, a setUp or test that always skips, or a skip
    on a local base class). The code that never runs: skipped classes and
    functions, with their decorators, those `async def` tests, the `if
    __name__ == "__main__":` block and branches a constant test never
    takes (`if False:`). A module that always skips (a `setUpModule`
    that does, or a `raise SkipTest` of its own) runs none. `text` is the
    file itself (not masked): one that does not parse loads no tests."""
    try:
        module = ast.parse(text)
    except (SyntaxError, ValueError):
        return False, [(0, len(text))]
    if _py_always_skips(module) or any(isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef))
                                       and n.name == "setUpModule" and _py_always_skips(n) for n in module.body):
        return False, [(0, len(text))]
    starts = _line_starts(text)

    def span(node, first=None):
        first = node.lineno if first is None else first
        end = starts[node.end_lineno] if node.end_lineno < len(starts) else len(text)
        return starts[first - 1], end

    dead = [span(node, node.decorator_list[0].lineno if node.decorator_list else None)
            for node in ast.walk(module)
            if isinstance(node, (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)) and _py_skipped(node)]
    for node in ast.walk(module):
        branch = _py_dead_branch(node)
        if branch and getattr(node, branch):
            first, last = getattr(node, branch)[0], getattr(node, branch)[-1]
            line = min([first.lineno] + [d.lineno for d in getattr(first, "decorator_list", [])])
            dead.append((starts[line - 1], span(last)[1]))
    classes = list(_py_classes(module.body))
    local = {cls.name: cls for cls in classes}
    has = False
    for cls in classes:
        kind = _py_test_case(cls, local)
        if not kind:
            continue
        if _py_class_skipped(cls, local):
            dead.append(span(cls, cls.decorator_list[0].lineno if cls.decorator_list else None))
            continue
        for node in cls.body:
            if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) or not node.name.startswith("test"):
                continue
            if _py_skipped(node) or _py_always_skips(node):
                dead.append(span(node, node.decorator_list[0].lineno if node.decorator_list else None))
            elif isinstance(node, ast.AsyncFunctionDef) and kind != "async":
                dead.append(span(node, node.decorator_list[0].lineno if node.decorator_list else None))
            else:
                has = True
    return has, dead



# The step keys that check something (devtools/h7-qa/src/scenario.rs):
# a request waits for its reply, which fails on an error.
SCENARIO_CHECKS = ("send", "await", "expect", "expect_tap", "expect_closed")


def scenario_has_steps(text):
    """Whether an h7-qa scenario checks something: a step that sends a
    request or expects something, or an `assert.never` (runner.rs checks
    it once the steps ran). One with only `client`, `within_ms` or
    `sleep_ms` steps runs green and checks nothing. One that does not
    parse runs nothing."""
    try:
        scenario = tomllib.loads(text)
    except tomllib.TOMLDecodeError:
        return False
    steps, never = scenario.get("step"), (scenario.get("assert") or {}).get("never")
    if isinstance(never, list) and never:
        return True
    return isinstance(steps, list) and any(isinstance(s, dict) and any(s.get(k) for k in SCENARIO_CHECKS)
                                           for s in steps)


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
        return luau_scan(code, text)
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


def mask_strings(text, suffix, comments=False, operand=False):
    """A Python, TOML, Luau or JavaScript file with its strings blanked
    and its block comments filled with BLOCK_FILL (same length, newlines
    kept), and all its comments blanked when `comments`, so a marker line
    inside a multiline string or a block comment does not count. With
    `operand`, each string is a space and then `_`s instead, so it still
    reads as an operand."""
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
        blank(i, end, "_" if operand else " ")
        if operand:
            out[i] = " "
        i = end
    return "".join(out)


def rust_mods(text, masked=None):
    """The `mod` items of a Rust file: dicts of name, attrs (their text),
    inline (whether `mod name { }`), body (start, end of the text between
    the braces), path (the names of the inline modules around it) and test
    (whether it is under a cfg only a test build has, `#[cfg(test)]` or
    `#[cfg(all(test, windows))]`, its own or an outer module's)."""
    masked = rust_mask(text) if masked is None else masked
    mods = []
    for match in RUST_MOD.finditer(masked):
        item = {"name": match.group(2), "attrs": text[match.start(1):match.end(1)], "code_attrs": match.group(1),
                "inline": match.group(3) == "{", "start": match.start(2), "item_start": match.start(),
                "body": None}
        item["test"] = any(cfg_needs_test(text[match.start(1) + a.start():match.start(1) + a.end()])
                           for a in RUST_ATTR.finditer(match.group(1)))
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
        attr = text[m.start():m.end()]
        if not any(cfg_value(a, features) is False for a in [attr, *cfg_attr_applied(attr, features)]):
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
    """[(start, end, names)] of the outermost `#[cfg(test)] mod name { ...
    }` blocks of a Rust file that no false cfg removes: the text between
    the braces, and the names of the module and those around it."""
    masked = rust_mask(text) if masked is None else masked
    mods = rust_mods(text, masked)
    if rust_cfg_off(text, masked, mods, features):
        return []
    return [(*m["body"], (*m["path"], m["name"])) for m in mods
            if m["inline"] and m["test"] and not m["outer_test"] and not m["off"]]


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


def rust_mod_file(rel, item, files, root=False, features=frozenset()):
    """The file of a `mod name;` item of `rel` (a crate root when `root`),
    or None. A `#[path]` counts also when a cfg_attr true with `features`
    on adds it; when more than one may apply (a platform cfg_attr with no
    platform known), None (it fails closed)."""
    inline = "/".join([rust_mod_dir(rel, root)] + item["path"]).strip("/")
    paths = {m.group(1) for attr in rust_attrs(item["code_attrs"], item["attrs"], features)
             if (m := RUST_PATH_ATTR.fullmatch(attr.strip()))}
    if len(paths) > 1:
        return None
    if paths:
        # Relative to the file's folder, or inside inline modules to theirs.
        folder = inline if item["path"] else rel.rpartition("/")[0]
        candidates = [join_path(folder, norm_path(paths.pop()))]
    else:
        prefix = f"{inline}/" if inline else ""
        candidates = [f"{prefix}{item['name']}.rs", f"{prefix}{item['name']}/mod.rs"]
    return next((c for c in candidates if c in files), None)


def _auto_targets(prefix, files, package):
    """{(kind, name): path} of the targets Cargo finds by itself in a
    crate (`prefix` its folder and `/`), unless the manifest turns that
    off (autolib, autobins, autotests)."""
    auto = {}
    if package.get("autolib") is not False and f"{prefix}src/lib.rs" in files:
        auto[("lib", "")] = f"{prefix}src/lib.rs"
    for rel in sorted(files):
        if not rel.startswith(prefix):
            continue
        inner = rel[len(prefix):].split("/")
        if package.get("autobins") is not False:
            if inner == ["src", "main.rs"]:
                auto[("bin", str(package.get("name") or ""))] = rel
            elif inner[:2] == ["src", "bin"] and len(inner) == 3:
                auto[("bin", inner[2][:-3])] = rel
            elif inner[:2] == ["src", "bin"] and len(inner) == 4 and inner[3] == "main.rs":
                auto[("bin", inner[2])] = rel
        if package.get("autotests") is not False and inner[0] == "tests":
            if len(inner) == 2:
                auto[("test", inner[1][:-3])] = rel
            elif len(inner) == 3 and inner[2] == "main.rs":
                auto[("test", inner[1])] = rel
    return auto


def _target_runs(table, on):
    """Whether `cargo test` (and nextest) builds a target's tests: not with
    `test = false` or `harness = false` (its #[test] fns never run), nor
    when a feature of its required-features is off (`on`, the features
    on; None: not checked)."""
    if table.get("test") is False or table.get("harness") is False:
        return False
    needs = table.get("required-features") or []
    return on is None or all(isinstance(f, str) and f in on for f in needs)


def crate_targets(crates, files, manifests=None, features=None):
    """{path: test binary name, or False for a lib or bin} of the Rust
    crate roots whose tests Cargo builds, by Cargo's target rules: the
    targets it finds (src/lib.rs, src/main.rs, src/bin/x.rs,
    src/bin/x/main.rs, tests/x.rs, tests/x/main.rs, unless autolib,
    autobins or autotests is false) and the manifest's [lib], [[bin]] and
    [[test]] tables, which set a target's path (by default the found one
    of the same name) and its settings. `files` are the repository's Rust
    files; `manifests` maps a crate folder to its parsed Cargo.toml;
    `features` ({crate: features on}) drops targets whose
    required-features are off (None: none dropped)."""
    manifests = manifests or {}
    targets = {}
    for crate in sorted({crate_of(rel, crates) for rel in files} - {None}):
        manifest = manifests.get(crate) or {}
        package = manifest.get("package") if isinstance(manifest.get("package"), dict) else {}
        prefix = "" if crate == "." else f"{crate}/"
        found = {key: (rel, {}) for key, rel in _auto_targets(prefix, files, package).items()}
        tables = [("lib", manifest.get("lib"))]
        tables += [("bin", t) for t in manifest.get("bin") or []]
        tables += [("test", t) for t in manifest.get("test") or []]
        for kind, table in tables:
            if not isinstance(table, dict):
                continue
            name = "" if kind == "lib" else str(table.get("name") or "")
            path = table.get("path")
            if isinstance(path, str):
                rel = join_path(prefix.rstrip("/"), norm_path(path))
            elif (kind, name) in found:
                rel = found[(kind, name)][0]
            else:
                rel = next((c for c in {
                    "lib": [f"{prefix}src/lib.rs"],
                    "bin": [f"{prefix}src/bin/{name}.rs", f"{prefix}src/bin/{name}/main.rs", f"{prefix}src/main.rs"],
                    "test": [f"{prefix}tests/{name}.rs", f"{prefix}tests/{name}/main.rs"],
                }[kind] if c in files), None)
            if rel is not None:
                found[(kind, name)] = (rel, table)
        on = None if features is None else features.get(crate, set())
        for (kind, name), (rel, table) in found.items():
            if rel in files and _target_runs(table, on):
                binary = (name or test_binary(rel)) if kind == "test" else False
                targets[rel] = targets.get(rel) or binary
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
    roots = crate_targets(crates, sources, manifests, features)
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
        on = features.get(crate_of(rel, crates), set())
        if rust_cfg_off(text, code, mods, on):
            continue
        live.add(entry)
        for item in mods:
            if not item["inline"] and not item["off"]:
                path = rust_mod_file(rel, item, sources, root, on)
                if path is not None:
                    pending.append((path, test or item["test"], False, target,
                                    (*modpath, *item["path"], item["name"])))
    places = {}
    for rel, _, _, target, modpath in live:
        places.setdefault(rel, set()).add((target, modpath))
    return {e[0] for e in live}, {e[0] for e in live if e[1]}, places


def test_parts(rel, text, rust=(set(), set()), packages=(), features=frozenset()):
    """[(text, code, raw, names)]: the parts of a file whose markers count,
    each with its strings blanked (so a marker line inside one does not
    count), again as code, with its comments blanked too, as written, and
    the names of the modules around it in the file. All of a test file;
    each test module of another Rust file that a crate compiles; else
    none. `rust` is rust_modules' (reached, tests), with
    `features` on in the file's crate."""
    if rel.endswith(".rs"):
        reached, tests = rust[:2]
        if rel in tests:
            return [(rust_mask(text, comments=False), rust_mask(text), text, ())]
        if rel not in reached:
            return []  # no crate root reaches it: Cargo never compiles it
        code = rust_mask(text)
        keep = rust_mask(text, comments=False)
        return [(keep[a:b], code[a:b], text[a:b], names) for a, b, names in rust_test_blocks(text, code, features)]
    if not is_test_file(rel, packages=packages):
        return []
    suffix = "." + rel.rsplit(".", 1)[-1]
    return [(mask_strings(text, suffix), mask_strings(text, suffix, comments=True), text, ())]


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
    # Test targets by their binary names.
    test_roots = {rel: test for rel, test in crate_targets(crates, rust_sources, manifests).items() if test}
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
            for counted, code, raw, _ in test_parts(rel, text, packages=packages):
                add(rel, counted, code, raw)
            continue
        crate = crate_of(rel, crates)
        for (reached, tests, places), features, picks in runs:
            on = features.get(crate, set())
            # A crate's own test binary matches no binary() filter.
            at = [(test_roots.get(t) or "", path) for t, path in places.get(rel, ())]
            for counted, code, raw, names in test_parts(rel, text, (reached, tests), features=on):
                # The case's test name holds the modules around its block.
                runs_it = None if picks is None else (
                    lambda name, around, picks=picks, at=at, names=names: picks(at, name, [*names, *around]))
                add(rel, counted, code, raw, on, runs_it)
    return found


def no_test(rid):
    return f"no test names it (a `parity: {rid}` comment)"


def check_ledger(ledger, tests):
    """Problems with the ledger; empty when it is good."""
    problems = []
    areas = ledger.get("areas") or {}
    rows = [row for row in ledger.get("rows") or [] if isinstance(row, dict)]
    for name, area in areas.items():
        v1 = area.get("v1") if isinstance(area, dict) else None
        # A finished area (every row done) may drop its last v1 path.
        finished = all(row.get("status") == "done" for row in rows if row.get("area") == name)
        if not isinstance(v1, list) or not all(isinstance(p, str) and p for p in v1) or not (v1 or finished):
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
    for rid, base_row in base_rows.items():
        if not isinstance(rid, str):
            continue
        if rid not in rows:
            problems.append(f"{rid}: dropped, but the base branch's ledger has it (rows are never removed)")
            continue
        # A done row stays done, with its pull requests: undoing it would
        # let a later pull request delete its test.
        if base_row.get("status") != "done":
            continue
        if rows[rid].get("status") != "done":
            problems.append(f'{rid}: done in the base branch, but not here (a done row stays done)')
        head_prs = rows[rid].get("prs") if isinstance(rows[rid].get("prs"), list) else []
        lost = [n for n in base_row.get("prs") or [] if n not in head_prs]
        if lost:
            problems.append(f"{rid}: drops pull requests {', '.join(map(str, lost))} from prs, "
                            "which the base branch's ledger lists")
        # A pull request added to a done row must tick it, as one that
        # marks a row done must.
        added = [n for n in head_prs if n not in (base_row.get("prs") or [])]
        if added and not merge and rid not in ticked:
            problems.append(f"{rid}: adds pull requests {', '.join(map(str, added))} to prs, "
                            "but no `Parity:` line in the description ticks it")
        others = [n for n in added if n != pr]
        if others and not merge and pr is not None:
            problems.append(f"{rid}: adds pull requests {', '.join(map(str, others))} to prs; "
                            f"a pull request adds only its own number ({pr})")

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
    as (path, new blob, path to count as removed), for blank_blobs: an
    edited file as itself, a file renamed with edits as its old path (a
    move within an area, cut down to comments, deletes the code too). Raises DiffError on anything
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
        new_mode, old_blob, new_blob = (meta[1], meta[2], meta[3]) if raw else ("", "", "")
        if status[0] == "R":
            renamed.append((paths[0], paths[1]))
            if raw and modified is not None and new_blob != old_blob:
                modified.append((paths[1], new_blob, paths[0]))
        elif status == "D":
            removed.append(paths[0])
        elif status == "T" and new_mode not in REGULAR_MODES:
            removed.append(paths[0])
        elif status == "M" and new_blob in EMPTY_BLOBS:
            removed.append(paths[0])
        elif status == "M" and raw and modified is not None:
            modified.append((paths[0], new_blob, paths[0]))
        i += 1 + count
    if any(words[i:]):
        raise DiffError("not git diff -z output: an empty entry before the end")
    return removed, renamed


# What a file emptied but for whitespace (and a byte order mark) holds.
BLANK = b" \t\r\n\v\f"


def no_code(path, body):
    """Whether a file's bytes hold no code: only whitespace, or, in a
    language the gate reads (Lua, Luau, Rust, Python, TOML, JavaScript),
    only comments, strings and whitespace."""
    body = body.removeprefix(b"\xef\xbb\xbf")
    if not body.strip(BLANK):
        return True
    suffix = "." + path.rsplit(".", 1)[-1]
    suffix = ".luau" if suffix == ".lua" else suffix
    if suffix != ".rs" and suffix not in SCANNERS:
        return False
    try:
        text = body.decode("utf-8")
    except UnicodeDecodeError:
        return False
    # Comments and strings blanked: a file with only those (a docstring)
    # runs nothing either.
    code = rust_mask(text) if suffix == ".rs" else mask_strings(text, suffix, comments=True)
    return not code.strip()


def blank_blobs(modified, root):
    """The paths among `modified` ((path, blob, ...)) whose blob holds no code
    (no_code), read with `git cat-file --batch` in `root`. Raises
    DiffError when git cannot read one, so an unread file does not pass
    as edited."""
    blobs = sorted({blob for _, blob, *_ in modified})
    if not blobs:
        return set()
    try:
        done = subprocess.run(["git", "cat-file", "--batch"], cwd=root, capture_output=True,
                              input="".join(f"{b}\n" for b in blobs).encode(), check=True)
    except (OSError, subprocess.CalledProcessError) as e:
        raise DiffError(f"git cat-file could not read the edited files: {e}") from e
    out, i, bodies = done.stdout, 0, {}
    for blob in blobs:
        end = out.find(b"\n", i)
        head = out[i:end].split(b" ")
        if end < 0 or len(head) != 3 or head[1] != b"blob":
            raise DiffError(f"git cat-file could not read blob {blob}")
        size = int(head[2])
        body = out[end + 1:end + 1 + size]
        i = end + 2 + size
        bodies[blob] = body
    return {path for path, blob, *_ in modified if no_code(path, bodies[blob])}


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
            # A v1 file emptied but for whitespace and comments is deleted too.
            prefixes = [p for paths in v1_prefixes(base, ledger).values() for p in paths]
            modified = [m for m in modified if under(m[0], prefixes)]
            blank = blank_blobs(modified, args.root)
            raw = is_raw_diff(args.diff)
        except DiffError as e:
            return finish([f"--diff {args.diff}: {e}"])
        if not raw:
            print(f"::warning title=parity::--diff {args.diff} is not `git diff --raw` output, so files "
                  "emptied to nothing are not checked: write it with `git diff --raw --no-abbrev -z -M`")
        removed = removed + more[0] + [gone for path, _, gone in modified if path in blank]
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
