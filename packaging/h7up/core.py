"""The H7 home's install, and what runs outside Python.

The layout, in ``<H7_HOME or ~/.h7>``::

    versions/<version>-<shortsha>/   one build: h7, h7-server, h7pkg/, h7up/
    versions/<version>/              one release build (release mode)
    current                          the name of the version in use
    bin/                             what goes on the PATH
    install.json                     how H7 was installed (see ``State``)

``bin/`` points at the version named in ``current``. On Windows it holds
fixed launchers, ``h7.cmd`` and ``h7-server.cmd`` for cmd.exe and
PowerShell, and ``h7`` and ``h7-server`` (sh) for Git Bash, that read
``current`` and run that version's exe: the exes stay in their version
folder, so ``h7`` still finds ``h7-server`` and ``h7pkg`` next to itself,
nothing in ``bin/`` is ever locked by a running H7, and switching versions
is one write of ``current``. Elsewhere ``bin/`` holds symlinks into the
version folder (``h7``, ``h7-server``, ``h7pkg``, ``h7up``), so the
siblings are found whether or not the system resolves the link.

A home other than ``~/.h7`` is written into the launchers as ``H7_HOME``
(unless it is set already), so ``h7``, ``h7-server`` and ``h7 update``
use it; outside Windows ``h7`` and ``h7-server`` are then sh launchers
instead of symlinks.

Every outside program (git, the build, ``h7 stop``)
and every look at the server goes through ``System``, which the tests
replace. On Windows nothing is started with a console window of its own.
"""

from __future__ import annotations

import contextlib
import errno
import hashlib
import json
import os
import queue
import re
import shutil
import signal
import socket
import sys
import subprocess
import tempfile
import threading
import time
import uuid
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable, Iterator, Optional

from . import codes, ui

WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
STATE_VERSION = 1
#: Seconds to wait for the server to stop.
STOP_TIMEOUT = 30.0
#: Seconds a new build's ``h7-server`` has for each step of its self-test.
SELF_TEST_TIMEOUT = 30.0
#: What ``h7-server --self-test`` prints last when it passed.
SELF_TEST_OK = re.compile(r"h7-server (\S+): self-test ok")
#: A version as ``h7 --version`` and ``h7-server --version`` print it
#: (0.5.0, 0.5.0-rc.1, 0.5.0+testkit).
VERSION = re.compile(r"(\d+\.\d+\.\d+)([-+]\S*)?")
#: Seconds an update waits for another one in the same home to finish.
UPDATE_LOCK_TIMEOUT = 300.0
#: The exit code a self-tested ``h7-server`` that was stopped gets on Windows
#: (elsewhere it is killed by SIGKILL): any other code, it exited by itself.
KILLED = 0x48375354
#: The longest socket path the system takes, in bytes (``sun_path`` less its
#: closing NUL): 104 on macOS and the BSDs, 108 on Linux.
SOCKET_PATH_MAX = 107 if sys.platform.startswith("linux") else 103
#: What ``h7-server --self-test <dir>`` adds to ``<dir>`` for its socket:
#: ``/h7st-<pid>-<8 hex>/h7.sock``, with a pid of up to 10 digits.
SELF_TEST_SOCKET = len("/h7st-") + 10 + len("-") + 8 + len("/h7.sock")

Say = Callable[[str], None]


class Failure(Exception):
    """A clear reason to stop; the message is shown as is."""


def named(name: str) -> str:
    """The code ``name`` is short for in the generated table: ``update_io``
    for the ``update_io`` code. A name the table lacks is a bug here, so it
    fails on import."""
    for code in codes.CODES:
        if code.partition("/")[2] == name:
            return code
    raise KeyError(name)


class Codes:
    """The codes h7 update fails with (error codes spec 16)."""

    USAGE = named("update_usage")
    MANAGED = named("update_managed")
    FAILED = named("update_failed")
    IO = named("update_io")


def coded(message: str, code: str, step: bool = True) -> list[str]:
    """A failure as h7-server prints one: the message and its code, then
    the code's next step when ``step``."""
    lines = [f"{message}: {code}"]
    next_step = codes.CODES[code]["next"]
    if step and next_step:
        lines.append(f"  next:   {next_step}")
    return lines


def fail(say: Say, code: str, message: str, step: bool = True) -> int:
    """Says a failure with its code (``coded``) and returns the status the
    run exits with: the status of the code's class."""
    for line in coded(message, code, step):
        say(line)
    return codes.exit_status(code)


class ScratchError(Exception):
    """The self-test's temporary folder could not be used: no fault of the
    build, which is kept."""


def h7_home(env: dict[str, str]) -> Path:
    """``H7_HOME``, else ``~/.h7`` (as h7 and h7-server have it)."""
    set_ = env.get("H7_HOME")
    return Path(set_) if set_ else default_home()


def default_home() -> Path:
    """``~/.h7``: the home h7 and h7-server use when ``H7_HOME`` is unset."""
    return Path.home() / ".h7"


def is_default_home(path: Path) -> bool:
    same = lambda p: os.path.normcase(os.path.realpath(p))  # noqa: E731
    return same(path) == same(default_home())


def version_name(version: str, commit: str) -> str:
    return f"{version}-{commit[:7]}"


# --- Programs and the server -------------------------------------------------


def _no_window() -> int:
    return getattr(subprocess, "CREATE_NO_WINDOW", 0) if WINDOWS else 0


def _env_get(env: dict[str, str], key: str) -> str:
    """``env[key]``, its case ignored as Windows does; empty if unset."""
    for name, value in env.items():
        if name.upper() == key.upper():
            return value
    return ""


def find_program(name: str, env: dict[str, str], windows: bool = WINDOWS) -> str:
    """The program to start for ``name``. On Windows a bare name is looked
    up here, as an absolute path: CreateProcess would try the current
    folder first, so a ``git.exe`` or ``cmd.exe`` left in the folder
    ``h7 update`` runs from would run instead. ``cmd.exe`` is System32's;
    others are looked for in PATH's absolute folders only, with PATHEXT.
    Elsewhere, and for a path, ``name`` as is."""
    if not windows or os.path.dirname(name):
        return name
    if name.lower() == "cmd.exe":
        root = _env_get(env, "SystemRoot") or _env_get(dict(os.environ), "SystemRoot") or "C:\\Windows"
        return os.path.join(root, "System32", "cmd.exe")
    exts = [""]
    if not os.path.splitext(name)[1]:
        exts = [e for e in (_env_get(env, "PATHEXT") or ".COM;.EXE;.BAT;.CMD").split(";") if e]
    for folder in _env_get(env, "PATH").split(";"):
        folder = folder.strip().strip('"')
        if not folder or not os.path.isabs(folder):
            continue
        for ext in exts:
            candidate = os.path.join(folder, name + ext)
            if os.path.isfile(candidate):
                return candidate
    raise FileNotFoundError(2, f"{name} was not found on the PATH", name)


