#!/usr/bin/env python3
"""The layer-1 test rules of the 0.6 crates. Python 3.9 or newer, standard
library only; reads files, never runs cargo and never touches the network.

    python3 devtools/test-rules/check.py [ROOT] [--all]

Scope: every crate (a folder holding a Cargo.toml) under server/, except the
0.5 server/h7-* crates, plus devtools/h7-fuzz-targets. New crates are found
by walking, so the script needs no edit when one is added. tests/e2e-06 is
the release layer and is skipped.

Test code: <crate>/tests/**/*.rs (minus tests/fixtures/ and tests/golden/),
src/**/tests.rs, src/**/tests/*.rs, files a `#[cfg(test)] mod x;` pulls in,
and the bodies of inline `#[cfg(test)] mod x { .. }` modules. A test fn with
`#[ignore = "nightly"]` is skipped, and so is a file with
`#![cfg(feature = "nightly")]` or `#![cfg_attr(not(feature = "nightly"),
ignore)]`: those run in the nightly layer.

Rules (README.md has the details):

    sleep          a real sleep (std::thread::sleep always; tokio's sleep
                   unless the clock is paused)
    network        a non-loopback bind or connect, or an HTTP client
    agent-cli      spawning or locating a real agent CLI
    snapshot       snapshot files, *_BLESS switches, golden/snapshot paths
    cases          a property test running more than 64 cases by default
    ignore-reason  an #[ignore] whose reason is not "nightly"
    timeout        a per-test tokio timeout without a paused clock
                   (warning only, never fails)

A reviewed exception is a comment on the line of the hit or the line above:

    // test-rules: allow(<rule>): <reason>

The reason is required (an allow without one is itself a hit, rule
`allow-reason`), and every allow that suppressed a hit is printed.

Each hit prints `test-rules: <rule> <file>:<line> <fn>: <what to do>`. Under
GitHub Actions (GITHUB_ACTIONS set) hits in the crates listed in
devtools/test-rules/enforced.txt (read from ROOT) are `::error` annotations
and the rest `::warning`. The exit code is 1 only when an enforced crate has
a hit, or when any crate has one and --all is given. `timeout` never fails.
"""

from __future__ import annotations

import bisect
import os
import re
import sys
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Set, Tuple

RULES = (
    "sleep",
    "network",
    "agent-cli",
    "snapshot",
    "cases",
    "ignore-reason",
    "timeout",
)
ALLOW_RULE = "allow-reason"
WARN_ONLY = {"timeout"}
MAX_CASES = 64
AGENT_CLIS = {"claude", "codex", "gemini", "opencode", "cursor-agent", "amp"}
TEST_ATTRS = {
    "test",
    "tokio::test",
    "rstest",
    "test_case",
    "test_log::test",
    "proptest",
    "test_strategy::proptest",
}
PRUNE_DIRS = {"target", ".git", "node_modules", "e2e-06"}
ENFORCED_FILE = "devtools/test-rules/enforced.txt"

FIX = {
    "sleep-std": "use tokio's paused clock (#[tokio::test(start_paused = true)]) "
    "or an explicit signal, never std::thread::sleep",
    "sleep-tokio": "mark the test #[tokio::test(start_paused = true)] or wait on "
    "an explicit signal instead of a real sleep",
    "network": "bind or connect to loopback (127.0.0.1) only, or use the fake "
    "transport",
    "http": "no HTTP client in layer 1: use a fake, or mark the test "
    '#[ignore = "nightly"]',
    "agent-cli": "never run a real agent CLI: use fake_backend()",
    "snapshot": "assert the specific outcome instead of a snapshot file",
    "cases": "build the config with Config::with_cases(cases(32)) "
    "(h7_test_support::cases); nightly raises PROPTEST_CASES",
    "ignore-reason": 'use #[ignore = "nightly"] for a heavy test, or delete it',
    "timeout": "drop the per-test timeout or pause the clock: run time is "
    "reported, never limited",
    "allow-reason": "write the reason: // test-rules: allow(<rule>): <reason>",
    "allow-rule": "allow() takes a rule id: " + ", ".join(RULES),
}


# --------------------------------------------------------------------------
# Lexer


