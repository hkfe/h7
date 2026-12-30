"""Versions and version requirements with Cargo's semantics.

This is a port of the Rust ``semver`` crate (1.0), which ``h7-manifest``
uses, so that the plugin installer and the server agree on what a range
such as ``^0.3`` or ``>=1.0, <2.0`` allows. Both are checked against the
same cases, ``devtools/qa/fixtures/semver.json``.

    >>> Req.parse("^0.3").matches(Version.parse("0.3.9"))
    True
    >>> Req.parse("^0.3").matches(Version.parse("0.4.0"))
    False

The rules, in short:

- A version is ``MAJOR.MINOR.PATCH``, then optionally ``-PRE`` and
  ``+BUILD``. Numbers have no leading zeros. Requirements ignore build
  metadata; versions sort by it last, as Rust's do (``precedence`` leaves
  it out).
- A requirement is ``*`` (any release), or comparators separated by
  commas, all of which must match: ``=``, ``>``, ``>=``, ``<``, ``<=``,
  ``~``, ``^``, or none (the same as ``^``). Minor and patch may be left
  out (``^1``, ``~1.2``) or be a wildcard (``1.*``, ``1.2.x``).
- A pre-release version (``1.2.3-alpha``) matches only when one
  comparator names the same ``MAJOR.MINOR.PATCH`` with a pre-release.

Standard library only; runs on Python 3.9.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import Optional

__all__ = ["SemverError", "Version", "Req", "Comparator", "parse_version", "parse_req"]

MAX_COMPARATORS = 32
U64_MAX = 2**64 - 1
WILDCARDS = "*xX"


class SemverError(ValueError):
    """A version or a requirement that does not parse."""


# ------------------------------------------------------------- pre-release


def _is_numeric(ident: str) -> bool:
    return ident != "" and all("0" <= c <= "9" for c in ident)


def _cmp_pre(a: str, b: str) -> int:
    """Compare two pre-release strings: -1, 0 or 1. An empty one (a
    release) is greater than any pre-release."""
    if a == b:
        return 0
    if a == "":
        return 1
    if b == "":
        return -1
    left = a.split(".")
    right = b.split(".")
    for i, lhs in enumerate(left):
        if i >= len(right):
            return 1
        rhs = right[i]
        ln, rn = _is_numeric(lhs), _is_numeric(rhs)
        if ln and rn:
            key_l, key_r = (len(lhs), lhs), (len(rhs), rhs)
        elif ln:
            return -1
        elif rn:
            return 1
        else:
            key_l, key_r = lhs, rhs
        if key_l != key_r:
            return -1 if key_l < key_r else 1
    return -1 if len(left) < len(right) else 0


def _cmp_build(a: str, b: str) -> int:
    """Compare build metadata as the Rust crate does: 0 < 00 < 1 < 01 < 2
    < 10, numbers before words, an empty one first."""
    if a == b:
        return 0
    left = a.split(".")
    right = b.split(".")
    for i, lhs in enumerate(left):
        if i >= len(right):
            return 1
        rhs = right[i]
        ln = all("0" <= c <= "9" for c in lhs)
        rn = all("0" <= c <= "9" for c in rhs)
        if ln and rn:
            lv, rv = lhs.lstrip("0"), rhs.lstrip("0")
            key_l, key_r = (len(lv), lv, len(lhs)), (len(rv), rv, len(rhs))
        elif ln:
            return -1
        elif rn:
            return 1
        else:
            key_l, key_r = lhs, rhs
        if key_l != key_r:
            return -1 if key_l < key_r else 1
    return 0 if len(left) == len(right) else -1


# ------------------------------------------------------------------ parser


class _Text:
    """A cursor over the text being parsed."""

    def __init__(self, text: str):
        self.text = text
        self.pos = 0

    def rest(self) -> str:
        return self.text[self.pos :]

    def peek(self) -> str:
        return self.text[self.pos] if self.pos < len(self.text) else ""

    def eat(self, prefix: str) -> bool:
        if self.text.startswith(prefix, self.pos):
            self.pos += len(prefix)
            return True
        return False

    def skip_spaces(self) -> None:
        while self.peek() == " ":
            self.pos += 1

    def wildcard(self) -> Optional[str]:
        ch = self.peek()
        if ch and ch in WILDCARDS:
            self.pos += 1
            return ch
        return None


def _number(t: _Text, where: str) -> int:
    start = t.pos
    value = 0
    while True:
        ch = t.peek()
        if not ("0" <= ch <= "9") or ch == "":
            break
        if value == 0 and t.pos > start:
            raise SemverError(f"invalid leading zero in {where} version number")
        value = value * 10 + (ord(ch) - 48)
        if value > U64_MAX:
            raise SemverError(f"value of {where} version number exceeds u64::MAX")
        t.pos += 1
    if t.pos == start:
        ch = t.peek()
        if ch:
            raise SemverError(f"unexpected character {ch!r} while parsing {where} version number")
        raise SemverError(f"unexpected end of input while parsing {where} version number")
    return value


def _identifier(t: _Text, where: str) -> str:
    """Dot-separated identifiers of ``[0-9A-Za-z-]``; may be empty when
    nothing identifier-like follows at all."""
    start = t.pos
    seg_start = t.pos
    seg_nondigit = False
    while True:
        ch = t.peek()
        if ch and (ch.isascii() and (ch.isalpha() or ch == "-")):
            seg_nondigit = True
            t.pos += 1
        elif ch and "0" <= ch <= "9":
            t.pos += 1
        else:
            seg_len = t.pos - seg_start
            if seg_len == 0:
                if t.pos == start and ch != ".":
                    return ""
                raise SemverError(f"empty identifier segment in {where}")
            if where == "pre-release" and seg_len > 1 and not seg_nondigit and t.text[seg_start] == "0":
                raise SemverError("invalid leading zero in pre-release identifier")
            if ch == ".":
                t.pos += 1
                seg_start = t.pos
                seg_nondigit = False
            else:
                return t.text[start : t.pos]


@dataclass(frozen=True)
class Version:
    major: int
    minor: int
    patch: int
    pre: str = ""
    build: str = ""

    @classmethod
    def parse(cls, text: str) -> "Version":
        if not isinstance(text, str) or text == "":
            raise SemverError("empty string, expected a semver version")
        t = _Text(text)
        major = _number(t, "major")
        if not t.eat("."):
            raise SemverError(_after(t, "major"))
        minor = _number(t, "minor")
        if not t.eat("."):
            raise SemverError(_after(t, "minor"))
        patch = _number(t, "patch")
        pre = build = ""
        if t.eat("-"):
            pre = _identifier(t, "pre-release")
            if pre == "":
                raise SemverError("empty identifier segment in pre-release")
        if t.eat("+"):
            build = _identifier(t, "build metadata")
            if build == "":
                raise SemverError("empty identifier segment in build metadata")
        if t.rest():
            raise SemverError(f"unexpected character {t.peek()!r} after version")
        return cls(major, minor, patch, pre, build)

    def precedence(self, other: "Version") -> int:
        """-1, 0 or 1, ignoring build metadata (semver's precedence)."""
        a = (self.major, self.minor, self.patch)
        b = (other.major, other.minor, other.patch)
        if a != b:
            return -1 if a < b else 1
        return _cmp_pre(self.pre, other.pre)

    def _key_cmp(self, other: "Version") -> int:
        return self.precedence(other) or _cmp_build(self.build, other.build)

    def __lt__(self, other: "Version") -> bool:
        return self._key_cmp(other) < 0

    def __le__(self, other: "Version") -> bool:
        return self._key_cmp(other) <= 0

    def __gt__(self, other: "Version") -> bool:
        return self._key_cmp(other) > 0

    def __ge__(self, other: "Version") -> bool:
        return self._key_cmp(other) >= 0

    def __str__(self) -> str:
        text = f"{self.major}.{self.minor}.{self.patch}"
        if self.pre:
            text += "-" + self.pre
        if self.build:
            text += "+" + self.build
        return text


def _after(t: _Text, where: str) -> str:
    ch = t.peek()
    if ch:
        return f"unexpected character {ch!r} after {where} version number"
    return f"unexpected end of input after {where} version number"


@dataclass(frozen=True)
class Comparator:
    op: str  # "=", ">", ">=", "<", "<=", "~", "^", "*" (a wildcard: 1.*)
    major: int
    minor: Optional[int] = None
    patch: Optional[int] = None
    pre: str = ""

    def matches(self, v: Version) -> bool:
        """This comparator alone, with the pre-release rule."""
        return self._matches(v) and (v.pre == "" or self._pre_compatible(v))

    def _pre_compatible(self, v: Version) -> bool:
        return self.major == v.major and self.minor == v.minor and self.patch == v.patch and self.pre != ""

    def _matches(self, v: Version) -> bool:
        op = self.op
        if op in ("=", "*"):
            return self._exact(v)
        if op == ">":
            return self._greater(v)
        if op == ">=":
            return self._exact(v) or self._greater(v)
        if op == "<":
            return self._less(v)
        if op == "<=":
            return self._exact(v) or self._less(v)
        if op == "~":
            return self._tilde(v)
        return self._caret(v)

    def _exact(self, v: Version) -> bool:
        if v.major != self.major:
            return False
        if self.minor is not None and v.minor != self.minor:
            return False
        if self.patch is not None and v.patch != self.patch:
            return False
        return v.pre == self.pre

    def _greater(self, v: Version) -> bool:
        if v.major != self.major:
            return v.major > self.major
        if self.minor is None:
            return False
        if v.minor != self.minor:
            return v.minor > self.minor
        if self.patch is None:
            return False
        if v.patch != self.patch:
            return v.patch > self.patch
        return _cmp_pre(v.pre, self.pre) > 0

    def _less(self, v: Version) -> bool:
        if v.major != self.major:
            return v.major < self.major
        if self.minor is None:
            return False
        if v.minor != self.minor:
            return v.minor < self.minor
        if self.patch is None:
            return False
        if v.patch != self.patch:
            return v.patch < self.patch
        return _cmp_pre(v.pre, self.pre) < 0

    def _tilde(self, v: Version) -> bool:
        if v.major != self.major:
            return False
        if self.minor is not None and v.minor != self.minor:
            return False
        if self.patch is not None and v.patch != self.patch:
            return v.patch > self.patch
        return _cmp_pre(v.pre, self.pre) >= 0

    def _caret(self, v: Version) -> bool:
        if v.major != self.major:
            return False
        if self.minor is None:
            return True
        if self.patch is None:
            return v.minor >= self.minor if self.major > 0 else v.minor == self.minor
        if self.major > 0:
            if v.minor != self.minor:
                return v.minor > self.minor
            if v.patch != self.patch:
                return v.patch > self.patch
        elif self.minor > 0:
            if v.minor != self.minor:
                return False
            if v.patch != self.patch:
                return v.patch > self.patch
        elif v.minor != self.minor or v.patch != self.patch:
            return False
        return _cmp_pre(v.pre, self.pre) >= 0

    def __str__(self) -> str:
        parts = [str(self.major)]
        if self.minor is not None:
            parts.append(str(self.minor))
        elif self.op == "*":
            parts.append("*")
        if self.patch is not None:
            parts.append(str(self.patch))
        elif self.op == "*" and self.minor is not None:
            parts.append("*")
        text = ".".join(parts)
        if self.pre:
            text += "-" + self.pre
        return text if self.op == "*" else self.op + text


_OPS = [">=", "<=", "=", ">", "<", "~", "^"]


def _comparator(t: _Text) -> Comparator:
    op = "^"
    default_op = True
    for candidate in _OPS:
        if t.eat(candidate):
            op = candidate
            default_op = False
            break
    t.skip_spaces()
    major = _number(t, "major")
    minor = patch = None
    pre = ""
    has_wildcard = False
    if t.eat("."):
        if t.wildcard():
            has_wildcard = True
            if default_op:
                op = "*"
        else:
            minor = _number(t, "minor")
    if t.eat("."):
        if t.wildcard():
            if default_op:
                op = "*"
        elif has_wildcard:
            raise SemverError("unexpected character after wildcard in version req")
        else:
            patch = _number(t, "patch")
    if patch is not None and t.eat("-"):
        pre = _identifier(t, "pre-release")
        if pre == "":
            raise SemverError("empty identifier segment in pre-release")
    if patch is not None and t.eat("+"):
        if _identifier(t, "build metadata") == "":
            raise SemverError("empty identifier segment in build metadata")
    t.skip_spaces()
    return Comparator(op, major, minor, patch, pre)


@dataclass(frozen=True)
class Req:
    comparators: tuple = ()
    text: str = field(default="*", compare=False)

    @classmethod
    def parse(cls, text: str) -> "Req":
        if not isinstance(text, str):
            raise SemverError(f"not a version requirement: {text!r}")
        t = _Text(text)
        t.skip_spaces()
        mark = t.pos
        if t.wildcard():
            t.skip_spaces()
            if t.rest() == "":
                return cls((), text)
            if t.peek() == ",":
                raise SemverError("wildcard req must be the only comparator in the version req")
            raise SemverError("unexpected character after wildcard in version req")
        t.pos = mark
        comparators = []
        while True:
            comparators.append(_comparator(t))
            if t.rest() == "":
                break
            if not t.eat(","):
                raise SemverError(f"expected comma after version, found {t.peek()!r}")
            t.skip_spaces()
            if len(comparators) == MAX_COMPARATORS:
                raise SemverError("excessive number of version comparators")
        return cls(tuple(comparators), text)

    def matches(self, v: Version) -> bool:
        if not all(c._matches(v) for c in self.comparators):
            return False
        if v.pre == "":
            return True
        return any(c._pre_compatible(v) for c in self.comparators)

    def __str__(self) -> str:
        return ", ".join(str(c) for c in self.comparators) if self.comparators else "*"


def parse_version(text: str) -> Version:
    return Version.parse(text)


def parse_req(text: str) -> Req:
    return Req.parse(text)
