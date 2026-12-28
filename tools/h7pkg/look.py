"""How ``h7 plugin search`` and ``info`` (and the handler's errors) look on
a terminal, with h7up's ``ui`` (the look of ``h7 update``): names in H7's
orange, versions and details in grey, ``installed`` in green, errors as a
red ``Error`` block.

Plain text, unchanged, where ``ui`` says so (not a terminal, NO_COLOR,
TERM=dumb, CI, H7_PLAIN), and when h7up is not next to h7pkg (it always
is in a release archive and in tools/).
"""

from __future__ import annotations

import re
from typing import Optional, TextIO

try:
    from h7up import ui
except ImportError:  # pragma: no cover - h7up ships beside h7pkg
    ui = None  # type: ignore[assignment]

#: A ``search`` line: ``name version  description[  [default]][  [installed]]``.
SEARCH = re.compile(r"^(?P<name>\S+) (?P<version>\S+)  (?P<about>.*?)(?P<marks>(?:  \[(?:default|installed)\])*)$")
#: An ``info`` detail: ``  key:   value``.
FIELD = re.compile(r"^  (?P<key>[a-z0-9 ]+):(?P<pad> *)(?P<value>.*)$")


def output(stream: Optional[TextIO] = None):
    """A ``ui.Output`` for ``stream``; None when h7up is not there."""
    if ui is None:
        return None
    return ui.Output(stream)


def show(command: Optional[str], lines: list[str], stream: TextIO) -> None:
    """Writes ``lines`` (what ``cli.run`` returned for ``command``) to ``stream``."""
    out = output(stream)
    if out is None or not out.rich:
        for line in lines:
            print(line, file=stream)
        return
    for line in render(command, lines, out):
        if isinstance(line, tuple):
            out(line[0])  # through ui: errors, warnings, notes
        else:
            print(line, file=stream)
    out.close()


def render(command: Optional[str], lines: list[str], out) -> list:
    """The rich lines: a ``str`` is written as it is, a ``(text,)`` goes
    through ``ui.Output`` (errors, warnings, notes)."""
    shown: list = []
    if command == "search":
        found = [SEARCH.match(line) for line in lines]
        width = max((len(m.group("name")) for m in found if m), default=0)
        vwidth = max((len(m.group("version")) for m in found if m), default=0)
        for line, m in zip(lines, found):
            if not m:
                shown.append((line,))
                continue
            marks = []
            if "[installed]" in m.group("marks"):
                marks.append(out.green("installed"))
            if "[default]" in m.group("marks"):
                marks.append(out.grey("default"))
            tail = ("  " + out.grey(" \u00b7 ").join(marks)) if marks else ""
            shown.append(
                "  "
                + out.orange(m.group("name").ljust(width))
                + "  "
                + out.grey(m.group("version").ljust(vwidth))
                + "  "
                + m.group("about")
                + tail
            )
        return shown
    if command == "info" and lines and not lines[0].startswith("error: "):
        shown.append("  " + out.bold(out.orange(lines[0])))
        for line in lines[1:]:
            m = FIELD.match(line)
            if not m:
                shown.append((line,))
                continue
            key = (m.group("key") + ":").ljust(14)
            value = m.group("value")
            if m.group("key") == "installed" and not value.startswith("no"):
                value = out.green(value)
            shown.append("    " + out.grey(key) + value)
        return shown
    return [(line,) for line in lines]