class Lexed:
    """A Rust source with comments, strings and char literals blanked.

    `code` has the same length and line breaks as `src`; comment text and the
    contents of string and char literals are spaces (string quotes stay), so
    a regex over `code` never matches inside them. `strings` keeps every
    string literal as (quote offset, end offset, raw contents) and `comments`
    every comment as (offset, text)."""

    _JUMP = re.compile(r"[/\"']")

    def __init__(self, src: str):
        self.src = src
        self.strings: List[Tuple[int, int, str]] = []
        self.comments: List[Tuple[int, str]] = []
        self.code = self._lex(src)
        self._line_starts = [0] + [m.end() for m in re.finditer(r"\n", src)]
        self._string_starts = [s[0] for s in self.strings]

    def _lex(self, src: str) -> str:
        out = list(src)
        n = len(src)

        def blank(a: int, b: int) -> None:
            for k in range(a, min(b, n)):
                if out[k] != "\n" and out[k] != "\r":
                    out[k] = " "

        i = 0
        while True:
            m = self._JUMP.search(src, i)
            if not m:
                break
            i = m.start()
            c = src[i]
            if c == "/":
                if src.startswith("//", i):
                    j = src.find("\n", i)
                    j = n if j < 0 else j
                    self.comments.append((i, src[i:j]))
                    blank(i, j)
                    i = j
                elif src.startswith("/*", i):
                    depth, j = 1, i + 2
                    while j < n and depth:
                        if src.startswith("/*", j):
                            depth, j = depth + 1, j + 2
                        elif src.startswith("*/", j):
                            depth, j = depth - 1, j + 2
                        else:
                            j += 1
                    self.comments.append((i, src[i:j]))
                    blank(i, j)
                    i = j
                else:
                    i += 1
            elif c == '"':
                hashes = 0
                k = i
                while k > 0 and src[k - 1] == "#":
                    hashes, k = hashes + 1, k - 1
                raw = False
                if k > 0 and src[k - 1] == "r":
                    p = k - 1
                    if p > 0 and src[p - 1] in "bc":
                        p -= 1
                    raw = p == 0 or not _ident(src[p - 1])
                if raw:
                    term = '"' + "#" * hashes
                    e = src.find(term, i + 1)
                    e = n if e < 0 else e
                    self.strings.append((i, e + 1, src[i + 1 : e]))
                    blank(i + 1, e)
                    i = e + len(term)
                else:
                    j = i + 1
                    while j < n and src[j] != '"':
                        j += 2 if src[j] == "\\" else 1
                    self.strings.append((i, j + 1, src[i + 1 : j]))
                    blank(i + 1, j)
                    i = j + 1
            else:  # a quote: char literal or lifetime/label
                if i + 1 < n and src[i + 1] == "\\":
                    j = i + 3
                    while j < n and src[j] != "'" and src[j] != "\n":
                        j += 1
                    if j < n and src[j] == "'":
                        blank(i + 1, j)
                        i = j + 1
                        continue
                    i += 1
                elif i + 2 < n and src[i + 2] == "'" and src[i + 1] != "\n":
                    blank(i + 1, i + 2)
                    i += 3
                else:
                    i += 1
        return "".join(out)

    def line(self, off: int) -> int:
        return bisect.bisect_right(self._line_starts, off)

    def strings_in(self, a: int, b: int) -> List[Tuple[int, int, str]]:
        k = bisect.bisect_left(self._string_starts, a)
        res = []
        while k < len(self.strings) and self.strings[k][0] < b:
            res.append(self.strings[k])
            k += 1
        return res


def _ident(ch: str) -> bool:
    return ch.isalnum() or ch == "_"


