"""Choice lint: no hard-coded choice lists in client code (client parity).

The server owns every list a user picks from: efforts, models, permission
modes and commands come from the catalog. This lint flags literal lists of
them in client code, so a client reads them through the `@h7/client`
selectors instead of keeping its own copy.

    python devtools/qa/parity/choice_lint.py check [--root DIR]

It scans clients/*/src/** and sdk/ts/src/** files ending in .ts, .tsx, .mts,
.cts, .js, .jsx, .mjs or .cjs (not sdk/ts/src/gen/, node_modules, test/,
tests/ or __tests__/ folders, or *.test.*, *_test.*, *.spec.* and *_spec.*
files). A small tokenizer skips comments and the text of template literals
(the code inside `${...}` is read) and collects groups of string literals:

- array literals (also inside `new Set(...)` and `new Map(...)`): the
  direct string items, plus, for each direct child, the first string of a
  child array (Map or tuple entries) or the `value`, `id` or `name` string
  of a child object (Choice-shaped lists);
- object literal keys (quoted or bare, so label maps count);
- TS unions of string literals;
- the string `case` labels of one `switch` block.

A group is flagged when it holds:

- effort: 3 or more distinct of minimal, low, medium, high, xhigh, max;
- model: a model id (claude-, gpt-, gemini-, o1..o9, opus, sonnet, haiku)
  in a group of 2 or more strings;
- mode: 2 or more distinct permission modes (Claude's and Codex's names),
  one of them not default, plan or auto;
- command: 2 or more slash names (/name) with at least one known command
  name among them, or (not for object keys) 3 or more known command names
  without the slash, as the catalog's Command.name holds them.

Escapes: `// choice-lint: allow <reason>` on the group's first line, or
alone on the line above, suppresses it; an escape without a reason is an
error, and one that suppresses nothing warns. Known hits are listed in
clients/choice-lint.toml as [[allow]] entries (file, category, reason and
optional values: with values, the entry covers only the group with exactly
those values). An entry that matches nothing only warns.

Not seen: equality chains (`m === "plan" || m === "dontAsk"`) and lists
built at run time.

Exit 1 on any hit or bad escape. Stdlib only.
"""

from __future__ import annotations

import argparse
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
ALLOW_FILE = "clients/choice-lint.toml"
EXTENSIONS = {".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"}
SKIP_DIRS = {"node_modules", "test", "tests", "__tests__"}
TEST_FILE = re.compile(r"[._](test|spec)\.")