class System:
    """What lies outside Python. Tests subclass it."""

    def __init__(self, env: Optional[dict[str, str]] = None):
        self.env = dict(os.environ) if env is None else env

    def run(
        self,
        argv: list[str],
        cwd: Optional[Path] = None,
        timeout: Optional[float] = None,
        env: Optional[dict[str, str]] = None,
        scratch: Optional[Path] = None,
    ) -> subprocess.CompletedProcess:
        """Runs a program and returns its output (text, both streams).
        ``env`` replaces ``self.env`` for the program (not to find it).
        With a ``timeout`` it raises ``subprocess.TimeoutExpired`` once that
        is over, the program killed: its output then goes to files, not
        pipes, as a program it started that keeps a pipe open would hold
        ``subprocess.run`` until it exits (on Windows, with no limit).
        Those files are made in ``scratch`` (else the temp folder); it
        raises ``ScratchError`` when they cannot be. The program never
        outlives the call (not even an interrupted one)."""
        program = [find_program(argv[0], self.env), *argv[1:]]
        env = self.env if env is None else env
        if timeout is None:
            return subprocess.run(
                program,
                cwd=cwd,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
                errors="replace",
                creationflags=_no_window(),
            )
        with contextlib.ExitStack() as files:
            try:
                out = files.enter_context(tempfile.TemporaryFile(dir=scratch))
                err = files.enter_context(tempfile.TemporaryFile(dir=scratch))
            except OSError as e:
                where = scratch or tempfile.gettempdir()
                raise ScratchError(f"cannot write the output of {Path(argv[0]).name} in {where}: {e}") from e
            proc = subprocess.Popen(
                program,
                cwd=cwd,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=out,
                stderr=err,
                creationflags=_no_window(),
            )
            try:
                proc.wait(timeout)
            finally:
                # Over time, or interrupted (Ctrl+C reaches no windowless
                # child): it is stopped either way.
                if proc.poll() is None:
                    _kill(proc)
                    _reap(proc)
            text = []
            for f in (out, err):
                f.seek(0)
                text.append(f.read().decode("utf-8", "replace"))
            return subprocess.CompletedProcess(argv, proc.returncode, text[0], text[1])

    def stream(self, argv: list[str], cwd: Path, env: dict[str, str], say: Say) -> int:
        """Runs a program, passing each line of its output to ``say``."""
        with subprocess.Popen(
            [find_program(argv[0], env), *argv[1:]],
            cwd=cwd,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=_no_window(),
        ) as proc:
            assert proc.stdout is not None
            for line in proc.stdout:
                say(line.rstrip("\r\n"))
            return proc.wait()

    def follow(self, argv: list[str], cwd: Path, say: Say) -> int:
        """Runs a program for as long as it takes, passing each line of its
        output to ``say``. Interrupted (Ctrl+C reaches no windowless
        child), the program is stopped too: it must not act later. Its
        output is read on another thread: on Windows a read that waits on
        a silent program would not see Ctrl+C until the next line."""
        with subprocess.Popen(
            [find_program(argv[0], self.env), *argv[1:]],
            cwd=cwd,
            env=self.env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=_no_window(),
        ) as proc:
            assert proc.stdout is not None
            lines: queue.Queue[Optional[str]] = queue.Queue()
            stdout = proc.stdout

            def read() -> None:
                try:
                    for line in stdout:
                        lines.put(line)
                except (OSError, ValueError):
                    pass
                finally:
                    lines.put(None)

            threading.Thread(target=read, daemon=True).start()
            try:
                while True:
                    try:
                        line = lines.get(timeout=FOLLOW_POLL)
                    except queue.Empty:
                        continue
                    if line is None:
                        return proc.wait()
                    say(line.rstrip("\r\n"))
            except BaseException:
                _kill(proc)
                _reap(proc)
                raise

    def tool(self, folder: Path, name: str) -> list[str]:
        """How to run ``h7`` or ``h7-server`` from a version folder."""
        return [str(folder / (name + EXE))]

    def build_command(self, clone: Optional[Path] = None) -> list[str]:
        """``devtools/scripts/build``, run in the clone; ``scripts/build`` in
        a clone from before 0.6.1, which has no ``devtools/scripts/``."""
        folder = "scripts"
        if clone is not None and (clone / "devtools" / "scripts").is_dir():
            folder = "devtools/scripts"
        if WINDOWS:
            return ["cmd.exe", "/d", "/c", folder.replace("/", "\\") + "\\build.cmd"]
        return ["bash", folder + "/build"]

    def server_state(self, home: Path) -> str:
        """``listening``; ``closing`` (no longer listening, but still holding
        ``<home>/server.lock``, as a server does until it exits); or
        ``gone``. An H7 0.6 server listens on endpoints of its own: while it
        holds its store's lock (``STORE_LOCK``) it is ``listening``, so
        ``h7 stop`` is run, and it is ``gone`` once it let go."""
        if not home.is_dir():
            return "gone"
        if listening(home) or lock_held(home / STORE_LOCK):
            return "listening"
        return "closing" if lock_held(home / "server.lock") else "gone"

    def listening(self, home: Path) -> bool:
        return listening(home)

    def scratch(self, home: Path) -> Path:
        """Makes a new temporary folder for a self-test: ``home`` (a new H7
        home) and ``claude`` (an empty Claude folder) in it, and a
        ``config.toml`` in that home naming a ``claude`` that does not
        exist. It is made in the temp folder (``/tmp`` on Unix: a socket
        path must be short, and a macOS ``TMPDIR`` is too long for one),
        else in ``home`` (the H7 home). Raises ``OSError`` when it can be
        made in neither, or when the self-test could not work in either:
        its socket would not fit (on Unix), or the folder takes no hard
        links (FAT, exFAT), which the server key needs. That is no fault of
        the build."""
        error: Optional[OSError] = None
        for where, prefix in ((None if WINDOWS else "/tmp", "h7up-"), (str(home), ".self-test-")):
            tmp = None
            try:
                tmp = Path(tempfile.mkdtemp(prefix=prefix, dir=where))
                if not socket_fits(tmp):
                    raise OSError(
                        f"{tmp} is too long a path for the self-test's socket "
                        f"(at most {SOCKET_PATH_MAX - SELF_TEST_SOCKET} bytes)"
                    )
                _check_hard_links(tmp)
                (tmp / "home").mkdir()
                (tmp / "claude").mkdir()
                # An older server lists Claude's chats and asks `claude
                # --help`: it gets an empty Claude folder and a claude
                # that is not there.
                missing = json.dumps(str(tmp / "no-claude" / ("claude" + EXE)), ensure_ascii=False)
                (tmp / "home" / "config.toml").write_text(f"claude = {missing}\n", encoding="utf-8")
                return tmp
            except (OSError, UnicodeError) as e:
                # A path UTF-8 cannot write (a Linux home in another
                # encoding) is no fault of the build either.
                error = e if isinstance(e, OSError) else OSError(errno.EINVAL, f"{tmp}: {e}")
                if tmp is not None:
                    shutil.rmtree(tmp, ignore_errors=True)
        assert error is not None
        raise error

    def scratch_env(self, tmp: Path) -> dict[str, str]:
        """The environment a build is tried in: ``H7_HOME`` and
        ``CLAUDE_CONFIG_DIR`` in ``tmp`` (see ``scratch``), never the
        user's, and no ``H7_TRACE_DIR`` (a server would write its trace
        there, outside ``tmp``)."""
        env = {k: v for k, v in self.env.items() if k.upper() != "H7_TRACE_DIR"}
        return {**env, "H7_HOME": str(tmp / "home"), "CLAUDE_CONFIG_DIR": str(tmp / "claude")}

    def self_test(self, server: list[str], timeout: float, tmp: Path) -> tuple[bool, str]:
        """Runs ``server --self-test <tmp>`` in ``scratch_env(tmp)``. It
        starts a server in a home of its own, made in ``tmp``, which must
        listen, stops it and prints ``self-test ok``. An older h7-server,
        which does not know ``--self-test``, serves ``tmp/home`` instead:
        it passes once it listens there and is still running when it is
        stopped. It neither runs ``claude`` nor lists the user's chats (see
        ``scratch``). The caller deletes ``tmp``, with whatever a server
        that was killed left in it. Returns whether it passed, and what it
        said or what went wrong. Raises ``ScratchError`` when ``tmp`` takes
        no file for its output (a full disk)."""
        home = tmp / "home"
        try:
            out = open(tmp / "out.txt", "w+b")
        except OSError as e:
            raise ScratchError(f"cannot write {tmp / 'out.txt'}: {e}") from e
        with out:
            proc = subprocess.Popen(
                [find_program(server[0], self.env), *server[1:], "--self-test", str(tmp)],
                env=self.scratch_env(tmp),
                stdin=subprocess.DEVNULL,
                stdout=out,
                stderr=subprocess.STDOUT,
                creationflags=_no_window(),
            )
            deadline = time.monotonic() + timeout
            listened = timed_out = killed = False
            try:
                while proc.poll() is None and not listened and not timed_out:
                    listened = self.listening(home)
                    timed_out = time.monotonic() >= deadline
                    if not (listened or timed_out):
                        time.sleep(0.1)
            finally:
                if proc.poll() is None:
                    _kill(proc)
                    # It may have exited by itself after poll(): then its
                    # own exit code is kept. One that does not go is no
                    # pass.
                    killed = _reap(proc) and proc.returncode == (KILLED if WINDOWS else -signal.SIGKILL)
            out.seek(0)
            said = out.read().decode("utf-8", "replace").strip()
        # It listened, and was still serving when it was stopped: one that
        # exited by itself (a crash) fails.
        if listened and killed:
            return True, "an h7-server without --self-test listened in a temporary home"
        last = said.splitlines()[-1].strip() if said else ""
        if proc.returncode == 0 and SELF_TEST_OK.fullmatch(last):
            return True, last
        if proc.returncode is None:
            return False, f"it could not be stopped (process {proc.pid})"
        if timed_out:
            return False, f"it did not listen within {timeout:g} seconds"
        return False, said or f"it exited with code {proc.returncode}"

    def sleep(self, seconds: float) -> None:
        time.sleep(seconds)

    def now(self) -> float:
        return time.monotonic()

    def registry(self) -> Optional["UserEnvironment"]:
        return WindowsUserEnvironment() if WINDOWS else None

    def platform(self) -> tuple[str, str]:
        """``platform.system()`` and ``platform.machine()``."""
        import platform

        return platform.system(), platform.machine()

    def unpacked(self) -> Optional[Path]:
        """The folder of the running h7 when it is a release archive's
        (h7 and h7-server side by side): ``H7_UPDATE_EXE``'s, which h7 sets
        to itself, else the one this h7up sits in."""
        exe = self.env.get("H7_UPDATE_EXE")
        options = [Path(exe).parent] if exe else []
        options.append(Path(__file__).resolve().parent.parent)
        for folder in options:
            if (folder / ("h7" + EXE)).is_file() and (folder / ("h7-server" + EXE)).is_file():
                return folder
        return None