def match_close(code: str, i: int) -> Optional[int]:
    """Index of the bracket closing the one at `i` (any of ( [ {)."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    opener = code[i]
    closer = pairs[opener]
    depth = 0
    for k in range(i, len(code)):
        ch = code[k]
        if ch == opener:
            depth += 1
        elif ch == closer:
            depth -= 1
            if depth == 0:
                return k
    return None


# --------------------------------------------------------------------------
# Items: attributes, fns, test modules


class Attr:
    def __init__(self, lx: Lexed, start: int, end: int, inner: bool):
        self.start, self.end, self.inner = start, end, inner
        open_at = start + (2 if inner else 1)
        self.body_start, self.body_end = open_at + 1, end - 1
        self.text = re.sub(r"\s+", " ", lx.code[self.body_start : self.body_end]).strip()
        m = re.match(r"[\w:]+", self.text)
        self.name = m.group(0) if m else ""
        self.literals = [s[2] for s in lx.strings_in(self.body_start, self.body_end)]

    def is_cfg_test(self) -> bool:
        if self.name != "cfg":
            return False
        t = self.text.replace(" ", "")
        if t == "cfg(test)":
            return True
        return t.startswith("cfg(all(") and re.search(r"[(,]test[,)]", t) is not None and "not(test" not in t

    def is_nightly_marker(self) -> bool:
        """`ignore = "nightly"`, `cfg(feature = "nightly")` or
        `cfg_attr(not(feature = "nightly"), ignore)`."""
        t = self.text.replace(" ", "")
        if "nightly" not in self.literals:
            return False
        if self.name == "ignore" and re.fullmatch(r'ignore="\s*"', t):
            return True
        if self.name == "cfg" and re.fullmatch(r'cfg\(feature="\s*"\)', t):
            return True
        return self.name == "cfg_attr" and re.match(r'cfg_attr\(not\(feature="\s*"\),ignore', t) is not None


class Fn:
    def __init__(self, name: str, kw: int, body: Optional[Tuple[int, int]], attrs: List[Attr]):
        self.name, self.kw, self.body, self.attrs = name, kw, body, attrs
        names = {a.name for a in attrs}
        self.is_test = bool(names & TEST_ATTRS)
        self.tokio = next((a for a in attrs if a.name == "tokio::test"), None)
        self.paused = self.tokio is not None and re.search(r"start_paused\s*=\s*true", self.tokio.text) is not None
        self.nightly = any(a.is_nightly_marker() for a in attrs if a.name in ("ignore", "cfg_attr"))

    def contains(self, off: int) -> bool:
        return self.body is not None and self.body[0] <= off <= self.body[1]


_FN_RE = re.compile(r"\bfn\s+([A-Za-z_]\w*)")
_MOD_RE = re.compile(r"\bmod\s+([A-Za-z_]\w*)\s*([;{])")
_QUALS = {"pub", "async", "unsafe", "const", "extern", "default"}


class Parsed:
    def __init__(self, lx: Lexed):
        self.lx = lx
        code = lx.code
        self.attrs: List[Attr] = []
        last = -1
        for m in re.finditer(r"#!?\[", code):
            if m.start() < last:
                continue
            close = match_close(code, m.end() - 1)
            if close is None:
                continue
            a = Attr(lx, m.start(), close + 1, code[m.start() + 1] == "!")
            self.attrs.append(a)
            last = a.end
        self._attr_by_end = {a.end: a for a in self.attrs}
        self.fns: List[Fn] = []
        for m in _FN_RE.finditer(code):
            self.fns.append(Fn(m.group(1), m.start(), self._fn_body(m.end()), self.attrs_before(m.start())))
        first_brace = code.find("{")
        self.file_attrs = [a for a in self.attrs if a.inner and (first_brace < 0 or a.start < first_brace)]

    def _fn_body(self, i: int) -> Optional[Tuple[int, int]]:
        code = self.lx.code
        depth = 0
        while i < len(code):
            ch = code[i]
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth -= 1
            elif depth <= 0 and ch == ";":
                return None
            elif depth <= 0 and ch == "{":
                close = match_close(code, i)
                return (i, close if close is not None else len(code))
            i += 1
        return None

    def attrs_before(self, pos: int) -> List[Attr]:
        """The outer attributes of the item whose keyword is at `pos`, through
        qualifiers such as pub(crate), async, unsafe and extern "C"."""
        code = self.lx.code
        res: List[Attr] = []
        k = pos
        while k > 0:
            j = k
            while j > 0 and code[j - 1].isspace():
                j -= 1
            if j == 0:
                break
            if code[j - 1] == "]":
                a = self._attr_by_end.get(j)
                if a is None or a.inner:
                    break
                res.append(a)
                k = a.start
                continue
            head = code[max(0, j - 60) : j]
            m = re.search(r'(?:pub\s*\([^()]*\)|extern\s*"[^"]*"|\b[A-Za-z_]\w*)$', head)
            if not m:
                break
            word = m.group(0)
            if word.startswith("pub") or word.startswith("extern") or word in _QUALS:
                k = j - len(word)
                continue
            break
        res.reverse()
        return res

    def test_mods(self) -> Tuple[List[Tuple[int, int]], List[Tuple[str, Optional[str]]]]:
        """Inline `#[cfg(test)] mod x { .. }` bodies, and `#[cfg(test)] mod
        x;` declarations as (name, #[path] value)."""
        bodies, decls = [], []
        for m in _MOD_RE.finditer(self.lx.code):
            attrs = self.attrs_before(m.start())
            if not any(a.is_cfg_test() for a in attrs):
                continue
            if m.group(2) == "{":
                close = match_close(self.lx.code, m.end() - 1)
                bodies.append((m.end() - 1, close if close is not None else len(self.lx.code)))
            else:
                decls.append((m.group(1), _path_attr(attrs)))
        return bodies, decls

    def all_mod_decls(self) -> List[Tuple[str, Optional[str]]]:
        res = []
        for m in _MOD_RE.finditer(self.lx.code):
            if m.group(2) == ";":
                res.append((m.group(1), _path_attr(self.attrs_before(m.start()))))
        return res


def _path_attr(attrs: List[Attr]) -> Optional[str]:
    for a in attrs:
        if a.name == "path" and a.literals:
            return a.literals[0]
    return None


def resolve_mod(file: Path, name: str, path_attr: Optional[str]) -> List[Path]:
    if path_attr:
        return [file.parent / path_attr]
    if file.name in ("lib.rs", "main.rs", "mod.rs"):
        base = file.parent
    else:
        base = file.parent / file.stem
    return [base / (name + ".rs"), base / name / "mod.rs"]


# --------------------------------------------------------------------------
# Crates and files


def find_crates(root: Path) -> List[Path]:
    crates: List[Path] = []
    bases = [(root / "server", True), (root / "devtools" / "h7-fuzz-targets", False)]
    for base, is_server in bases:
        if not base.is_dir():
            continue
        for dirpath, dirnames, filenames in os.walk(base):
            here = Path(dirpath)
            keep = []
            for d in sorted(dirnames):
                if d in PRUNE_DIRS or d in ("src", "tests", "benches", "examples"):
                    continue
                if is_server and here == base and d.startswith("h7-"):
                    continue
                keep.append(d)
            dirnames[:] = keep
            if "Cargo.toml" in filenames:
                crates.append(here)
    return sorted(crates)


def _walk_rs(top: Path, prune: Set[str]) -> List[Path]:
    res: List[Path] = []
    if not top.is_dir():
        return res
    for dirpath, dirnames, filenames in os.walk(top):
        here = Path(dirpath)
        dirnames[:] = sorted(
            d
            for d in dirnames
            if d not in PRUNE_DIRS and not (here == top and d in prune) and not (here / d / "Cargo.toml").exists()
        )
        res.extend(here / f for f in sorted(filenames) if f.endswith(".rs"))
    return res


def read(path: Path) -> str:
    with open(path, encoding="utf-8", errors="replace") as f:
        return f.read()


# --------------------------------------------------------------------------
# Hits


class Hit:
    def __init__(self, rule: str, file: str, line: int, fn: str, what: str, crate: str):
        self.rule, self.file, self.line, self.fn, self.what, self.crate = rule, file, line, fn, what, crate
        self.warn_only = rule in WARN_ONLY

    def text(self) -> str:
        return "test-rules: %s %s:%d %s: %s" % (self.rule, self.file, self.line, self.fn, self.what)

    def key(self) -> Tuple[str, int, str]:
        return (self.file, self.line, self.rule)


class Allow:
    def __init__(self, rule: str, file: str, line: int, reason: str):
        self.rule, self.file, self.line, self.reason = rule, file, line, reason


_ALLOW_RE = re.compile(r"test-rules:\s*allow\(([^)]*)\)\s*(?::(.*))?")


class FileCheck:
    def __init__(self, root: Path, crate: str, path: Path, src: str, whole: bool):
        self.rel = path.relative_to(root).as_posix()
        self.crate = crate
        self.lx = Lexed(src)
        self.p = Parsed(self.lx)
        code = self.lx.code
        self.hits: List[Hit] = []
        self.allows: Dict[Tuple[int, str], str] = {}
        self.honoured: List[Allow] = []
        if whole:
            self.regions = [(0, len(code))]
        else:
            self.regions = self.p.test_mods()[0]
        self.skip = [f.body for f in self.p.fns if f.nightly and f.body] + [
            (a.start, a.end) for f in self.p.fns if f.nightly for a in f.attrs
        ]
        if any(a.is_nightly_marker() for a in self.p.file_attrs):
            self.regions = []
        self.test_fns = [f for f in self.p.fns if f.is_test and self.in_scope(f.kw)]
        tokio_tests = [f for f in self.test_fns if f.tokio is not None and not f.nightly]
        self.all_paused = bool(tokio_tests) and all(f.paused for f in tokio_tests)
        self.uses = [code[m.start() : code.find(";", m.start())] for m in re.finditer(r"\buse\s+", code)]

    # -- scope helpers
    def in_scope(self, off: int) -> bool:
        if not any(a <= off <= b for a, b in self.regions):
            return False
        return not any(a <= off <= b for a, b in self.skip)

    def fn_at(self, off: int, tests_only: bool = False) -> Optional[Fn]:
        best = None
        for f in self.p.fns:
            if f.contains(off) and (not tests_only or f.is_test):
                if best is None or f.body[0] > best.body[0]:
                    best = f
        return best

    def hit(self, rule: str, off: int, what: str) -> None:
        f = self.fn_at(off)
        self.hits.append(Hit(rule, self.rel, self.lx.line(off), f.name if f else "-", what, self.crate))

    def paused_at(self, off: int) -> bool:
        """True if the clock is paused at `off`: the enclosing test fn is
        `#[tokio::test(start_paused = true)]`, or `off` is in a helper and
        every tokio test of the file is paused."""
        t = self.fn_at(off, tests_only=True)
        if t is not None:
            return t.paused
        return self.all_paused

    def imports(self, crate_prefix: str, word: str) -> bool:
        for u in self.uses:
            m = re.match(r"use\s+(?:::)?(\w+)", u)
            if m and m.group(1) == crate_prefix and re.search(r"\b%s\b" % word, u):
                return True
        return False

    def arg_span(self, open_paren: int) -> Tuple[int, int]:
        close = match_close(self.lx.code, open_paren)
        return (open_paren + 1, close if close is not None else len(self.lx.code))

    # -- rules
    def run(self) -> None:
        self.collect_allows()
        if self.regions:
            self.rule_sleep_timeout()
            self.rule_network()
            self.rule_agent_cli()
            self.rule_snapshot()
            self.rule_cases()
            self.rule_ignore()
        self.apply_allows()

    def collect_allows(self) -> None:
        for off, text in self.lx.comments:
            m = _ALLOW_RE.search(text)
            if not m:
                continue
            line = self.lx.line(off)
            reason = (m.group(2) or "").strip()
            if reason.endswith("*/"):
                reason = reason[:-2].strip()
            rules = [r.strip() for r in m.group(1).split(",") if r.strip()]
            f = self.fn_at(off)
            fname = f.name if f else "-"
            bad = [r for r in rules if r not in RULES] or ([] if rules else ["(none)"])
            if bad:
                self.hits.append(Hit(ALLOW_RULE, self.rel, line, fname, "unknown rule %s: %s" % (", ".join(bad), FIX["allow-rule"]), self.crate))
                continue
            if not reason:
                self.hits.append(Hit(ALLOW_RULE, self.rel, line, fname, FIX["allow-reason"], self.crate))
                continue
            for r in rules:
                self.allows[(line, r)] = reason
                self.allows[(line + 1, r)] = reason

    def apply_allows(self) -> None:
        kept = []
        for h in self.hits:
            reason = self.allows.get((h.line, h.rule))
            if reason is not None and h.rule != ALLOW_RULE:
                self.honoured.append(Allow(h.rule, h.file, h.line, reason))
            else:
                kept.append(h)
        self.hits = kept

    def _calls(self, pattern: str) -> Iterable[re.Match]:
        code = self.lx.code
        for m in re.finditer(pattern, code):
            if not self.in_scope(m.start()):
                continue
            if re.search(r"\bfn\s+$", code[max(0, m.start() - 12) : m.start()]):
                continue
            yield m

    def rule_sleep_timeout(self) -> None:
        std_bare = self.imports("std", r"sleep")
        tokio_bare = self.imports("tokio", r"sleep")
        for m in self._calls(r"(?<![\w:])(?:std::)?thread::sleep\s*\("):
            self.hit("sleep", m.start(), FIX["sleep-std"])
        tokio_sleeps = list(self._calls(r"(?<![\w:])(?:tokio::)?time::sleep(?:_until)?\s*\("))
        if std_bare or tokio_bare:
            for m in self._calls(r"(?<![\w.:])sleep(?:_until)?\s*\("):
                if tokio_bare and not std_bare:
                    tokio_sleeps.append(m)
                else:
                    self.hit("sleep", m.start(), FIX["sleep-std"])
        for m in tokio_sleeps:
            if not self.paused_at(m.start()):
                self.hit("sleep", m.start(), FIX["sleep-tokio"])
        timeouts = list(self._calls(r"(?<![\w:])(?:tokio::)?time::timeout(?:_at)?\s*\("))
        if self.imports("tokio", r"timeout"):
            timeouts += list(self._calls(r"(?<![\w.:])timeout(?:_at)?\s*\("))
        for m in timeouts:
            if not self.paused_at(m.start()):
                self.hit("timeout", m.start(), FIX["timeout"])

    def rule_network(self) -> None:
        code = self.lx.code
        pat = (
            r"(?<![\w])(?:TcpListener|TcpStream|UdpSocket|TcpSocket)::(?:bind|connect)\s*\("
            r"|(?<![\w])Endpoint::(?:server|client)\s*\("
            r"|(?<![\w.])connect_async(?:_with_config|_tls_with_config)?\s*\("
        )
        for m in self._calls(pat):
            a, b = self.arg_span(m.end() - 1)
            bad = [s[2] for s in self.lx.strings_in(a, b) if non_loopback(s[2])]
            arg = code[a:b]
            if "UNSPECIFIED" in arg or re.search(r"\[\s*0\s*,\s*0\s*,\s*0\s*,\s*0\s*\]", arg):
                bad.append("unspecified address")
            if bad:
                self.hit("network", m.start(), "%s (%s)" % (FIX["network"], bad[0]))
        for m in self._calls(r"(?<![\w])(?:reqwest|ureq)::|(?<![\w])hyper::(?:client|Client)\b|(?<![\w])hyper_util::client\b"):
            self.hit("network", m.start(), FIX["http"])

    def rule_agent_cli(self) -> None:
        pat = r"(?<![\w])Command::new\s*\(|(?<![\w.])(?:which::)?which(?:_in|_global)?\s*\("
        for m in self._calls(pat):
            a, b = self.arg_span(m.end() - 1)
            for s in self.lx.strings_in(a, b):
                base = re.split(r"[\\/]", s[2].strip())[-1].lower()
                base = re.sub(r"\.(exe|cmd|bat|ps1)$", "", base)
                if base in AGENT_CLIS:
                    self.hit("agent-cli", m.start(), "%s (%s)" % (FIX["agent-cli"], base))
                    break

    def rule_snapshot(self) -> None:
        for m in self._calls(r"(?<![\w])insta::|(?<![\w])assert_\w*snapshot!|(?<![\w])expect_file!|(?<![\w])expect_test::expect_file\b"):
            self.hit("snapshot", m.start(), FIX["snapshot"])
        for m in self._calls(r"(?<![\w.])(?:env::)?var(?:_os)?\s*\(|(?<![\w])(?:option_)?env!\s*\("):
            a, b = self.arg_span(m.end() - 1)
            if any(re.search(r"(?:^|_)BLESS$", s[2]) for s in self.lx.strings_in(a, b)):
                self.hit("snapshot", m.start(), FIX["snapshot"] + " (no bless switch)")
        for start, _end, value in self.lx.strings:
            if not self.in_scope(start):
                continue
            if re.search(r"(?:^|[/\\])(?:golden|snapshots)(?:[/\\]|$)|\.snap(?:\.new)?$", value):
                self.hit("snapshot", start, "%s (path %s)" % (FIX["snapshot"], value))

    def rule_cases(self) -> None:
        code = self.lx.code
        for m in self._calls(r"(?<![\w])proptest!\s*[\[({]"):
            a, b = self.arg_span(m.end() - 1)
            fns = [f for f in self.p.fns if a <= f.kw <= b]
            if fns and all(f.nightly for f in fns):
                continue
            cfg = next((x for x in self.p.attrs if x.inner and a <= x.start <= b and x.name == "proptest_config"), None)
            if cfg is None:
                problem = "no proptest_config, so 256 cases"
            else:
                inner = cfg.text[len("proptest_config") :].strip()
                problem = self.config_problem(inner[1:-1] if inner.startswith("(") else inner)
            if problem:
                self.hit("cases", m.start(), "%s (%s)" % (FIX["cases"], problem))
        for m in self._calls(r"(?<![\w])TestRunner::(new|new_with_rng|default|deterministic)\s*\("):
            if m.group(1) in ("default", "deterministic"):
                problem: Optional[str] = "default config, so 256 cases"
            else:
                a, b = self.arg_span(m.end() - 1)
                problem = self.config_problem(_first_arg(code[a:b]))
            if problem:
                self.hit("cases", m.start(), "%s (%s)" % (FIX["cases"], problem))
        for f in self.test_fns:
            if f.nightly:
                continue
            for a in f.attrs:
                if a.name in ("proptest", "test_strategy::proptest"):
                    inner = a.text[len(a.name) :].strip()
                    problem = self.config_problem(inner[1:-1] if inner.startswith("(") else "")
                    if problem:
                        self.hit("cases", a.start, "%s (%s)" % (FIX["cases"], problem))

    def config_problem(self, expr: str, depth: int = 0) -> Optional[str]:
        e = re.sub(r"\s+", "", expr)
        if re.search(r"(?<![\w])cases\(", e):
            return None
        m = re.search(r"with_cases\((\d[\d_]*)", e) or re.search(r"(?<![\w])cases[:=](\d[\d_]*)", e)
        if m:
            n = int(m.group(1).replace("_", ""))
            return "%d cases" % n if n > MAX_CASES else None
        if re.search(r"with_cases\(|(?<![\w])cases[:=]", e):
            return None
        ref = re.fullmatch(r"(?:[\w:]+::)?(\w+)(\(\))?", e)
        if ref and depth == 0 and not e.endswith("::default()"):
            found = self.definition(ref.group(1))
            if found is not None:
                return self.config_problem(found, depth + 1)
        return "default config, so 256 cases"

    def definition(self, name: str) -> Optional[str]:
        """The body of `fn name` or the initializer of `const/static NAME`."""
        code = self.lx.code
        for f in self.p.fns:
            if f.name == name and f.body:
                return code[f.body[0] : f.body[1]]
        m = re.search(r"\b(?:const|static)\s+%s\b[^=;]*=" % re.escape(name), code)
        if m:
            end = code.find(";", m.end())
            return code[m.end() : end if end >= 0 else len(code)]
        return None

    def rule_ignore(self) -> None:
        for a in self.p.attrs:
            if a.inner or not self.in_scope(a.start):
                continue
            t = a.text.replace(" ", "")
            if a.name == "ignore":
                if t == "ignore":
                    self.hit_attr(a, "no reason")
                elif not a.is_nightly_marker():
                    self.hit_attr(a, "reason %r" % (a.literals[0] if a.literals else t))
            elif (
                a.name == "cfg_attr"
                and re.search(r",ignore(?:[=,)]|$)", t)
                and not a.is_nightly_marker()
                and not t.startswith("cfg_attr(miri,")
            ):
                self.hit_attr(a, "conditional ignore")

    def hit_attr(self, a: Attr, what: str) -> None:
        fn = next((f for f in self.p.fns if a in f.attrs), None)
        self.hits.append(Hit("ignore-reason", self.rel, self.lx.line(a.start), fn.name if fn else "-", "%s (%s)" % (FIX["ignore-reason"], what), self.crate))


def _first_arg(arg: str) -> str:
    depth = 0
    for i, ch in enumerate(arg):
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        elif ch == "," and depth == 0:
            return arg[:i]
    return arg


def non_loopback(value: str) -> bool:
    """True if a literal names a host that is not loopback: 0.0.0.0, [::],
    another IP or a hostname. Format placeholders are not hosts."""
    s = value.strip()
    s = re.sub(r"^[a-zA-Z][a-zA-Z0-9+.-]*://", "", s)
    s = s.split("/")[0]
    if "@" in s:
        s = s.rsplit("@", 1)[1]
    if s.startswith("["):
        host = s[1 : s.find("]")] if "]" in s else s[1:]
    elif s.count(":") > 1:
        host = s
    else:
        host = s.rsplit(":", 1)[0] if ":" in s else s
    host = host.lower()
    if not host or host in ("localhost", "::1", "0:0:0:0:0:0:0:1"):
        return False
    if re.fullmatch(r"127(?:\.\d{1,3}){3}", host):
        return False
    if re.fullmatch(r"\d{1,3}(?:\.\d{1,3}){3}", host) or re.fullmatch(r"[0-9a-f:]*:[0-9a-f:]*", host):
        return True
    return re.fullmatch(r"[a-z0-9-]+(?:\.[a-z0-9-]+)*", host) is not None and not host.isdigit()


# --------------------------------------------------------------------------
# Driver


def crate_test_files(crate: Path) -> Dict[Path, bool]:
    """Every .rs file of the crate's tests/ and src/, mapped to whether the
    whole file is test code."""
    files: Dict[Path, bool] = {}
    for f in _walk_rs(crate / "tests", {"fixtures", "golden"}):
        files[f] = True
    src = crate / "src"
    for f in _walk_rs(src, set()):
        parts = f.relative_to(src).parts
        files[f] = f.name == "tests.rs" or "tests" in parts[:-1]
    return files


def snapshot_dirs(root: Path, crate: Path, crate_rel: str) -> List[Hit]:
    hits = []
    cands = [crate / "tests" / "golden", crate / "tests" / "snapshots"]
    for top in (crate / "src", crate / "tests"):
        if top.is_dir():
            for dirpath, dirnames, _ in os.walk(top):
                dirnames[:] = [d for d in dirnames if d not in PRUNE_DIRS]
                if Path(dirpath).name == "snapshots":
                    cands.append(Path(dirpath))
    seen = set()
    for d in cands:
        if d in seen or not d.is_dir():
            continue
        seen.add(d)
        rel = d.relative_to(root).as_posix()
        hits.append(Hit("snapshot", rel, 1, "-", "delete the snapshot dir %s and %s" % (rel, FIX["snapshot"]), crate_rel))
    return hits


def scan(root: Path) -> Tuple[List[Hit], List[Allow], List[str]]:
    """Every hit and honoured allow under ROOT, and the crate dirs scanned."""
    hits: List[Hit] = []
    allows: List[Allow] = []
    crates = find_crates(root)
    for crate in crates:
        crate_rel = crate.relative_to(root).as_posix()
        files = crate_test_files(crate)
        texts: Dict[Path, str] = {}
        parsed: Dict[Path, Parsed] = {}

        def parse(f: Path) -> Parsed:
            if f not in parsed:
                parsed[f] = Parsed(Lexed(texts[f]))
            return parsed[f]

        for f in files:
            texts[f] = read(f)
        # pull in files that #[cfg(test)] mod x; declarations name, and the
        # children of files that are wholly test code
        changed = True
        while changed:
            changed = False
            for f, whole in list(files.items()):
                if not whole and "test" not in texts[f]:
                    continue
                p = parse(f)
                decls = p.all_mod_decls() if whole else p.test_mods()[1]
                for name, path_attr in decls:
                    for cand in resolve_mod(f, name, path_attr):
                        cand = Path(os.path.normpath(str(cand)))
                        if cand in files and not files[cand]:
                            files[cand] = True
                            changed = True
        for f, whole in sorted(files.items()):
            if not whole and not re.search(r"cfg\s*\(\s*(?:all\s*\()?\s*test", texts[f]):
                continue
            fc = FileCheck(root, crate_rel, f, texts[f], whole)
            fc.run()
            hits.extend(fc.hits)
            allows.extend(fc.honoured)
        hits.extend(snapshot_dirs(root, crate, crate_rel))
    uniq: Dict[Tuple[str, int, str], Hit] = {}
    for h in hits:
        uniq.setdefault(h.key(), h)
    return sorted(uniq.values(), key=lambda h: h.key()), allows, [c.relative_to(root).as_posix() for c in crates]


def load_enforced(root: Path) -> Set[str]:
    path = root / ENFORCED_FILE
    if not path.is_file():
        return set()
    res = set()
    for line in read(path).splitlines():
        line = line.split("#", 1)[0].strip().rstrip("/")
        if line:
            res.add(line)
    return res


def is_enforced(crate: str, enforced: Set[str]) -> bool:
    return "*" in enforced or crate in enforced


def _escape(s: str) -> str:
    return s.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


def main(argv: List[str]) -> int:
    args = [a for a in argv if not a.startswith("--")]
    flags = {a for a in argv if a.startswith("--")}
    unknown = flags - {"--all"}
    if unknown or len(args) > 1:
        print("usage: check.py [ROOT] [--all]", file=sys.stderr)
        return 2
    root = Path(args[0]) if args else Path(__file__).resolve().parents[2]
    root = root.resolve()
    hits, allows, crates = scan(root)
    enforced = load_enforced(root)
    gha = bool(os.environ.get("GITHUB_ACTIONS"))
    failing = 0
    per_crate: Dict[str, int] = {}
    for h in hits:
        enf = is_enforced(h.crate, enforced)
        fails = not h.warn_only and (enf or "--all" in flags)
        failing += fails
        per_crate[h.crate] = per_crate.get(h.crate, 0) + 1
        if gha:
            level = "error" if enf and not h.warn_only else "warning"
            print("::%s file=%s,line=%d::%s" % (level, h.file, h.line, _escape(h.text())))
        else:
            print(h.text())
    for a in allows:
        print("test-rules: allowed %s %s:%d: %s" % (a.rule, a.file, a.line, a.reason))
    for crate in sorted(per_crate):
        print("test-rules: %s: %d hit(s), %s" % (crate, per_crate[crate], "enforced" if is_enforced(crate, enforced) else "report only"))
    print(
        "test-rules: %d crate(s) scanned, %d hit(s), %d failing, %d allow(s) honoured"
        % (len(crates), len(hits), failing, len(allows))
    )
    return 1 if failing else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
