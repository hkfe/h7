"""Choice lint: no hard-coded choice lists in client code (client parity).

The server owns every list a user picks from: efforts, models, permission
modes and commands come from the catalog. This lint flags literal lists of
them in client code, so a client reads them through the `@h7/client`
selectors instead of keeping its own copy.

    python tools/choice_lint.py check [--root DIR]

It scans clients/*/src/**/*.{ts,tsx,js,jsx,mjs} and sdk/ts/src/** (not
sdk/ts/src/gen/, node_modules, test/ or tests/ folders, or *.test.*,
*_test.*, *.spec.* and *_spec.* files). A small tokenizer skips comments
and template literals and collects groups of string literals from array
literals (also inside `new Set(...)`), object literal keys (quoted or bare,
so label maps count) and TS unions of string literals. A group is flagged
when it holds:

- effort: 3 or more distinct of minimal, low, medium, high, xhigh, max;
- model: a model id (claude-, gpt-, gemini-, o1..o9, opus, sonnet, haiku)
  in a group of 2 or more strings;
- mode: 2 or more distinct permission modes, one of them not default, plan
  or auto;
- command: 2 or more slash command names (/name).

Escapes: `// choice-lint: allow <reason>` on the group's first line or the
line above suppresses it; an escape without a reason is an error. Known
hits are listed in clients/choice-lint.toml as [[allow]] entries (file,
category, reason). An entry that matches nothing only warns.

Exit 1 on any hit or bad escape. Stdlib only.
"""

from __future__ import annotations

import argparse
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ALLOW_FILE = "clients/choice-lint.toml"
EXTENSIONS = {".ts", ".tsx", ".js", ".jsx", ".mjs"}
SKIP_DIRS = {"node_modules", "test", "tests"}
TEST_FILE = re.compile(r"[._](test|spec)\.")

EFFORTS = {"minimal", "low", "medium", "high", "xhigh", "max"}
MODEL = re.compile(r"(?i)^(claude-|gpt-|gemini-|o[1-9]\b|opus|sonnet|haiku)")
MODES = {
    "default",
    "plan",
    "auto",
    "acceptEdits",
    "bypassPermissions",
    "dontAsk",
    "read-only",
    "workspace-write",
    "full-access",
}
PLAIN_MODES = {"default", "plan", "auto"}
COMMAND = re.compile(r"^/[a-z][a-z0-9-]*$")
CATEGORIES = ("effort", "model", "mode", "command")

ADVICE = "read it from the catalog through @h7/client selectors (effortOptions, models, commands, settings) instead"

# After these words a `/` starts a regex literal, not a division.
EXPR_WORDS = {
    "return",
    "typeof",
    "instanceof",
    "in",
    "of",
    "new",
    "delete",
    "void",
    "throw",
    "case",
    "do",
    "else",
    "yield",
    "await",
}
ESCAPE = re.compile(r"^choice-lint:\s*(\S*)\s*(.*)$")


