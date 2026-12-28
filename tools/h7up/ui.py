"""How ``h7 update``, ``h7 update --rollback`` and ``install.py`` look.

Every command talks through a ``Say`` (``core.Say``): one call per line.
``Output`` is that ``Say`` for a terminal. It has two modes:

* plain: each line is printed as it is, one per line, nothing else. It is
  used when stdout is not a terminal (a pipe, a log, install.sh and
  install.ps1, which read these lines), when ``NO_COLOR`` is set, with
  ``TERM=dumb``, in CI, or when ``H7_PLAIN`` is set. The text is the same
  as before this module, so scripts that read it keep working.
* rich: colour, a spinner on the step that runs, a progress bar for a
  download, a check or a cross when a step ends, and a closing block.

A line says which part it plays with the helpers below (``step``,
``done``, ``check``, ``finish``, ``next_steps``, ``live``, ``failed``): each returns
a ``Line``, a ``str`` whose text is the plain line, so a plain ``Say``
such as ``print`` (and the tests) sees the same text as before. Lines
that are plain strings are shown as text; ``warning:``, ``error:`` and
``note:`` ones get their own look. ``header`` and ``progress`` show only
in rich mode.

Standard library only, Python 3.9+. On Windows, rich mode turns on the
console's virtual terminal processing (conhost, PowerShell); a console
that refuses it gets plain output. Ctrl+C and errors leave the cursor
visible: ``close`` (run by ``cli.main`` in a ``finally``) shows it again,
and so does an ``atexit`` hook.
"""

from __future__ import annotations

import atexit
import os
import shutil
import sys
import textwrap
import threading
import time
from typing import Callable, Optional, TextIO

WINDOWS = os.name == "nt"

#: H7's orange, #FF6A1F; 202 (#FF5F00) is the nearest of the 256 colours.
ORANGE_RGB = (0xFF, 0x6A, 0x1F)
ORANGE_256 = 202

#: How often the spinner moves (12.5 frames a second).
FRAME = 0.08

ESC = "\x1b["
HIDE_CURSOR = ESC + "?25l"
SHOW_CURSOR = ESC + "?25h"
CLEAR_LINE = "\r" + ESC + "2K"


class Line(str):
    """A line whose text is the plain output; ``kind`` and the fields say
    how rich mode shows it."""

    kind = "text"
    title = ""
    detail = ""
    done_title = ""
    parts: tuple = ()

    @classmethod
    def make(cls, text: str, kind: str, title: str = "", detail: str = "", done_title: str = "", parts=()) -> "Line":
        line = cls(text)
        line.kind, line.title, line.detail = kind, title, detail
        line.done_title, line.parts = done_title or title, tuple(parts)
        return line


def step(text: str, title: str, detail: str = "", done: str = "") -> Line:
    """A step starts: rich mode shows ``title`` with a spinner until the
    next step (or the end), then a check and ``done`` (default: title)."""
    return Line.make(text, "step", title, detail, done)


def done(text: str, title: str = "", detail: str = "") -> Line:
    """The running step ended well: its check shows ``title`` and
    ``detail`` when given. Without a running step, a line of its own."""
    return Line.make(text, "done", title, detail)


def check(text: str, title: str, detail: str = "") -> Line:
    """A step of its own that ended well (the running one ends first)."""
    return Line.make(text, "check", title, detail)


def failed(text: str, title: str, detail: str = "") -> Line:
    """The running step (or the command) did not end well."""
    return Line.make(text, "failed", title, detail)


def finish(text: str, title: str, detail: str = "") -> Line:
    """The command's result: a block with ``title`` in H7's orange."""
    return Line.make(text, "finish", title, detail)


def next_steps(text: str, parts) -> Line:
    """What to do next, last: ``parts`` are (before, command, after)
    triples, shown on one line with the commands in orange, then the time
    the command took."""
    return Line.make(text, "next", parts=parts)


def live(text: str) -> Line:
    """Output of a program a step runs (a build): rich mode shows the
    latest one next to the spinner instead of every line."""
    return Line.make(text, "live", detail=text.strip())


def header(say: Callable[[str], None], title: str, detail: str = "") -> None:
    """The command's first line, in rich mode only."""
    if isinstance(say, Output):
        say.header(title, detail)