EFFORTS = {"minimal", "low", "medium", "high", "xhigh", "max"}
MODEL = re.compile(r"(?i)^(claude-|gpt-|gemini-|o[1-9]\b|opus|sonnet|haiku)")
MODES = {
    # H7 and Claude permission modes.
    "default",
    "plan",
    "auto",
    "acceptEdits",
    "bypassPermissions",
    "dontAsk",
    # Codex approval policies and sandbox modes (server/backends/codex),
    # in both spellings. `never` is left out: it is too common a word.
    "on-request",
    "on-failure",
    "untrusted",
    "read-only",
    "workspace-write",
    "danger-full-access",
    "readOnly",
    "workspaceWrite",
    "dangerFullAccess",
}
PLAIN_MODES = {"default", "plan", "auto"}
SLASH_NAME = re.compile(r"^/([a-z][a-z0-9-]*)$")
# Command names built into H7 or into the agent CLIs it wraps (Claude Code,
# Codex). The backends report their commands only at run time, so this set
# is kept here; it holds names that are rare in a list of other words.
COMMAND_NAMES = {
    "help",
    "clear",
    "compact",
    "model",
    "effort",
    "exit",
    "quit",
    "resume",
    "cost",
    "usage",
    "init",
    "memory",
    "permissions",
    "approvals",
    "login",
    "logout",
    "mcp",
    "agents",
    "doctor",
    "undo",
    "review",
    "fork",
    "rewind",
    "hooks",
    "bug",
    "feedback",
}
# A Choice-shaped child object gives its parent array the string at one of
# these keys.
PICK_KEYS = ("value", "id", "name")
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
    ("p", char, line) and opaque ("tpl" | "re" | "num", "", line). The code
    inside each `${...}` of a template literal follows its "tpl" token,
    wrapped in ("p", "(") and ("p", ")"). Comments leave no token;
    `choice-lint:` comments are collected as escapes."""

    def __init__(self, text: str):
        self.s = text
        self.i = 0
        self.line = 1
        # line -> (reason, alone): `alone` is true when the comment is the
        # only thing on its line, so it may cover the next line.
        self.escapes: dict[int, tuple[str, bool]] = {}
        self.bad_escapes: list[tuple[int, str]] = []

    def tokens(self) -> list[tuple[str, str, int]]:
        return self._lex(nested=False)

    def _alone_before(self, pos: int) -> bool:
        start = self.s.rfind("\n", 0, pos) + 1
        return not self.s[start:pos].strip()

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
                self._comment(s[self.i + 2 : end], self.line, self._alone_before(self.i))
                self.i = end
            elif s.startswith("/*", self.i):
                end = s.find("*/", self.i + 2)
                end = n if end < 0 else end
                body = s[self.i + 2 : end]
                alone = self._alone_before(self.i)
                for k, part in enumerate(body.split("\n")):
                    self._comment(part.lstrip(" \t*"), self.line + k, alone or k > 0)
                self.line += body.count("\n")
                self.i = min(n, end + 2)
            elif c in "\"'":
                line = self.line
                toks.append(("str", self._string(c), line))
            elif c == "`":
                line = self.line
                toks.append(("tpl", "", line))
                toks.extend(self._template())
            # A `/` after `)` is taken as a division, so a regex literal there
            # (`if (ok) /x"/.test(s)`) is misread, and a quote in it starts a
            # string that runs to the end of the line. This is rare.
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

    def _comment(self, text: str, line: int, alone: bool) -> None:
        m = ESCAPE.match(text.strip())
        if not m:
            return
        word, reason = m.group(1), m.group(2).strip()
        if word != "allow":
            self.bad_escapes.append((line, f"unknown choice-lint directive {word!r}; write `// choice-lint: allow <reason>`"))
        elif not reason:
            self.bad_escapes.append((line, "choice-lint escape needs a reason: `// choice-lint: allow <reason>`"))
        else:
            self.escapes[line] = (reason, alone)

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

    def _template(self) -> list[tuple[str, str, int]]:
        """Skip a template literal's text; return the tokens of the code in
        its `${...}` parts, each part wrapped in parentheses."""
        s, n = self.s, len(self.s)
        self.i += 1
        toks: list[tuple[str, str, int]] = []
        while self.i < n:
            c = s[self.i]
            if c == "\\":
                if s.startswith("\n", self.i + 1):
                    self.line += 1
                self.i += 2
            elif c == "`":
                self.i += 1
                break
            elif s.startswith("${", self.i):
                toks.append(("p", "(", self.line))
                self.i += 2
                toks.extend(self._lex(nested=True))
                toks.append(("p", ")", self.line))
            else:
                if c == "\n":
                    self.line += 1
                self.i += 1
        return toks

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


class Group:
    """A group of string literals: its first line, its strings and where it
    comes from ("array", "keys", "union" or "case")."""

    def __init__(self, line: int, strings: list[str], kind: str):
        self.line = line
        self.strings = strings
        self.kind = kind


class _Frame:
    def __init__(self, opener: str, line: int, start: int, switch: bool = False):
        self.opener = opener
        self.line = line
        self.start = start  # token index of the opener
        self.switch = switch
        self.strings: list[str] = []
        # What this bracket gives its parent array: the first string of an
        # array, or the `value`/`id`/`name` string of an object.
        self.pick: str | None = None
        self.pick_rank = len(PICK_KEYS)


def groups(toks: list[tuple[str, str, int]]) -> list[Group]:
    """The groups of string literals in a token list (see the module doc)."""
    out: list[Group] = []
    stack: list[_Frame] = []
    # The token before the `(` of the last closed parenthesis, and the index
    # of that `)`: a `{` right after `switch (...)` opens a switch block.
    paren_head: tuple[str, str, int] | None = None
    paren_close = -1
    for idx, (kind, value, line) in enumerate(toks):
        if kind == "p" and value in "([{":
            switch = value == "{" and idx - 1 == paren_close and paren_head is not None and paren_head[:2] == ("id", "switch")
            stack.append(_Frame(value, line, idx, switch))
            continue
        if kind == "p" and value in ")]}":
            if not stack:
                continue
            frame = stack.pop()
            if frame.opener == "(":
                paren_head = toks[frame.start - 1] if frame.start > 0 else None
                paren_close = idx
            if frame.strings and frame.opener in "[{":
                kind_name = "case" if frame.switch else ("array" if frame.opener == "[" else "keys")
                out.append(Group(frame.line, frame.strings, kind_name))
            if stack and stack[-1].opener == "[" and frame.opener in "[{" and frame.pick is not None:
                stack[-1].strings.append(frame.pick)
            continue
        if not stack:
            continue
        frame = stack[-1]
        if frame.opener == "[" and kind == "str":
            frame.strings.append(value)
            if frame.pick is None and toks[idx - 1][:2] == ("p", "["):
                frame.pick = value
        elif frame.opener == "{" and frame.switch:
            if kind == "str" and toks[idx - 1][:2] == ("id", "case") and _next_is(toks, idx, ":"):
                frame.strings.append(value)
        elif frame.opener == "{" and kind in ("str", "id") and _is_key(toks, idx):
            frame.strings.append(value)
        elif frame.opener == "{" and kind == "str" and idx >= 2 and toks[idx - 1][:2] == ("p", ":"):
            key = toks[idx - 2]
            if key[0] in ("str", "id") and key[1] in PICK_KEYS and _is_key(toks, idx - 2):
                rank = PICK_KEYS.index(key[1])
                if rank < frame.pick_rank and (_next_is(toks, idx, ",") or _next_is(toks, idx, "}")):
                    frame.pick, frame.pick_rank = value, rank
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
            out.append(Group(first, run, "union"))
        idx = j
    return out


def _next_is(toks: list[tuple[str, str, int]], idx: int, char: str) -> bool:
    return idx + 1 < len(toks) and toks[idx + 1][:2] == ("p", char)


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


def categorize(strings: list[str], kind: str = "array") -> list[tuple[str, list[str]]]:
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
    slashed = _distinct(s for s in strings if SLASH_NAME.match(s))
    bare = _distinct(s for s in strings if s in COMMAND_NAMES)
    if len(slashed) >= 2 and any(SLASH_NAME.match(s).group(1) in COMMAND_NAMES for s in slashed):
        hits.append(("command", slashed))
    elif kind != "keys" and len(bare) >= 3:
        hits.append(("command", bare))
    return hits


def lint_source(text: str) -> tuple[list[tuple[int, str, list[str]]], list[tuple[int, str]], list[int]]:
    """Hits (line, category, values) not escaped in the source, bad escapes
    (line, message), and the lines of escapes that suppress nothing."""
    lexer = Lexer(text)
    toks = lexer.tokens()
    hits = []
    used: set[int] = set()
    for group in groups(toks):
        found = categorize(group.strings, group.kind)
        if not found:
            continue
        line = group.line
        if line in lexer.escapes:
            used.add(line)
            continue
        above = lexer.escapes.get(line - 1)
        if above is not None and above[1]:
            used.add(line - 1)
            continue
        for category, values in found:
            hits.append((line, category, values))
    hits.sort()
    unused = sorted(line for line in lexer.escapes if line not in used)
    return hits, sorted(lexer.bad_escapes), unused


def source_files(root: Path) -> list[Path]:
    """Every file the lint reads, sorted. Only `src` is read: code outside
    it (mocks, scripts, snapshot scenes) is test tooling."""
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
        values = entry.get("values")
        if not isinstance(file, str) or not file.strip():
            errors.append(f"{ALLOW_FILE}: allow entry {n} needs a `file`")
        elif category not in CATEGORIES:
            errors.append(f"{ALLOW_FILE}: allow entry {n} ({file}) needs a `category`, one of {', '.join(CATEGORIES)}")
        elif not isinstance(reason, str) or not reason.strip():
            errors.append(f"{ALLOW_FILE}: allow entry {n} ({file}) needs a `reason`")
        elif values is not None and (
            not isinstance(values, list) or not values or not all(isinstance(v, str) for v in values)
        ):
            errors.append(f"{ALLOW_FILE}: allow entry {n} ({file}) has `values` that is not a non-empty list of strings")
        else:
            entries.append(
                {
                    "file": file.strip().replace("\\", "/"),
                    "category": category,
                    "reason": reason,
                    "values": None if values is None else set(values),
                }
            )
    return entries, errors


def check(root: Path) -> tuple[list[str], list[str], list[str]]:
    """(hits, errors, warnings) as printable lines."""
    entries, errors = read_allow(root)
    used = [False] * len(entries)
    hits = []
    warnings = []
    for path in source_files(root):
        rel = path.relative_to(root).as_posix()
        try:
            text = path.read_text(encoding="utf-8")
        except (UnicodeDecodeError, OSError) as err:
            errors.append(f"{rel}: cannot read: {err}")
            continue
        found, bad, unused = lint_source(text)
        for line, message in bad:
            errors.append(f"{rel}:{line}: {message}")
        for line in unused:
            warnings.append(f"WARNING: {rel}:{line}: choice-lint escape suppresses nothing; delete it")
        for line, category, values in found:
            allowed = False
            for n, entry in enumerate(entries):
                if entry["file"] != rel or entry["category"] != category:
                    continue
                if entry["values"] is not None and entry["values"] != set(values):
                    continue
                used[n] = True
                allowed = True
            if not allowed:
                shown = ", ".join(f'"{v}"' for v in values)
                hits.append(f"{rel}:{line}: {category} list [{shown}]: {ADVICE}")
    warnings += [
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