def _kill(proc: subprocess.Popen) -> None:
    """Kills ``proc``; on Windows with the exit code ``KILLED``, which
    ``Popen.kill`` cannot give (it uses 1, which a crash gives too). One
    that has exited already keeps its own exit code."""
    if not WINDOWS:
        proc.kill()
        return
    import ctypes
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)  # type: ignore[attr-defined]
    kernel32.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
    kernel32.TerminateProcess.restype = wintypes.BOOL
    if kernel32.TerminateProcess(int(proc._handle), KILLED):  # type: ignore[attr-defined]
        return
    # Failed: Popen.kill tries again (and says nothing if it has exited).
    try:
        proc.kill()
    except OSError:
        pass


#: Seconds ``System.follow`` waits for a line before it looks for Ctrl+C.
FOLLOW_POLL = 0.2

#: Seconds a killed program has to exit.
REAP_TIMEOUT = 10.0


def _reap(proc: subprocess.Popen) -> bool:
    """Waits up to ``REAP_TIMEOUT`` seconds for a killed ``proc`` to exit;
    returns whether it did. Never waits longer: an update must not hang,
    and hold the update lock, on a program that will not go."""
    try:
        proc.wait(REAP_TIMEOUT)
        return True
    except subprocess.TimeoutExpired:
        return False


def _check_hard_links(folder: Path) -> None:
    """Raises ``OSError`` unless a hard link can be made in ``folder``: the
    server writes its key with one (``transport::server_key``)."""
    probe = folder / "link-probe"
    probe.write_bytes(b"")
    try:
        os.link(probe, folder / "link-probe-2")
    except OSError as e:
        raise OSError(e.errno, f"{folder} takes no hard links, which the server key needs ({e})") from e
    finally:
        probe.unlink()
    (folder / "link-probe-2").unlink()


def socket_fits(folder: Path, windows: bool = WINDOWS) -> bool:
    """Whether ``h7-server --self-test <folder>`` can bind its socket: on
    Unix its path must fit in ``sun_path``. A pipe's name on Windows does
    not depend on the folder."""
    if windows:
        return True
    return len(os.fsencode(os.path.realpath(folder))) + SELF_TEST_SOCKET <= SOCKET_PATH_MAX


def pipe_name(home: Path) -> str:
    """The server's pipe in ``\\\\.\\pipe\\``, as h7 and h7-server name it:
    ``h7-`` and 12 hex of the SHA-256 of the lowercased canonical home."""
    canonical = os.path.realpath(home)
    if canonical.startswith("\\\\?\\UNC\\"):
        canonical = "\\\\" + canonical[8:]
    elif canonical.startswith("\\\\?\\"):
        canonical = canonical[4:]
    return "h7-" + hashlib.sha256(canonical.lower().encode("utf-8")).hexdigest()[:12]