def rich_only(say: Callable[[str], None], line: "Line") -> None:
    """Says ``line`` in rich mode only (plain output had no such line)."""
    if isinstance(say, Output) and say.rich:
        say(line)


def progress_of(say: Callable[[str], None]) -> Optional[Callable[[int, Optional[int]], None]]:
    """What a download tells how far it got (bytes, total or None); None
    when ``say`` shows no progress."""
    if isinstance(say, Output) and say.rich:
        return say.progress
    return None


# --- What the terminal can do -------------------------------------------------


class Caps:
    """What ``Output`` may use: ``rich`` (colour and animation),
    ``truecolor`` (24-bit colour, else 256), ``unicode`` (symbols outside
    the console fonts' common set)."""

    def __init__(self, rich: bool, truecolor: bool = False, unicode: bool = False):
        self.rich, self.truecolor, self.unicode = rich, truecolor, unicode

    def __repr__(self) -> str:
        return f"Caps(rich={self.rich}, truecolor={self.truecolor}, unicode={self.unicode})"


def _isatty(stream) -> bool:
    try:
        return bool(stream.isatty())
    except (AttributeError, ValueError, OSError):
        return False


def plain_reason(stream, env: dict) -> Optional[str]:
    """Why output to ``stream`` stays plain; None when it may be rich."""
    if env.get("H7_PLAIN"):
        return "H7_PLAIN"
    if env.get("NO_COLOR"):
        return "NO_COLOR"
    if env.get("TERM", "").lower() == "dumb":
        return "TERM=dumb"
    if env.get("CI") or env.get("GITHUB_ACTIONS"):
        return "CI"
    if not _isatty(stream):
        return "not a terminal"
    return None


def enable_vt(stream) -> bool:
    """Turns on ANSI escapes for a Windows console; True where they work."""
    if not WINDOWS:
        return True
    try:
        import ctypes
        import msvcrt

        kernel32 = ctypes.windll.kernel32  # type: ignore[attr-defined]
        handle = msvcrt.get_osfhandle(stream.fileno())
        mode = ctypes.c_uint32()
        if not kernel32.GetConsoleMode(handle, ctypes.byref(mode)):
            return False
        if mode.value & 0x0004:  # ENABLE_VIRTUAL_TERMINAL_PROCESSING
            return True
        return bool(kernel32.SetConsoleMode(handle, mode.value | 0x0004))
    except (AttributeError, ImportError, OSError, ValueError):
        return False


def capabilities(stream, env: dict, vt: Callable[[object], bool] = enable_vt) -> Caps:
    if plain_reason(stream, env) is not None or not vt(stream):
        return Caps(False)
    encoding = (getattr(stream, "encoding", None) or "").lower().replace("-", "").replace("_", "")
    modern = (
        not WINDOWS
        or bool(env.get("WT_SESSION"))
        or bool(env.get("TERM_PROGRAM"))
        or bool(env.get("TERM"))  # mintty (Git Bash), WSL-style terminals
    )
    unicode = modern and encoding.startswith("utf")
    truecolor = (
        WINDOWS  # a console that takes VT escapes takes 24-bit colour too
        or env.get("COLORTERM", "").lower() in ("truecolor", "24bit")
        or bool(env.get("WT_SESSION"))
        or env.get("TERM_PROGRAM", "") in ("vscode", "iTerm.app", "WezTerm", "ghostty")
    )
    return Caps(True, truecolor, unicode)


class Symbols:
    def __init__(self, unicode: bool):
        if unicode:
            self.ok, self.fail, self.spin = "\u2713", "\u2717", "\u280b\u2819\u2839\u2838\u283c\u2834\u2826\u2827\u2807\u280f"
            self.full, self.empty = "\u2501", "\u2500"
        else:
            # In the fonts of the classic Windows console (WGL4).
            self.ok, self.fail, self.spin = "\u221a", "\u00d7", "|/-\\"
            self.full, self.empty = "\u2588", "\u2591"
        self.warn, self.arrow, self.dot = "\u25b2", "\u2192", "\u00b7"


# --- Numbers --------------------------------------------------------------------