class Lexer:
    """Tokens of a JS or TS source: ("str", value, line), ("id", name, line),
    ("p", char, line) and opaque ("tpl" | "re" | "num", "", line). Comments
    leave no token; `choice-lint:` comments are collected as escapes."""

    def __init__(self, text: str):
        self.s = text
        self.i = 0
        self.line = 1
        self.escapes: dict[int, str] = {}
        self.bad_escapes: list[tuple[int, str]] = []

    def tokens(self) -> list[tuple[str, str, int]]:
        return self._lex(nested=False)

    def _lex(self, nested: bool) -> list[tuple[str, str, int]]:
        s, n = self.s, len(self.s)
        toks: list[tuple[str, str, int]] = []
        depth = 0
        while self.i < n:
            c = s[self.i]
            if c == "\n":
                self.line += 1
                self.i += 1
            elif c in " \t\r\f\v\ufeff":
                self.i += 1
            elif s.startswith("//", self.i):
                end = s.find("\n", self.i)
                end = n if end < 0 else end
                self._comment(s[self.i + 2 : end], self.line)
                self.i = end
            elif s.startswith("/*", self.i):
                end = s.find("*/", self.i + 2)
                end = n if end < 0 else end
                body = s[self.i + 2 : end]
                for k, part in enumerate(body.split("\n")):
                    self._comment(part.lstrip(" \t*"), self.line + k)
                self.line += body.count("\n")
                self.i = min(n, end + 2)
            elif c in "\"'":
                line = self.line
                toks.append(("str", self._string(c), line))
            elif c == "`":
                line = self.line
                self._template()
                toks.append(("tpl", "", line))
            elif c == "/" and _regex_ok(toks):
                line = self.line
                self._regex()
                toks.append(("re", "", line))
            elif c.isalpha() or c in "_$":
                j = self.i + 1
                while j < n and (s[j].isalnum() or s[j] in "_$"):
                    j += 1
                toks.append(("id", s[self.i : j], self.line))
                self.i = j
            elif c.isdigit():
                j = self.i + 1
                while j < n and (s[j].isalnum() or s[j] in "_."):
                    j += 1
                toks.append(("num", "", self.line))
                self.i = j
            else:
                if nested and c == "{":
                    depth += 1
                elif nested and c == "}":
                    if depth == 0:
                        self.i += 1
                        return toks
                    depth -= 1
                toks.append(("p", c, self.line))
                self.i += 1
        return toks

    def _comment(self, text: str, line: int) -> None:
        m = ESCAPE.match(text.strip())
        if not m:
            return
        word, reason = m.group(1), m.group(2).strip()
        if word != "allow":
            self.bad_escapes.append((line, f"unknown choice-lint directive {word!r}; write `// choice-lint: allow <reason>`"))
        elif not reason:
            self.bad_escapes.append((line, "choice-lint escape needs a reason: `// choice-lint: allow <reason>`"))
        else:
            self.escapes[line] = reason

    def _string(self, quote: str) -> str:
        """A quoted string; it ends at the closing quote or, unterminated,
        at the end of the line (so JSX text like `it's` costs one line)."""
        s, n = self.s, len(self.s)
        self.i += 1
        out = []
        while self.i < n:
            c = s[self.i]
            if c == "\\" and self.i + 1 < n:
                nxt = s[self.i + 1]
                if nxt == "\n":
                    self.line += 1
                else:
                    out.append(nxt)
                self.i += 2
            elif c == quote:
                self.i += 1
                break
            elif c == "\n":
                break
            else:
                out.append(c)
                self.i += 1
        return "".join(out)

    def _template(self) -> None:
        """Skip a template literal, its `${...}` parts included."""
        s, n = self.s, len(self.s)
        self.i += 1
        while self.i < n:
            c = s[self.i]
            if c == "\\":
                if s.startswith("\n", self.i + 1):
                    self.line += 1
                self.i += 2
            elif c == "`":
                self.i += 1
                return
            elif s.startswith("${", self.i):
                self.i += 2
                self._lex(nested=True)
            else:
                if c == "\n":
                    self.line += 1
                self.i += 1

    def _regex(self) -> None:
        s, n = self.s, len(self.s)
        self.i += 1
        in_class = False
        while self.i < n:
            c = s[self.i]
            if c == "\\":
                self.i += 2
                continue
            if c == "\n":
                return
            self.i += 1
            if c == "[":
                in_class = True
            elif c == "]":
                in_class = False
            elif c == "/" and not in_class:
                break
        while self.i < n and s[self.i].isalpha():
            self.i += 1


def _regex_ok(toks: list[tuple[str, str, int]]) -> bool:
    if not toks:
        return True
    kind, value, _ = toks[-1]
    if kind == "id":
        return value in EXPR_WORDS
    if kind == "p":
        return value not in ")]}"
    return False


def groups(toks: list[tuple[str, str, int]]) -> list[tuple[int, list[str]]]:
    """Groups of string literals as (first line, strings): the direct string
    items of each array literal, the keys of each object literal, and each
    run of `"a" | "b"`."""
    out: list[tuple[int, list[str]]] = []
    stack: list[tuple[str, int, list[str]]] = []
    for idx, (kind, value, line) in enumerate(toks):
        if kind == "p" and value in "([{":
            stack.append((value, line, []))
            continue
        if kind == "p" and value in ")]}":
            if stack:
                opener, first, strings = stack.pop()
                if opener in "[{" and strings:
                    out.append((first, strings))
            continue
        if not stack:
            continue
        opener, _, strings = stack[-1]
        if opener == "[" and kind == "str":
            strings.append(value)
        elif opener == "{" and kind in ("str", "id") and _is_key(toks, idx):
            strings.append(value)
    # Unions: str ("|" str)+, with nothing in between.
    idx = 0
    while idx < len(toks):
        if toks[idx][0] != "str":
            idx += 1
            continue
        run = [toks[idx][1]]
        first = toks[idx][2]
        j = idx + 1
        while j + 1 < len(toks) and toks[j][:2] == ("p", "|") and toks[j + 1][0] == "str":
            run.append(toks[j + 1][1])
            j += 2
        if len(run) >= 2:
            out.append((first, run))
        idx = j
    return out


def _is_key(toks: list[tuple[str, str, int]], idx: int) -> bool:
    before = toks[idx - 1] if idx > 0 else None
    if before is None or before[0] != "p" or before[1] not in "{,;":
        return False
    j = idx + 1
    if j < len(toks) and toks[j][:2] == ("p", "?"):
        j += 1
    return j < len(toks) and toks[j][:2] == ("p", ":")


def _distinct(values) -> list[str]:
    seen: list[str] = []
    for v in values:
        if v not in seen:
            seen.append(v)
    return seen


def categorize(strings: list[str]) -> list[tuple[str, list[str]]]:
    """The categories a group of strings falls in, each with its values."""
    hits = []
    effort = _distinct(s for s in strings if s in EFFORTS)
    if len(effort) >= 3:
        hits.append(("effort", effort))
    models = _distinct(s for s in strings if MODEL.match(s))
    if models and len(strings) >= 2:
        hits.append(("model", models))
    modes = _distinct(s for s in strings if s in MODES)
    if len(modes) >= 2 and any(m not in PLAIN_MODES for m in modes):
        hits.append(("mode", modes))
    commands = _distinct(s for s in strings if COMMAND.match(s))
    if len(commands) >= 2:
        hits.append(("command", commands))
    return hits