def listening(home: Path) -> bool:
    """Whether a server listens for this home: its named pipe is listed
    (not opened, which would take a connection), or its socket answers."""
    if WINDOWS:
        try:
            return pipe_name(home) in os.listdir("\\\\.\\pipe\\")
        except OSError:
            return False
    sock = Path(os.path.realpath(home)) / "h7.sock"
    if not sock.exists():
        return False
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)  # type: ignore[attr-defined]
    try:
        s.settimeout(1)
        s.connect(str(sock))
        return True
    except OSError:
        return False
    finally:
        s.close()


#: The lock an H7 0.6 server holds on its home from start to exit (its
#: store's log folder, h7_store ``lock_dir``).
STORE_LOCK = Path("store") / "logs" / "LOCK"


def lock_held(path: Path) -> bool:
    """Whether a process holds the server's lock file (h7-server locks it
    with ``File::lock``: ``LockFileEx`` on Windows, ``flock`` elsewhere).
    Takes and drops the lock at once if it is free."""
    try:
        f = open(path, "r+b")
    except FileNotFoundError:
        return False
    except PermissionError:
        return True
    with f:
        if WINDOWS:
            import msvcrt

            try:
                msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
            except OSError:
                return True
            f.seek(0)
            msvcrt.locking(f.fileno(), msvcrt.LK_UNLCK, 1)
            return False
        import fcntl

        try:
            fcntl.flock(f.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            return True
        fcntl.flock(f.fileno(), fcntl.LOCK_UN)
        return False


# --- The home ----------------------------------------------------------------


@dataclass
class State:
    """``install.json``. ``mode`` says where builds come from: ``source``
    (a git clone, built here: ``clone``, ``branch``) or ``release`` (the
    archives of GitHub Releases: ``channel``)."""

    mode: str = "source"
    clone: Optional[str] = None
    branch: Optional[str] = None
    commit: Optional[str] = None
    version: Optional[str] = None
    current: Optional[str] = None
    previous: list[str] = field(default_factory=list)
    #: The version in use was built with changes that are in no commit.
    dirty: bool = False
    #: Release mode: which releases it takes (``release.CHANNELS``).
    channel: Optional[str] = None
    extra: dict = field(default_factory=dict)

    @classmethod
    def from_json(cls, data: dict) -> "State":
        known = {"mode", "clone", "branch", "commit", "version", "current", "previous", "dirty", "channel", "state_version"}
        return cls(
            mode=data.get("mode", "source"),
            clone=data.get("clone"),
            branch=data.get("branch"),
            commit=data.get("commit"),
            version=data.get("version"),
            current=data.get("current"),
            previous=list(data.get("previous") or []),
            dirty=bool(data.get("dirty")),
            channel=data.get("channel"),
            extra={k: v for k, v in data.items() if k not in known},
        )

    def to_json(self) -> dict:
        return {
            **self.extra,
            "state_version": STATE_VERSION,
            "mode": self.mode,
            "clone": self.clone,
            "branch": self.branch,
            "commit": self.commit,
            "version": self.version,
            "current": self.current,
            "previous": self.previous,
            "dirty": self.dirty,
            **({"channel": self.channel} if self.channel else {}),
        }


@dataclass
class Build:
    """What a version folder holds, as ``<folder>/build.json`` records it."""

    version: str
    commit: str
    branch: Optional[str] = None
    #: Built with changes that are in no commit: a tag of its own, so the
    #: build is never mistaken for, or reused as, the commit's.
    dirty: Optional[str] = None

    @property
    def name(self) -> str:
        if not self.commit:
            # A release build: its version names it.
            return self.version
        name = version_name(self.version, self.commit)
        return f"{name}-dirty-{self.dirty}" if self.dirty else name


#: The launcher, ``bin/<exe minus .exe>.cmd``: runs ``{exe}`` of the version
#: named in ``..\\current``. The exe runs on the last line, which then exits
#: with its code (``call`` reads ``%errorlevel%`` after the exe ran):
#: cmd.exe reads a batch file line by line from where it was, so a launcher
#: rewritten (by ``h7 update``, which runs through it) while its exe runs
#: would otherwise go on with whatever the new file holds at that place.
SHIM = """@echo off
rem H7's launcher (written by install.py): runs {exe} of the version
rem named in ..\\current. Use h7 update to change it.
setlocal
{home}for /f "usebackq delims=" %%v in ("%~dp0..\\current") do "%~dp0..\\versions\\%%v\\{exe}" %* & call exit /b %%errorlevel%%
"""

#: The same for sh (Git Bash on Windows; elsewhere, a home other than
#: ``~/.h7``): runs ``{exe}`` of the version named in ``../current``.
SH_LAUNCHER = """#!/bin/sh
# H7's launcher (written by install.py): runs {exe} of the version
# named in ../current. Use h7 update to change it.
{home}bin=$(dirname "$0")
exec "$bin/../versions/$(cat "$bin/../current")/{exe}" "$@"
"""

#: What ``bin/`` holds outside Windows: links into the version folder.
LINKS = ("h7", "h7-server", "h7pkg", "h7up")


def _cmd_home(home: Optional[Path]) -> str:
    """The line of ``SHIM`` that sets ``H7_HOME``, if ``home`` is given."""
    if home is None:
        return ""
    return 'if not defined H7_HOME set "H7_HOME=' + str(home).replace("%", "%%") + '"\n'


def _sh_home(home: Optional[Path]) -> str:
    """The line of ``SH_LAUNCHER`` that sets ``H7_HOME``, if ``home`` is given."""
    if home is None:
        return ""
    quoted = "'" + str(home).replace("'", "'\\''") + "'"
    return f'if [ -z "${{H7_HOME:-}}" ]; then H7_HOME={quoted}; export H7_HOME; fi\n'


def _write_atomic(path: Path, text: str, mode: Optional[int] = None) -> None:
    tmp = path.with_name(f".{path.name}.{uuid.uuid4().hex[:8]}.tmp")
    with open(tmp, "w", encoding="utf-8", newline="") as f:
        f.write(text)
    if mode is not None:
        os.chmod(tmp, mode)
    for attempt in range(20):
        try:
            os.replace(tmp, path)
            return
        except PermissionError:
            # A launcher reading the file at this moment holds it briefly.
            if attempt == 19:
                tmp.unlink(missing_ok=True)
                raise
            time.sleep(0.05)


def _replace_folder(staged: Path, target: Path, sleep: Callable[[float], None] = time.sleep) -> None:
    """Renames a folder of freshly built programs into place. On Windows the
    rename fails while anything holds a file inside, as an antivirus or the
    search indexer does with a new exe for a moment: tried again for a few
    seconds."""
    delay = 0.05
    for attempt in range(12):
        try:
            os.replace(staged, target)
            return
        except PermissionError:
            if attempt == 11:
                raise
            sleep(delay)
            delay = min(delay * 2, 1.0)


class Home:
    def __init__(self, path: Path):
        self.path = path
        self.versions = path / "versions"
        self.bin = path / "bin"
        self.state_file = path / "install.json"
        self.pointer = path / "current"

    def load(self) -> Optional[State]:
        try:
            data = json.loads(self.state_file.read_text(encoding="utf-8"))
        except FileNotFoundError:
            return None
        except (OSError, ValueError) as e:
            raise Failure(f"cannot read {self.state_file}: {e}") from e
        return State.from_json(data)

    def save(self, state: State) -> None:
        self.path.mkdir(parents=True, exist_ok=True)
        _write_atomic(self.state_file, json.dumps(state.to_json(), indent=2) + "\n")

    def folder(self, name: str) -> Path:
        return self.versions / name

    def complete(self, name: str) -> bool:
        """A version folder appears whole (it is renamed in once built)."""
        folder = self.folder(name)
        return (folder / ("h7" + EXE)).is_file() and (folder / ("h7-server" + EXE)).is_file()

    def build_of(self, name: str) -> Optional[Build]:
        try:
            data = json.loads((self.folder(name) / "build.json").read_text(encoding="utf-8"))
            return Build(data["version"], data.get("commit") or "", data.get("branch"), data.get("dirty"))
        except (OSError, ValueError, KeyError):
            return None

    def staging(self) -> Path:
        """A new, empty folder to build into, next to the versions."""
        self.versions.mkdir(parents=True, exist_ok=True)
        folder = self.versions / f".staging-{uuid.uuid4().hex[:8]}"
        folder.mkdir()
        return folder

    @staticmethod
    def check_whole(staged: Path) -> None:
        """Raises ``Failure`` unless a finished build holds h7 and h7-server."""
        missing = [n + EXE for n in ("h7", "h7-server") if not (staged / (n + EXE)).is_file()]
        if missing:
            raise Failure(f"the build did not make {', '.join(missing)} in {staged}")

    def adopt(self, staged: Path, build: Build) -> str:
        """Moves a finished build into ``versions/<name>``. A folder there
        already is first moved aside, and put back when the new one cannot
        take its place (a file Windows holds): it is never left half
        deleted. When that is a version kept (in use, previous), use
        ``adopt_tested``."""
        self.check_whole(staged)
        (staged / "build.json").write_text(
            json.dumps(
                {"version": build.version, "commit": build.commit, "branch": build.branch, "dirty": build.dirty},
                indent=2,
            )
            + "\n",
            encoding="utf-8",
        )
        target = self.folder(build.name)
        aside = None
        if target.exists():
            aside = self.versions / f".discarded-{uuid.uuid4().hex[:8]}"
            try:
                _replace_folder(target, aside)
            except OSError as e:
                raise Failure(f"cannot move {target} aside to replace it: {e}. It was left as it was.") from e
        try:
            _replace_folder(staged, target)
        except OSError as e:
            if aside is None:
                raise
            try:
                _replace_folder(aside, target)
            except OSError as again:
                raise Failure(
                    f"cannot put the new {build.name} in {target} ({e}), nor the old one back "
                    f"({again}): the old one is in {aside}"
                ) from e
            raise Failure(f"cannot put the new {build.name} in {target}: {e}. The old one was put back.") from e
        if aside is not None:
            # What is left (a file Windows will not delete yet) goes with
            # the next prune.
            shutil.rmtree(aside, ignore_errors=True)
        return build.name

    def in_use(self) -> Optional[str]:
        try:
            name = self.pointer.read_text(encoding="utf-8").strip()
        except OSError:
            return None
        return name or None

    def link(self, name: str) -> None:
        """Points ``bin/`` (and ``current``) at ``versions/<name>``."""
        if not self.complete(name):
            raise Failure(f"{self.folder(name)} is not a complete H7 build")
        self.bin.mkdir(parents=True, exist_ok=True)
        _write_atomic(self.pointer, name)
        # A home h7 would not find by itself goes into the launchers.
        home = None if is_default_home(self.path) else self.path
        if WINDOWS:
            for exe in ("h7", "h7-server"):
                text = SHIM.format(exe=exe + ".exe", home=_cmd_home(home)).replace("\n", "\r\n")
                self._launcher(self.bin / f"{exe}.cmd", text)
                self._launcher(self.bin / exe, SH_LAUNCHER.format(exe=exe + ".exe", home=_sh_home(home)))
            return
        for link in LINKS:
            target = self.folder(name) / link
            if not target.exists():
                continue
            if home is not None and link in ("h7", "h7-server"):
                self._launcher(self.bin / link, SH_LAUNCHER.format(exe=link, home=_sh_home(home)))
                continue
            tmp = self.bin / f".{link}.{uuid.uuid4().hex[:8]}"
            os.symlink(os.path.relpath(target, self.bin), tmp)
            os.replace(tmp, self.bin / link)

    @staticmethod
    def _launcher(path: Path, text: str) -> None:
        """Writes a launcher unless it already says ``text``."""
        if path.is_symlink() or not path.is_file() or path.read_bytes() != text.encode("utf-8"):
            _write_atomic(path, text, 0o755)

    @contextlib.contextmanager
    def update_lock(self, say: Say, timeout: float = UPDATE_LOCK_TIMEOUT) -> Iterator[None]:
        """Holds ``<home>/update.lock`` while a version is built or
        downloaded, moved into ``versions/``, self-tested, switched to and
        the others deleted, so two updates in one home never do that at
        once: one could delete what the other is building, or the version
        it just put in use. Waits up to ``timeout`` seconds for another
        update. A thread that holds it already takes it again at once."""
        key = os.path.normcase(os.path.abspath(self.path))
        held = _held_locks()
        if key in held:
            yield
            return
        self.path.mkdir(parents=True, exist_ok=True)
        fd = os.open(self.path / "update.lock", os.O_RDWR | os.O_CREAT, 0o600)
        try:
            deadline = time.monotonic() + timeout
            waiting = False
            while not self._try_lock(fd):
                if time.monotonic() >= deadline:
                    raise Failure(
                        f"another h7 update in {self.path} did not finish within {timeout:g} seconds. "
                        "Nothing was switched; try again once it is done."
                    )
                if not waiting:
                    say(
                        ui.step(
                            f"waiting for another h7 update in {self.path} to finish",
                            "Waiting for another update",
                            str(self.path),
                            "Another update finished",
                        )
                    )
                    waiting = True
                time.sleep(0.2)
            held.add(key)
            try:
                yield
            finally:
                held.discard(key)
                _unlock(fd)
        finally:
            os.close(fd)

    def _try_lock(self, fd: int) -> bool:
        try:
            return _try_lock(fd)
        except OSError as e:
            raise Failure(f"cannot lock {self.path / 'update.lock'}: {e}. Nothing was switched.") from e

    def discard(self, name: str) -> None:
        """Deletes ``versions/<name>``. It is first moved out of the way
        (``prune`` deletes what is left of it): a file Windows will not
        delete yet (an antivirus scan) must not leave a part of it that
        would be taken for that version. One that cannot be moved is left
        whole."""
        folder = self.folder(name)
        gone = self.versions / f".discarded-{uuid.uuid4().hex[:8]}"
        try:
            os.rename(folder, gone)
        except OSError:
            return
        shutil.rmtree(gone, ignore_errors=True)

    def prune(self, keep: set[str]) -> list[str]:
        """Deletes every other version folder (and leftover staging
        folders); returns what could not be deleted."""
        left = []
        if not self.versions.is_dir():
            return left
        # By folder, not by name: where case is ignored (Windows, macOS),
        # 0.5.0-RC and 0.5.0-rc are one folder.
        kept = [self.folder(name) for name in keep]
        for folder in sorted(self.versions.iterdir()):
            if folder.name in keep or not folder.is_dir() or any(_same_folder(folder, k) for k in kept):
                continue
            try:
                shutil.rmtree(folder)
            except OSError as e:
                left.append(f"could not delete {folder}: {e}")
        return left


_HELD = threading.local()


def _held_locks() -> set[str]:
    """The homes whose update lock this thread holds."""
    if not hasattr(_HELD, "homes"):
        _HELD.homes = set()
    return _HELD.homes


def _try_lock(fd: int) -> bool:
    """Takes the lock on ``fd`` if it is free (``LockFileEx`` on its first
    byte on Windows, ``flock`` elsewhere: both held per open file, so also
    against another thread of this process). Raises ``OSError`` when the
    file cannot be locked at all."""
    try:
        if WINDOWS:
            import msvcrt

            os.lseek(fd, 0, os.SEEK_SET)
            msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError as e:
        if e.errno in _LOCK_BUSY:
            return False
        raise
    return True


#: What a lock another update holds fails with (``msvcrt.locking`` says
#: EACCES or EDEADLOCK, ``flock`` EWOULDBLOCK).
_LOCK_BUSY = {
    getattr(errno, name)
    for name in ("EACCES", "EAGAIN", "EWOULDBLOCK", "EDEADLK", "EDEADLOCK")
    if hasattr(errno, name)
}


def _unlock(fd: int) -> None:
    if WINDOWS:
        import msvcrt

        os.lseek(fd, 0, os.SEEK_SET)
        msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
        return
    import fcntl

    fcntl.flock(fd, fcntl.LOCK_UN)


# --- Stopping the server, switching ------------------------------------------


def stop_server(
    home: Home,
    system: System,
    say: Say,
    timeout: float = STOP_TIMEOUT,
    stopper: Optional[Path] = None,
    ready: Optional[str] = None,
) -> None:
    """Stops the H7 server with the installed ``h7 stop`` (or, when the home
    has none yet or its folder has no h7, the one in ``stopper``) and waits
    until it has exited. ``ready``: the version an update switches to;
    the server is stopped only once every thread is idle (see
    ``stop_when_idle``)."""
    name = home.in_use()
    folders = [f for f in (home.folder(name) if name else None, stopper) if f is not None]
    folder = next((f for f in folders if (f / ("h7" + EXE)).is_file()), None)
    state = system.server_state(home.path)
    if state == "gone":
        return
    if state == "listening" and ready is not None:
        if stop_when_idle(home, system, say, ready, folders):
            state = "stopped"
    if state == "listening":
        if folder is None:
            raise Failure(
                "h7-server is running, and the installed h7 that would stop it is missing. "
                "Stop it with `h7 stop` from the h7 that started it, then try again."
            )
        say(ui.step("stopping h7-server", "Stopping h7-server", done="Stopped h7-server"))
        done = system.run(system.tool(folder, "h7") + ["stop"])
        if done.returncode != 0:
            raise Failure(f"`h7 stop` failed: {(done.stderr or done.stdout).strip()}")
    deadline = system.now() + timeout
    while system.server_state(home.path) != "gone":
        if system.now() >= deadline:
            break
        system.sleep(0.2)
    else:
        return
    raise Failure(
        f"h7-server did not stop within {timeout:g} seconds. Close every H7 window "
        "(an open window starts the server again), run `h7 stop`, then try again."
    )


#: What an h7 from before ``stop --when-idle`` says to it: the whole line,
#: so a busy thread's title that holds these words is not taken for one.
OLD_H7_REFUSALS = ("h7: unknown argument: stop", "h7: unknown argument: --when-idle")

#: What an h7 says when it reaches no server on the home. An H7 0.6 h7
#: says it of a running 0.5 server (it speaks only 0.6): the h7 in use,
#: which started that server, is asked next.
NOT_RUNNING = "h7-server is not running"


def stop_when_idle(home: Home, system: System, say: Say, ready: str, folders: list[Path]) -> bool:
    """Runs ``h7 stop --when-idle --update <ready>``, of the build ``ready``
    first (it knows the option), else of ``folders``: it lists the threads
    that run a turn or wait for an answer, tells the windows ``ready`` is
    there, waits until none is left and stops the server. It waits as
    long as that takes (Ctrl+C stops it, the server left running). An h7
    that reaches no server while one still runs (an H7 0.6 h7 and a 0.5
    server) leaves it to the next. Returns False when no h7 there knows
    --when-idle (older ones) or reaches the server: the caller stops the
    server at once."""
    say(
        ui.step(
            "stopping h7-server once no thread runs a turn or waits for an answer",
            "Waiting for idle threads",
            "once every thread is idle",
            "Stopped h7-server",
        )
    )
    tried: list[Path] = []
    for folder in [home.folder(ready), *folders]:
        if not (folder / ("h7" + EXE)).is_file() or any(_same_folder(folder, t) for t in tried):
            continue
        tried.append(folder)
        said: list[str] = []

        def tell(line: str) -> None:
            said.append(line)
            # An older h7's refusal is not news: another one is tried.
            if line.strip() not in OLD_H7_REFUSALS and line.strip() != NOT_RUNNING:
                say(line)

        code = system.follow(system.tool(folder, "h7") + ["stop", "--when-idle", "--update", ready], home.path, tell)
        if code == 0:
            blind = any(line.strip() == NOT_RUNNING for line in said)
            if blind and system.server_state(home.path) == "listening":
                continue
            return True
        if any(line.strip() in OLD_H7_REFUSALS for line in said):
            continue
        why = next((line for line in reversed(said) if line.strip()), f"exit code {code}")
        raise Failure(f"waiting for every thread to be idle failed: {why}. Nothing was switched.")
    say(
        ui.done(
            "this h7 cannot wait for idle threads: the server stops now",
            "Did not wait for idle threads",
            "this h7 cannot; the server stops now",
        )
    )
    return False


def self_test(
    home: Home,
    state: State,
    name: str,
    system: System,
    say: Say,
    replacing: Optional[str] = None,
    folder: Optional[Path] = None,
) -> None:
    """Tries the build ``name`` before H7 switches to it: its ``h7-server
    --version`` and ``h7 --version`` (``h7 update --rollback`` needs that h7
    and the h7up next to it), then ``h7-server --self-test`` (see
    ``System.self_test``).
    A build that fails is deleted (unless it is the one in use or the
    previous one) and the switch refused: the server and ``bin/`` are left
    as they are. ``folder``: the build is tried there (a staging folder),
    not in ``versions/<name>``, and left to the caller when it fails."""
    where = folder or home.folder(name)
    server = system.tool(where, "h7-server")
    old = state.current or home.in_use() or replacing
    say(ui.step(f"self-testing {name}", f"Self-testing {name}", done=f"Self-tested {name}"))
    # Not the build's fault: it is kept, and tried again next time.
    try:
        tmp = system.scratch(home.path)
    except OSError as e:
        raise Failure(
            f"cannot make a folder to self-test {name} in: {e}. Nothing was switched: H7 stays on {old}."
        ) from e
    passed = False
    try:
        server_version, detail = _version_of(system, server, "h7-server", tmp)
        if detail is None:
            h7_version, detail = _version_of(system, system.tool(where, "h7"), "h7", tmp)
            # Built together, from one Cargo.toml version (a nightly's or
            # preview's name adds to it, which neither prints).
            if detail is None and _release_of(h7_version) != _release_of(server_version):
                detail = f"its h7 is {h7_version} and its h7-server {server_version}"
        if detail is None and not (where / "h7up" / "__main__.py").is_file():
            detail = f"it has no {Path('h7up', '__main__.py')}, which `h7 update` runs"
        if detail is None:
            passed, detail = system.self_test(server, SELF_TEST_TIMEOUT, tmp)
            said = SELF_TEST_OK.fullmatch(detail)
            if passed and said and _release_of(said.group(1)) != _release_of(server_version):
                passed = False
                detail = f"`h7-server --version` said {server_version}, and its self-test {said.group(1)}"
    except ScratchError as e:
        raise Failure(f"cannot self-test {name}: {e}. Nothing was switched: H7 stays on {old}.") from e
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    if passed:
        say(ui.done(f"self-test passed: {detail}", detail=detail))
        return
    # By folder, not by name: where case is ignored (Windows, macOS),
    # 0.5.0-RC and 0.5.0-rc are one folder.
    kept = [home.folder(v) for v in (old, home.in_use(), *state.previous) if v]
    if folder is None and not any(_same_folder(home.folder(name), k) for k in kept):
        home.discard(name)
    raise Failure(f"{name} failed its self-test ({detail}). Nothing was switched: H7 stays on {old}.")


def _version_of(system: System, program: list[str], what: str, tmp: Path) -> tuple[str, Optional[str]]:
    """Runs ``<what> --version`` of a build being self-tested, in the
    temporary home (one that does not know --version may start a server,
    which must not start in the user's home), its output written in
    ``tmp``. Returns the version it said (only ``<what> <version>``
    counts), and what went wrong instead (None when nothing did). Raises
    ``ScratchError`` when ``tmp`` takes no output."""
    try:
        done = system.run(
            program + ["--version"], timeout=SELF_TEST_TIMEOUT, env=system.scratch_env(tmp), scratch=tmp
        )
    except subprocess.TimeoutExpired:
        return "", f"`{what} --version` did not answer within {SELF_TEST_TIMEOUT:g} seconds"
    except OSError as e:
        return "", f"cannot run {what}: {e}"
    printed = (done.stdout or "").strip()
    words = printed.split(" ")
    if done.returncode == 0 and len(words) == 2 and words[0] == what and VERSION.fullmatch(words[1]):
        return words[1], None
    if done.returncode == 0:
        return "", f"`{what} --version` did not say its version: {printed or '(nothing)'}"
    said = (done.stderr or "").strip() or printed or f"exit code {done.returncode}"
    return "", f"`{what} --version` failed: {said}"


def _release_of(version: str) -> str:
    """The X.Y.Z of a version ``VERSION`` matches."""
    found = VERSION.fullmatch(version)
    return found.group(1) if found else version


def refresh(home: Home, state: State) -> None:
    """Sets what a switch writes into ``state`` (the version in use, the
    previous one, and what was built) from ``install.json`` as it is now,
    keeping the rest (how H7 is installed: what the caller set). Called
    under the update lock: another update may have switched since
    ``state`` was read. Raises ``Failure`` when another install has put H7
    there another way (from source, from a release) meanwhile."""
    saved = home.load()
    if saved is not None and saved.mode != state.mode:
        raise Failure(
            f"another install put H7 in {home.path} while this one waited ({home.state_file} now says "
            f"mode {saved.mode!r}, and this one installs mode {state.mode!r}). Nothing was changed."
        )
    if saved is not None:
        state.current, state.previous = saved.current, saved.previous
        state.version, state.commit, state.dirty = saved.version, saved.commit, saved.dirty


def replaces_in_use(home: Home, state: State, name: str) -> bool:
    """Whether ``versions/<name>`` is the folder of the version in use:
    the one ``current`` names, or ``install.json`` (they differ after a
    switch that stopped half way, and the server may run from either)."""
    in_use = {v for v in (home.in_use(), state.current) if v}
    return any(_same_folder(home.folder(name), home.folder(v)) for v in in_use)


def adopt_tested(
    home: Home,
    state: State,
    staged: Path,
    build: Build,
    system: System,
    say: Say,
    timeout: float = STOP_TIMEOUT,
    stopper: Optional[Path] = None,
    idle: bool = False,
) -> tuple[str, bool]:
    """Moves a finished build in ``staged`` into ``versions/<name>``
    (``Home.adopt``). When it replaces a folder there (the version in use,
    which a switch to it would not test, or one kept to roll back to), it
    is self-tested in ``staged`` first: one that fails never takes the
    place of a version kept. Over the version in use, the server, which
    may run from that folder, is then stopped (see ``stop_server``; the h7
    in ``staged`` stops it when that folder has none) before the folder is
    replaced: one that does not stop leaves it as it was. Returns its
    name, and whether it was self-tested and put in place (then pass it to
    ``switch`` as ``fresh``). ``idle``: the server is stopped once every
    thread is idle (see ``stop_when_idle``). Under the update lock."""
    in_use = replaces_in_use(home, state, build.name)
    if not in_use and not home.folder(build.name).exists():
        return home.adopt(staged, build), False
    home.check_whole(staged)
    self_test(home, state, build.name, system, say, folder=staged)
    if in_use:
        stop_server(home, system, say, timeout, stopper or staged, build.name if idle else None)
    return home.adopt(staged, build), True


def _same_folder(a: Path, b: Path) -> bool:
    """Whether ``a`` and ``b`` are one folder; when one is missing, whether
    their paths are equal."""
    try:
        return os.path.samefile(a, b)
    except OSError:
        return a == b


def switch(
    home: Home,
    state: State,
    name: str,
    system: System,
    say: Say,
    timeout: float = STOP_TIMEOUT,
    stopper: Optional[Path] = None,
    replacing: Optional[str] = None,
    fresh: bool = False,
    idle: bool = False,
) -> None:
    """Self-tests ``name`` when it replaces another version, then stops the
    server, points ``bin/`` at ``name``, keeps the version it replaces as the
    previous one and deletes the others. The version it replaces is the one
    ``install.json`` records (written last: a ``current`` that names
    another is a switch that stopped half way, and is done again), else
    the one ``current`` names, else ``replacing``: the version in use when
    the home records none (an unpacked archive H7 runs from).
    ``fresh``: the folder of ``name`` was just put in place, self-tested
    already (``adopt_tested``), so the server is stopped even when ``name``
    is the version in use. ``idle``: the server is stopped only once every
    thread is idle (see ``stop_when_idle``). It holds the home's update
    lock throughout."""
    with home.update_lock(say):
        _switch(home, state, name, system, say, timeout, stopper, replacing, fresh, idle)


def _switch(
    home: Home,
    state: State,
    name: str,
    system: System,
    say: Say,
    timeout: float,
    stopper: Optional[Path],
    replacing: Optional[str],
    fresh: bool,
    idle: bool = False,
) -> None:
    # Read again under the lock: another update may have switched since
    # ``state`` was read, and its previous version must not be lost.
    refresh(home, state)
    pointer = home.in_use()
    old = state.current or pointer or replacing
    if old and old != name and not fresh:
        try:
            self_test(home, state, name, system, say, replacing)
        except Failure:
            # After a switch that stopped half way, ``bin/`` goes back to
            # the version it says H7 stays on.
            if pointer is not None and pointer != old and home.complete(old):
                home.link(old)
            raise
    # The version in use already (another update switched to it while
    # this one waited): its server keeps running. Unless a switch away
    # from it stopped half way: then its server may be another's.
    stopped = old != name or fresh or (pointer is not None and pointer != name)
    if stopped:
        stop_server(home, system, say, timeout, stopper, name if idle else None)
    home.link(name)
    build = home.build_of(name)
    # The branch stays the one install.py recorded: h7 update follows it.
    if build:
        state.version, state.commit, state.dirty = build.version, build.commit, bool(build.dirty)
    if old and old != name and home.complete(old):
        state.previous = [old]
    else:
        state.previous = [p for p in state.previous if p != name and home.complete(p)][:1]
    state.current = name
    home.save(state)
    for line in home.prune({name, *state.previous}):
        say(f"warning: {line}")
    if not stopped:
        # Still the server of this version: no window restarted it.
        return
    system.sleep(1.0)
    if system.server_state(home.path) == "listening":
        say(
            "warning: h7-server is running again, started by an open H7 window of the old "
            "version. Close every H7 window and run `h7 stop`."
        )


# --- The user's PATH ---------------------------------------------------------


class UserEnvironment:
    """The user's environment variables (HKCU\\Environment on Windows)."""

    def get_path(self) -> tuple[Optional[str], int]:
        raise NotImplementedError

    def set_path(self, value: str, kind: int) -> None:
        raise NotImplementedError

    def get_system_path(self) -> Optional[str]:
        """The machine's Path, which Windows puts before the user's."""
        return None


class WindowsUserEnvironment(UserEnvironment):
    REG_EXPAND_SZ = 2

    def get_path(self) -> tuple[Optional[str], int]:
        import winreg

        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment") as key:
            try:
                value, kind = winreg.QueryValueEx(key, "Path")
            except FileNotFoundError:
                return None, winreg.REG_EXPAND_SZ
        return str(value), kind

    def get_system_path(self) -> Optional[str]:
        import winreg

        key_name = "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment"
        try:
            with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, key_name) as key:
                return str(winreg.QueryValueEx(key, "Path")[0])
        except OSError:
            return None

    def set_path(self, value: str, kind: int) -> None:
        import ctypes
        import winreg

        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment", 0, winreg.KEY_SET_VALUE) as key:
            winreg.SetValueEx(key, "Path", 0, kind, value)
        # Tell Explorer, so new terminals get the new PATH.
        result = ctypes.c_ulong(0)
        ctypes.windll.user32.SendMessageTimeoutW(  # type: ignore[attr-defined]
            0xFFFF, 0x001A, 0, "Environment", 0x0002, 5000, ctypes.byref(result)
        )