def size(n: float) -> str:
    """Bytes as people read them: 512 B, 3.4 kB, 41.2 MB."""
    for unit in ("B", "kB", "MB", "GB"):
        if n < 1000 or unit == "GB":
            return f"{n:.0f} {unit}" if unit == "B" else f"{n:.1f} {unit}"
        n /= 1000
    return f"{n:.1f} GB"  # unreachable


def duration(seconds: float) -> str:
    """0.4s, 12.4s, 2m 05s."""
    if seconds < 60:
        return f"{seconds:.1f}s"
    minutes, rest = divmod(int(round(seconds)), 60)
    return f"{minutes}m {rest:02d}s"


def transfer(done: int, total: Optional[int], elapsed: float) -> str:
    """What a download shows next to its bar: 18.4 / 41.2 MB · 6.1 MB/s · 4s left."""
    speed = done / elapsed if elapsed > 0 else 0.0
    parts = [f"{size(done)} / {size(total)}" if total else size(done)]
    if speed > 0:
        parts.append(f"{size(speed)}/s")
        if total and total > done:
            parts.append(f"{duration((total - done) / speed)} left")
    return " \u00b7 ".join(parts)


# --- Output ---------------------------------------------------------------------


class _Step:
    def __init__(self, line: Line, start: float):
        self.title, self.detail, self.done_title = line.title, line.detail, line.done_title
        self.start = start
        self.live = ""
        self.got = 0
        self.total: Optional[int] = None