def lint_source(text: str) -> tuple[list[tuple[int, str, list[str]]], list[tuple[int, str]]]:
    """Hits (line, category, values) not escaped in the source, and bad
    escapes (line, message)."""
    lexer = Lexer(text)
    toks = lexer.tokens()
    hits = []
    for line, strings in groups(toks):
        if line in lexer.escapes or (line - 1) in lexer.escapes:
            continue
        for category, values in categorize(strings):
            hits.append((line, category, values))
    hits.sort()
    return hits, sorted(lexer.bad_escapes)


def source_files(root: Path) -> list[Path]:
    """Every file the lint reads, sorted."""
    bases = [p / "src" for p in sorted((root / "clients").glob("*")) if (p / "src").is_dir()]
    sdk = root / "sdk" / "ts" / "src"
    if sdk.is_dir():
        bases.append(sdk)
    gen = sdk / "gen"
    files = []
    for base in bases:
        for path in base.rglob("*"):
            if not path.is_file() or path.suffix not in EXTENSIONS:
                continue
            rel_parts = path.relative_to(base).parts
            if any(part in SKIP_DIRS for part in rel_parts[:-1]):
                continue
            if TEST_FILE.search(path.name):
                continue
            if path == gen or gen in path.parents:
                continue
            files.append(path)
    return sorted(set(files))


def read_allow(root: Path) -> tuple[list[dict], list[str]]:
    """The [[allow]] entries of clients/choice-lint.toml, and errors."""
    path = root / ALLOW_FILE
    if not path.is_file():
        return [], []
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (tomllib.TOMLDecodeError, UnicodeDecodeError) as err:
        return [], [f"{ALLOW_FILE}: does not parse: {err}"]
    entries, errors = [], []
    raw = data.get("allow", [])
    if not isinstance(raw, list):
        return [], [f"{ALLOW_FILE}: `allow` must be an array of tables ([[allow]])"]
    for n, entry in enumerate(raw, 1):
        if not isinstance(entry, dict):
            errors.append(f"{ALLOW_FILE}: allow entry {n} is not a table")
            continue
        file, category, reason = entry.get("file"), entry.get("category"), entry.get("reason")
        if not isinstance(file, str) or not file.strip():
            errors.append(f"{ALLOW_FILE}: allow entry {n} needs a `file`")
        elif category not in CATEGORIES:
            errors.append(f"{ALLOW_FILE}: allow entry {n} ({file}) needs a `category`, one of {', '.join(CATEGORIES)}")
        elif not isinstance(reason, str) or not reason.strip():
            errors.append(f"{ALLOW_FILE}: allow entry {n} ({file}) needs a `reason`")
        else:
            entries.append({"file": file.strip().replace("\\", "/"), "category": category, "reason": reason})
    return entries, errors


def check(root: Path) -> tuple[list[str], list[str], list[str]]:
    """(hits, errors, warnings) as printable lines."""
    entries, errors = read_allow(root)
    used = [False] * len(entries)
    hits = []
    for path in source_files(root):
        rel = path.relative_to(root).as_posix()
        try:
            text = path.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError) as err:
            errors.append(f"{rel}: cannot read: {err}")
            continue
        found, bad = lint_source(text)
        for line, message in bad:
            errors.append(f"{rel}:{line}: {message}")
        for line, category, values in found:
            allowed = False
            for n, entry in enumerate(entries):
                if entry["file"] == rel and entry["category"] == category:
                    used[n] = True
                    allowed = True
            if not allowed:
                shown = ", ".join(f'"{v}"' for v in values)
                hits.append(f"{rel}:{line}: {category} list [{shown}]: {ADVICE}")
    warnings = [
        f"WARNING: {ALLOW_FILE}: allow entry for {e['file']} ({e['category']}) matches nothing; delete it"
        for e, u in zip(entries, used)
        if not u
    ]
    return hits, errors, warnings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="choice_lint", description="Flag hard-coded choice lists in client code.")
    parser.add_argument("--root", type=Path, default=ROOT, help="repo root (default: this repo)")
    sub = parser.add_subparsers(dest="command", required=True)
    run = sub.add_parser("check", help="lint the clients and the TS SDK")
    run.add_argument("--root", type=Path, default=argparse.SUPPRESS, help="repo root (default: this repo)")
    args = parser.parse_args(argv)
    root = args.root.resolve()
    hits, errors, warnings = check(root)
    for line in warnings:
        print(line, file=sys.stderr)
    for line in hits + errors:
        print(line)
    if hits or errors:
        print(
            f"choice-lint: {len(hits)} hard-coded list(s), {len(errors)} error(s). "
            f"Escape a real exception with `// choice-lint: allow <reason>`.",
            file=sys.stderr,
        )
        return 1
    print("choice-lint: clean")
    return 0


if __name__ == "__main__":
    sys.exit(main())