def _same_dir(a: str, b: Path) -> bool:
    a = os.path.expandvars(a.strip().strip('"')).rstrip("\\/")
    if not a:
        return False
    return os.path.normcase(os.path.normpath(a)) == os.path.normcase(os.path.normpath(str(b)))


def on_path(bin_dir: Path, path: Optional[str], sep: str = os.pathsep) -> bool:
    return any(_same_dir(p, bin_dir) for p in (path or "").split(sep))


def add_to_user_path(bin_dir: Path, registry: UserEnvironment) -> bool:
    """Appends ``bin_dir`` to the user's Path in the registry, keeping its
    type and every other entry (no 1024-character limit, unlike setx).
    Returns False when it was there already."""
    value, kind = registry.get_path()
    if on_path(bin_dir, value, ";"):
        return False
    parts = [p for p in (value or "").split(";") if p]
    registry.set_path(";".join(parts + [str(bin_dir)]), kind)
    return True


def new_terminal_path(registry: UserEnvironment) -> str:
    """The PATH a terminal started from now on gets: the machine's Path, then
    the user's, as Windows builds it from the registry for a new process.
    A program started before (VS Code, an app launcher, a terminal window
    left open) keeps the PATH it started with."""
    return ";".join(p for p in (registry.get_system_path(), registry.get_path()[0]) if p)


def first_on_path(name: str, path: Optional[str], windows: bool = WINDOWS, pathext: str = "") -> Optional[Path]:
    """The program a shell runs for ``name`` with this PATH: the first
    folder that has it (on Windows with each of PATHEXT's extensions)."""
    sep = ";" if windows else ":"
    exts = [e for e in (pathext or ".COM;.EXE;.BAT;.CMD").split(";") if e] if windows else [""]
    for folder in (path or "").split(sep):
        folder = os.path.expandvars(folder.strip().strip('"'))
        if not folder:
            continue
        for ext in exts:
            candidate = Path(folder) / (name + ext)
            if candidate.is_file():
                return candidate
    return None


def shell_line(bin_dir: Path) -> str:
    return f'export PATH="{bin_dir}:$PATH"'