class Output:
    """A ``Say`` that writes to a terminal (see the module's docstring).
    ``caps`` and ``clock`` are for tests; ``animate=False`` draws without
    the spinner's thread (a test calls ``tick``)."""

    TITLE_WIDTH = 22

    def __init__(
        self,
        stream: Optional[TextIO] = None,
        env: Optional[dict] = None,
        caps: Optional[Caps] = None,
        clock: Callable[[], float] = time.monotonic,
        animate: bool = True,
    ):
        self.stream = stream or sys.stdout
        self.caps = caps or capabilities(self.stream, dict(os.environ if env is None else env))
        self.rich = self.caps.rich
        self.sym = Symbols(self.caps.unicode)
        self.clock = clock
        self.started = clock()
        self.animate = animate and self.rich
        self.lock = threading.RLock()
        self.open: Optional[_Step] = None
        self.frame = 0
        self.cursor_hidden = False
        self.finished = False
        self.timed = False
        self.blank = True  # the last thing written was a blank line (or nothing)
        self.last_next = False
        self.stop = threading.Event()
        self.thread: Optional[threading.Thread] = None
        if self.rich:
            atexit.register(self._show_cursor)

    # The palette -----------------------------------------------------------

    def _sgr(self, code: str, text: str) -> str:
        return f"{ESC}{code}m{text}{ESC}0m" if text else ""

    def orange(self, text: str) -> str:
        r, g, b = ORANGE_RGB
        return self._sgr(f"38;2;{r};{g};{b}" if self.caps.truecolor else f"38;5;{ORANGE_256}", text)

    def bold(self, text: str) -> str:
        return self._sgr("1", text)

    def grey(self, text: str) -> str:
        # A grey, not "faint": the classic Windows console ignores faint.
        return self._sgr("38;2;138;138;138" if self.caps.truecolor else "38;5;245", text)

    def green(self, text: str) -> str:
        return self._sgr("32", text)

    def red(self, text: str) -> str:
        return self._sgr("31", text)

    def yellow(self, text: str) -> str:
        return self._sgr("33", text)

    # Writing -----------------------------------------------------------------

    def width(self) -> int:
        try:
            return max(40, shutil.get_terminal_size((80, 24)).columns)
        except (OSError, ValueError):
            return 80

    def _write(self, text: str) -> None:
        try:
            self.stream.write(text)
            self.stream.flush()
        except (OSError, ValueError):
            pass

    def _emit(self, text: str) -> None:
        """Writes whole lines above the running step's line."""
        if self.open is not None:
            self._write(CLEAR_LINE)
        self._write(text + "\n")
        self.blank = text.strip() == "" or text.endswith("\n")
        if self.open is not None:
            self._draw()

    def _gap(self) -> None:
        if not self.blank:
            self._emit("")

    def _wrapped(self, text: str, indent: int, style=None, first: str = "") -> str:
        """``text`` wrapped to the terminal, every line ``indent`` in;
        ``first`` takes the first line's indent (a symbol)."""
        pad = " " * indent
        lines = textwrap.wrap(
            text, max(20, self.width() - indent - 1), break_long_words=False, break_on_hyphens=False
        ) or [""]
        style = style or (lambda s: s)
        out = []
        for i, line in enumerate(lines):
            lead = first if (i == 0 and first) else pad
            out.append(lead + style(line))
        return "\n".join(out)

    def _fit(self, segments: list) -> str:
        """Joins (text, style) segments, cut to the terminal's width so the
        line never wraps (a wrapped line cannot be redrawn in place)."""
        room = self.width() - 1
        out = []
        for text, style in segments:
            if room <= 0:
                break
            if len(text) > room:
                text = text[: max(0, room - 1)] + "\u2026"
            room -= len(text)
            out.append(style(text) if style else text)
        return "".join(out)

    # The running step ---------------------------------------------------------

    def _draw(self) -> None:
        s = self.open
        if s is None:
            return
        spin = self.sym.spin[self.frame % len(self.sym.spin)]
        segments: list = [("  ", None), (spin, self.orange), (" ", None), (s.title, None)]
        if s.got or s.total:
            info = transfer(s.got, s.total, self.clock() - s.start)
            if s.total:
                # As wide as the line has room for, 10 to 30 cells.
                used = sum(len(text) for text, _ in segments) + 4 + len(info)
                cells = max(10, min(30, self.width() - 1 - used))
                full = min(cells, int(cells * s.got / s.total))
                segments += [
                    ("  ", None),
                    (self.sym.full * full, self.orange),
                    (self.sym.empty * (cells - full), self.grey),
                ]
            segments += [("  ", None), (info, self.grey)]
        elif s.live or s.detail:
            segments += [("  ", None), (s.live or s.detail, self.grey)]
        self._write(CLEAR_LINE + self._fit(segments))

    def _start(self, line: Line) -> None:
        self._end_open(ok=True)
        self.open = _Step(line, self.clock())
        if not self.cursor_hidden:
            self._write(HIDE_CURSOR)
            self.cursor_hidden = True
        self._draw()
        if self.animate and self.thread is None:
            self.thread = threading.Thread(target=self._spin, name="h7up-spinner", daemon=True)
            self.thread.start()

    def _spin(self) -> None:
        while not self.stop.wait(FRAME):
            with self.lock:
                if self.open is not None:
                    self.frame += 1
                    self._draw()

    def _end_open(self, ok: bool, title: str = "", detail: str = "") -> None:
        s = self.open
        if s is None:
            return
        self.open = None
        self._write(CLEAR_LINE)
        elapsed = self.clock() - s.start
        name = title or (s.done_title if ok else s.title)
        info = detail or s.detail
        if ok and s.total and not detail:
            info = f"{s.detail} \u00b7 {size(s.total)}" if s.detail else size(s.total)
        self._emit(self._check(ok, name, info, elapsed))

    def _check(self, ok: bool, title: str, detail: str = "", elapsed: float = 0.0) -> str:
        mark = self.green(self.sym.ok) if ok else self.red(self.sym.fail)
        text = title.ljust(self.TITLE_WIDTH) if detail else title
        line = f"  {mark} {text}"
        if detail:
            line += "  " + self.grey(detail)
        if elapsed >= 1.0:
            line += "  " + self.grey(duration(elapsed))
        return line

    def _show_cursor(self) -> None:
        if self.cursor_hidden:
            self._write(SHOW_CURSOR)
            self.cursor_hidden = False

    # The Say -----------------------------------------------------------------

    def __call__(self, line: str) -> None:
        if not self.rich:
            self._write(str(line) + "\n")
            return
        with self.lock:
            self._rich(line)

    def _rich(self, line: str) -> None:
        kind = getattr(line, "kind", "text")
        if kind == "step":
            assert isinstance(line, Line)
            self._start(line)
        elif kind == "done":
            assert isinstance(line, Line)
            if self.open is not None:
                self._end_open(True, line.title, line.detail)
            else:
                self._emit(self._check(True, line.title or str(line), line.detail))
        elif kind == "check":
            assert isinstance(line, Line)
            self._end_open(ok=True)
            self._emit(self._check(True, line.title, line.detail))
        elif kind == "failed":
            assert isinstance(line, Line)
            if self.open is not None:
                self._end_open(False)
            self._show_cursor()
            self._gap()
            self._emit(f"  {self.red(self.sym.fail)} {self.bold(line.title)}")
            if line.detail:
                self._emit(self._wrapped(line.detail, 4, self.grey))
        elif kind == "live":
            assert isinstance(line, Line)
            if self.open is not None:
                self.open.live = line.detail
                self._draw()
            else:
                self._emit(self._wrapped(line.detail, 4, self.grey))
        elif kind == "finish":
            assert isinstance(line, Line)
            self._end_open(ok=True)
            self._show_cursor()
            self._gap()
            self._emit("  " + self.bold(self.orange(line.title)))
            if line.detail:
                self._emit(self._wrapped(line.detail, 2, self.grey))
            self.finished = True
        elif kind == "next":
            assert isinstance(line, Line)
            self._end_open(ok=True)
            self._gap()
            dot = self.grey(f" {self.sym.dot} ")
            self._emit("  " + dot.join(f"{a}{self.orange(cmd)}{b}" for a, cmd, b in line.parts))
            self.last_next = True
            self._timing()
        else:
            self._text(str(line))

    def _text(self, text: str) -> None:
        lower = text.lower()
        if lower.startswith("warning: "):
            self._emit(self._wrapped(text[len("warning: ") :], 4, first=f"  {self.yellow(self.sym.warn)} "))
        elif lower.startswith("error: "):
            self._end_open(ok=False)
            self._show_cursor()
            self._gap()
            self._emit("  " + self.red(self.bold("Error")))
            self._emit(self._wrapped(text[len("error: ") :], 4))
        elif lower.startswith("note: "):
            self._emit(self._wrapped(text[len("note: ") :], 4, self.grey))
        elif text.startswith("  "):
            # Details of the line before (a URL, a thread an update waits for).
            self._emit(self._wrapped(text.strip(), 2 if self.finished else 6, self.grey))
        elif text.strip() == "":
            self._gap()
        elif self.finished:
            # After the result: paragraphs that line up with it.
            self._gap()
            self._emit(self._wrapped(text, 2))
        else:
            self._emit(self._wrapped(text, 4))

    def header(self, title: str, detail: str = "") -> None:
        if not self.rich:
            return
        with self.lock:
            line = "  " + self.bold(self.orange(title))
            if detail:
                line += self.grey(f"  {detail}")
            self._write("\n")
            self._emit(line)
            self._emit("")

    def progress(self, got: int, total: Optional[int]) -> None:
        """A download in the running step got ``got`` of ``total`` bytes."""
        if not self.rich:
            return
        with self.lock:
            if self.open is not None:
                self.open.got, self.open.total = got, total or None
                if not self.animate:
                    self._draw()

    def tick(self) -> None:
        """One frame of the spinner (tests; the thread does it otherwise)."""
        with self.lock:
            if self.open is not None:
                self.frame += 1
                self._draw()

    def settle(self) -> None:
        """Ends the running step before a question is asked."""
        if self.rich:
            with self.lock:
                self._end_open(ok=True)
                self._show_cursor()

    def _timing(self) -> None:
        if not self.timed:
            self.timed = True
            if not self.blank and not self.last_next:
                self._emit("")
            self._emit("  " + self.grey(f"Done in {duration(self.clock() - self.started)}"))
            self._emit("")

    def close(self, ok: bool = True) -> None:
        """The command is over: ends the running step (a cross when not
        ``ok``), shows the cursor, and the time it took after a result."""
        if not self.rich:
            return
        self.stop.set()
        with self.lock:
            self._end_open(ok=ok)
            if self.finished:
                self._timing()
            self._show_cursor()
        if self.thread is not None:
            self.thread.join(timeout=1.0)
