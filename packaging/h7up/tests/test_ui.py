"""ui.Output: plain output where the terminal is not one to draw on, the
same facts in rich mode, and the cursor always left visible."""

from __future__ import annotations

import io
import re
import unittest

from h7up import ui

ANSI = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")


class Tty(io.StringIO):
    encoding = "utf-8"

    def isatty(self) -> bool:
        return True


class Clock:
    def __init__(self):
        self.now = 100.0

    def __call__(self) -> float:
        return self.now


def update_lines() -> list:
    """What h7 update says, from the check to the end, as cli and core say it."""
    return [
        ui.step(
            "checking https://api.github.com/repos/hkfe/h7 for a newer build than 0.4.0 (stable channel)",
            "Checking for updates",
            "stable channel",
            "Checked for updates",
        ),
        ui.done("update found: 0.5.0", detail="0.4.0 \u2192 0.5.0"),
        ui.step("downloading h7-0.5.0-x86_64-pc-windows-msvc.zip", "Downloading", "h7-0.5.0-x86_64-pc-windows-msvc.zip", "Downloaded"),
        ui.check("checked its SHA-256 (e5cae8a33cd8...)", "Verified SHA-256", "e5cae8a33cd8"),
        ui.step("stopping h7-server", "Stopping h7-server", done="Stopped h7-server"),
        "warning: could not delete C:\\h7\\versions\\0.3.0",
        ui.finish(
            "updated H7 to 0.5.0, from 0.4.0: C:\\h7\\versions\\0.5.0",
            "H7 0.5.0 is ready",
            "0.4.0 \u2192 0.5.0 \u00b7 C:\\h7\\versions\\0.5.0",
        ),
        ui.next_steps(
            "Run h7 to start it. To go back: h7 update --rollback",
            [("Run ", "h7", " to start"), ("Undo: ", "h7 update --rollback", "")],
        ),
    ]


def rich(clock=None) -> tuple[Tty, ui.Output]:
    out = Tty()
    say = ui.Output(out, caps=ui.Caps(True, True, True), clock=clock or Clock(), animate=False)
    say.width = lambda: 200
    return out, say


class Detection(unittest.TestCase):
    def test_plain_where_nothing_should_be_drawn(self):
        cases = [
            ({}, io.StringIO(), "not a terminal"),
            ({"NO_COLOR": "1"}, Tty(), "NO_COLOR"),
            ({"TERM": "dumb"}, Tty(), "TERM=dumb"),
            ({"CI": "true"}, Tty(), "CI"),
            ({"GITHUB_ACTIONS": "true"}, Tty(), "CI"),
            ({"H7_PLAIN": "1"}, Tty(), "H7_PLAIN"),
        ]
        for env, stream, reason in cases:
            with self.subTest(env=env, reason=reason):
                self.assertEqual(ui.plain_reason(stream, env), reason)
                self.assertFalse(ui.capabilities(stream, env, vt=lambda s: True).rich)

    def test_rich_on_a_terminal(self):
        self.assertTrue(ui.capabilities(Tty(), {"TERM": "xterm-256color"}, vt=lambda s: True).rich)

    def test_plain_when_the_console_refuses_escapes(self):
        self.assertFalse(ui.capabilities(Tty(), {}, vt=lambda s: False).rich)


class Plain(unittest.TestCase):
    def test_every_line_is_printed_as_it_is(self):
        out = io.StringIO()
        say = ui.Output(out, env={})
        lines = update_lines()
        ui.header(say, "h7 update", "0.4.0")
        for line in lines:
            say(line)
            say.progress(10, 20)
        say.close()
        self.assertEqual(out.getvalue(), "".join(str(line) + "\n" for line in lines))

    def test_helpers_keep_the_text_for_a_plain_say(self):
        said: list[str] = []
        ui.header(said.append, "h7 update")
        for line in update_lines():
            said.append(line)
        self.assertEqual(said, [str(line) for line in update_lines()])
        self.assertIsNone(ui.progress_of(said.append))


class Rich(unittest.TestCase):
    def test_it_shows_the_facts_of_the_plain_lines(self):
        out, say = rich()
        ui.header(say, "h7 update", "0.4.0 \u00b7 stable channel")
        for line in update_lines():
            say(line)
        say.close()
        text = ANSI.sub("", out.getvalue())
        for fact in (
            "0.4.0 \u2192 0.5.0",
            "Downloaded",
            "h7-0.5.0-x86_64-pc-windows-msvc.zip",
            "e5cae8a33cd8",
            "Stopped h7-server",
            "C:\\h7\\versions\\0.3.0",
            "H7 0.5.0 is ready",
            "C:\\h7\\versions\\0.5.0",
            "h7 update --rollback",
            "Done in",
        ):
            with self.subTest(fact=fact):
                self.assertIn(fact, text)

    def test_a_download_shows_its_progress_and_size(self):
        clock = Clock()
        out, say = rich(clock)
        say(ui.step("downloading a.zip", "Downloading", "a.zip", "Downloaded"))
        clock.now += 2
        ui.progress_of(say)(20_000_000, 40_000_000)
        self.assertIn("20.0 MB / 40.0 MB \u00b7 10.0 MB/s \u00b7 2.0s left", ANSI.sub("", out.getvalue()))
        say(ui.check("checked", "Verified SHA-256", "abc"))
        say.close()
        self.assertIn("Downloaded", ANSI.sub("", out.getvalue()))
        self.assertIn("40.0 MB", ANSI.sub("", out.getvalue()))

    def test_the_cursor_is_visible_after_a_failure(self):
        for end in ("error", "interrupt", "close"):
            with self.subTest(end=end):
                out, say = rich()
                say(ui.step("downloading a.zip", "Downloading", "a.zip"))
                self.assertIn(ui.HIDE_CURSOR, out.getvalue())
                if end == "error":
                    say("error: a.zip answered HTTP 500")
                elif end == "interrupt":
                    say(ui.failed("stopped: nothing was switched", "Stopped", "nothing was switched"))
                say.close(ok=False)
                text = out.getvalue()
                self.assertTrue(text.rfind(ui.SHOW_CURSOR) > text.rfind(ui.HIDE_CURSOR))

    def test_lines_never_outgrow_the_terminal(self):
        out, say = rich()
        say.width = lambda: 40
        say(ui.step("x", "Downloading", "h7-0.5.0-x86_64-pc-windows-msvc.zip " * 3))
        drawn = ANSI.sub("", out.getvalue()).split("\r")[-1]
        self.assertLess(len(drawn), 40)


class Numbers(unittest.TestCase):
    def test_sizes_and_durations(self):
        cases = [
            (ui.size(512), "512 B"),
            (ui.size(3_400), "3.4 kB"),
            (ui.size(41_200_000), "41.2 MB"),
            (ui.duration(0.42), "0.4s"),
            (ui.duration(125), "2m 05s"),
            (ui.transfer(5_000_000, None, 1.0), "5.0 MB \u00b7 5.0 MB/s"),
        ]
        for got, want in cases:
            with self.subTest(want=want):
                self.assertEqual(got, want)


if __name__ == "__main__":
    unittest.main()
