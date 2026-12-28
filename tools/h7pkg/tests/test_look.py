"""look: h7 plugin search and info as they are off a terminal, and with the
same facts on one."""

from __future__ import annotations

import io
import re
import unittest

from h7pkg import look
from h7up import ui

ANSI = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
SEARCH = [
    "agents 1.2.0  Lists the agents  [default]  [installed]",
    "voice 0.3.1  Talk to H7",
]
INFO = ["agents", "  version:     1.2.0", "  installed:   1.2.0 from default"]


class Tty(io.StringIO):
    encoding = "utf-8"

    def isatty(self) -> bool:
        return True


def rich(command: str, lines: list[str]) -> str:
    out = ui.Output(Tty(), caps=ui.Caps(True, True, True), animate=False)
    shown = []
    for line in look.render(command, lines, out):
        shown.append(line[0] if isinstance(line, tuple) else line)
    return ANSI.sub("", "\n".join(shown))


class LookTest(unittest.TestCase):
    def test_off_a_terminal_the_lines_are_as_they_are(self):
        for command, lines in (("search", SEARCH), ("info", INFO), ("list", ["error: no home"])):
            with self.subTest(command=command):
                stream = io.StringIO()
                look.show(command, lines, stream)
                self.assertEqual(stream.getvalue(), "".join(line + "\n" for line in lines))

    def test_search_on_a_terminal_keeps_every_fact(self):
        shown = rich("search", SEARCH)
        for fact in ("agents", "1.2.0", "Lists the agents", "default", "installed", "voice", "0.3.1", "Talk to H7"):
            with self.subTest(fact=fact):
                self.assertIn(fact, shown)
        self.assertNotIn("[installed]", shown)

    def test_info_on_a_terminal_keeps_every_fact(self):
        shown = rich("info", INFO)
        for fact in ("agents", "version:", "1.2.0", "installed:", "from default"):
            with self.subTest(fact=fact):
                self.assertIn(fact, shown)


if __name__ == "__main__":
    unittest.main()
