#!/usr/bin/env python3
"""`h7 dev`: run this checkout's H7 next to the real one, and reload it as
you edit. Python 3.9 or newer, standard library only.

    python devtools/dev/dev.py [--name N] [--no-tui] [--no-watch]
    python devtools/dev/dev.py stop | status | logs [-f] | restart [--now] [--name N]

What it does:

- **A home of its own:** ``~/.h7-dev`` (``~/.h7-dev-<name>`` with
  ``--name``). The first run copies ``config.toml`` and ``trusted.json``
  from your real home (read only; nothing else, and nothing is ever written
  there).
- **A build of its own:** ``cargo build -p h7-server -j 2`` into
  ``target/dev`` (into the dev home for a checkout inside the real home),
  one build at a time.
- **Its server** starts hidden (no console window) from a copy of the
  build in ``<home>/bin``, its output going to ``<home>/dev-server.out``,
  its pid to ``<home>/dev.json``.
- **The TUI** runs from the sources with ``bun --watch``: saving a TUI file
  restarts the window, back on its chat (noted in the dev home's
  ``dev-window.json``).
- **Watching** (unless ``--no-watch``):
  - a change under ``protocol/``, ``server/``, ``Cargo.toml`` or
    ``Cargo.lock`` rebuilds the server. A failed build keeps the old
    server. A good one replaces it, but only once no turn runs and no
    approval waits (it polls; ``dev.py stop`` then a new run forces it);
  - a change to a default plugin in ``plugins/`` is copied into the
    dev home's ``scripts/``, and the server reloads it by itself. An edited
    default asks for its permissions again, as any edited plugin does.
- What it does goes to ``<home>/dev.log`` (``dev.py logs -f``), not to the
  screen the TUI draws on.

Chat locks are not in H7 yet: do not send to a chat in the dev window
while the real H7 has it open.

``stop`` asks the dev server to stop, or stops the pid in ``dev.json`` if
that pid still runs the copy h7 dev started; it never stops anything by
name, and refuses a dev home that is, holds or lies in the real one.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Callable, Dict, Iterable, List, Optional, Tuple

ROOT = Path(__file__).resolve().parents[2]
EXE = ".exe" if os.name == "nt" else ""

#: What a change rebuilds the server for (the toolchain files are embedded).
SERVER_SOURCES = ("protocol", "server", "devtools/plugins/plugin-toolchain")
SERVER_FILES = ("Cargo.toml", "Cargo.lock", "devtools/plugins/plugin-toolchain.toml")

#: How often the watcher looks, and how long a change must settle.
POLL = 1.0
SETTLE = 1.0
#: How often a rebuilt server waits for running turns to end.
IDLE_POLL = 2.0


def log_line(home: Path, text: str, echo: bool = False) -> None:
    """Appends to ``<home>/dev.log``; with ``echo``, prints it too."""
    stamp = time.strftime("%H:%M:%S")
    line = f"{stamp} {text}"
    try:
        with open(home / "dev.log", "a", encoding="utf-8") as f:
            f.write(line + "\n")
    except OSError:
        pass
    if echo:
        print(f"h7 dev: {text}", flush=True)


# --- homes -----------------------------------------------------------------


def real_home(env: Dict[str, str], user_home: Path) -> Path:
    """The H7 home a plain ``h7`` uses: ``H7_HOME``, else ``~/.h7``."""
    given = env.get("H7_HOME", "")
    return Path(given) if given else user_home / ".h7"


def dev_home(user_home: Path, name: Optional[str]) -> Path:
    return user_home / (f".h7-dev-{name}" if name else ".h7-dev")


#: Copied from the real home on the first run, and nothing else.
COPIED = ("config.toml", "trusted.json")


def folded(path: Path) -> str:
    """``path`` with links resolved, compared as the file system does:
    without case on Windows and macOS."""
    text = os.path.normcase(os.path.realpath(path))
    return text.lower() if sys.platform == "darwin" else text


def inside(path: Path, folder: Path) -> bool:
    """Whether ``path`` is ``folder`` or under it, links resolved."""
    a, b = folded(path), folded(folder)
    return a == b or a.startswith(b.rstrip("\\/") + os.sep)


#: What h7 dev writes in its home: none may be a link out of it.
OWN = ("bin", "target", "scripts", "dev.json", "dev.log", "dev-build.log", "dev-server.out",
       "config.toml", "trusted.json")


def guard(dev: Path, *real: Path) -> None:
    """Refuses a dev home that is, holds or lies in a real home (a link or
    junction to it included), or whose own files lead out of it: every
    command checks this first."""
    for home in real:
        if inside(dev, home) or inside(home, dev):
            raise SystemExit(f"h7 dev: the dev home {dev} would share your real H7 home ({home}); "
                             "use --name, or unset H7_HOME")
    for name in OWN:
        path = dev / name
        if os.path.islink(path) or (path.exists() and not inside(path, dev)):
            raise SystemExit(f"h7 dev: {path} leads out of the dev home; remove it")


def setup_home(dev: Path, real: Path) -> List[str]:
    """Makes the dev home; on its first run copies ``COPIED`` from ``real``.
    Returns what it copied. Never writes to ``real``."""
    guard(dev, real)
    first = not dev.exists()
    dev.mkdir(parents=True, exist_ok=True)
    copied = []
    if first:
        for name in COPIED:
            source = real / name
            if source.is_file():
                shutil.copyfile(source, dev / name)
                if os.name != "nt":
                    os.chmod(dev / name, 0o600)
                copied.append(name)
    return copied


def git_label(root: Path, run=subprocess.run) -> str:
    """``dev <branch>@<sha7>`` of the checkout at ``root``, as the dev
    window shows it; ``dev`` when git cannot say."""
    def git(*args: str) -> str:
        try:
            done = run(["git", "-C", str(root), *args], capture_output=True, text=True,
                       timeout=5, stdin=subprocess.DEVNULL,
                       creationflags=0x08000000 if os.name == "nt" else 0)
        except (OSError, subprocess.SubprocessError):
            return ""
        return done.stdout.strip() if done.returncode == 0 else ""
    branch, sha = git("rev-parse", "--abbrev-ref", "HEAD"), git("rev-parse", "--short=7", "HEAD")
    if not sha:
        return "dev"
    return f"dev {branch}@{sha}" if branch and branch != "HEAD" else f"dev {sha}"


def dev_env(env: Dict[str, str], home: Path, server: Path, label: str = "dev") -> Dict[str, str]:
    """The environment of the dev server and window."""
    out = dict(env)
    out["H7_HOME"] = str(home)
    out["H7_SERVER"] = str(server)
    out["H7_DEV"] = "1"
    out["H7_DEV_LABEL"] = label
    out.pop("H7_LOCK_DIR", None)
    return out


# --- the pipe to a server ----------------------------------------------------


def canonical(home: Path) -> str:
    """The home as the server names it (``transport::canonical_home``)."""
    text = os.path.realpath(home)
    if text.startswith("\\\\?\\UNC\\"):
        text = "\\\\" + text[len("\\\\?\\UNC\\"):]
    elif text.startswith("\\\\?\\"):
        text = text[len("\\\\?\\"):]
    return text


def endpoint(home: Path) -> str:
    """``transport::endpoint``: a named pipe on Windows, a socket elsewhere."""
    text = canonical(home)
    if os.name == "nt":
        digest = hashlib.sha256(text.lower().encode("utf-8")).hexdigest()
        return "\\\\.\\pipe\\h7-" + digest[:12]
    return os.path.join(text, "h7.sock")


def proof(key: str, nonce: str) -> str:
    return hashlib.sha256(f"h7-server-proof\n{key}\n{nonce}\n".encode("utf-8")).hexdigest()


class NoServer(Exception):
    """The server did not answer as it should."""


class NotListening(NoServer):
    """Nothing listens for the home: no server runs."""


def instance_of(home: Path) -> str:
    """One client instance per dev home, as the protocol asks of a client
    that reconnects."""
    return hashlib.sha256(("h7-dev\n" + canonical(home)).encode("utf-8")).hexdigest()[:32]


class Link:
    """One connection to a server, as a ``cli`` client named ``h7-dev``."""

    def __init__(self, home: Path, timeout: float = 10.0):
        self.home = home
        self.next_id = 1
        self.buffer = b""
        address = endpoint(home)
        try:
            if os.name == "nt":
                self.pipe = open(address, "r+b", buffering=0)
                self.sock = None
            else:
                self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                self.sock.settimeout(timeout)
                self.sock.connect(address)
                self.pipe = None
        except OSError as e:
            # No such pipe or socket, or a socket nobody listens on: no
            # server. A busy pipe or a refused permission is a server that
            # may be at work.
            if isinstance(e, (FileNotFoundError, ConnectionRefusedError)) or e.errno in (2, 111, 61):
                raise NotListening(str(e)) from e
            raise NoServer(str(e)) from e
        key = (Path(canonical(home)) / "server-key").read_text(encoding="utf-8").strip()
        nonce = os.urandom(16).hex()
        reply = self.exchange({
            "type": "hello", "protocol": 7, "min_protocol": 6, "client": "h7-dev",
            "version": "dev", "nonce": nonce,
            "declaration": {
                "kind": "cli", "name": "h7-dev", "version": "dev",
                "platform": {"os": sys.platform, "arch": "", "runtime": "python"},
                "caps": [], "instance": instance_of(home), "pid": os.getpid(),
            },
        })
        if reply.get("type") != "hello_ok":
            raise NoServer(f"the server refused the hello: {reply.get('message', reply)}")
        if reply.get("proof") != proof(key, nonce):
            raise NoServer("the server did not prove it is this home's")
        self.version = reply.get("server_version", "?")

    def close(self) -> None:
        for handle in (self.pipe, self.sock):
            if handle is not None:
                try:
                    handle.close()
                except OSError:
                    pass

    def __enter__(self) -> "Link":
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def _write(self, data: bytes) -> None:
        if self.pipe is not None:
            self.pipe.write(data)
        else:
            self.sock.sendall(data)

    def _read(self) -> bytes:
        if self.pipe is not None:
            return self.pipe.read(65536) or b""
        return self.sock.recv(65536)

    def _line(self) -> dict:
        while b"\n" not in self.buffer:
            chunk = self._read()
            if not chunk:
                raise NoServer("the server closed the connection")
            self.buffer += chunk
        line, self.buffer = self.buffer.split(b"\n", 1)
        return json.loads(line.decode("utf-8"))

    def exchange(self, message: dict) -> dict:
        """Sends ``message`` with the next id; the reply with that id."""
        message = dict(message, id=self.next_id)
        self.next_id += 1
        self._write((json.dumps(message) + "\n").encode("utf-8"))
        while True:
            reply = self._line()
            if reply.get("id") == message["id"]:
                return reply

    def request(self, kind: str) -> dict:
        reply = self.exchange({"type": kind})
        if reply.get("type") == "error":
            raise NoServer(f"{kind}: {reply.get('message')}")
        return reply.get("result") or {}


def timed(fn: Callable[[], object], timeout: float = 10.0) -> object:
    """``fn()`` in a thread, so a server that takes the connection and then
    hangs cannot hang this script (a Windows pipe read has no timeout).
    Raises ``NoServer`` when it takes longer than ``timeout``."""
    box: dict = {}

    def work() -> None:
        try:
            box["value"] = fn()
        except BaseException as e:  # handed to the caller
            box["error"] = e

    worker = threading.Thread(target=work, daemon=True)
    worker.start()
    worker.join(timeout)
    if worker.is_alive():
        raise NoServer(f"the server did not answer within {timeout:.0f} s")
    if "error" in box:
        raise box["error"]
    return box.get("value")


def ask(home: Path, kind: str, connect: Optional[Callable[[Path], "Link"]] = None,
        timeout: float = 10.0) -> dict:
    """One request to the dev server, on a connection of its own."""
    opener = connect or Link

    def go() -> dict:
        with opener(home) as link:
            return link.request(kind)

    return timed(go, timeout)  # type: ignore[return-value]


def turns(home: Path, connect: Optional[Callable[[Path], "Link"]] = None) -> Optional[int]:
    """Live turns on the dev server: 0 when none runs, None when it runs
    but does not say (then it may be busy)."""
    try:
        return live_turns(ask(home, "sessions.list", connect).get("sessions", []))
    except NotListening:
        return 0
    except (NoServer, OSError, ValueError):
        return None


def live_turns(sessions: Iterable[dict]) -> int:
    """Threads with a turn running or a question waiting."""
    return sum(1 for s in sessions if s.get("busy") or s.get("waiting"))


# --- processes --------------------------------------------------------------


def target_dir(root: Path, real: Path, home: Path) -> Path:
    """Where the dev build goes: ``<checkout>/target/dev``, or the dev
    home's ``target`` for a checkout in the real home (``install.py``'s
    own clone is ``~/.h7/src``), which h7 dev never writes to."""
    return home / "target" if inside(root, real) else root / "target" / "dev"


def server_exe(target: Path) -> Path:
    """The built server: ``<target>/debug``, or ``<target>/<triple>/debug``
    when cargo is told a target; the newest if both."""
    name = f"h7-server{EXE}"
    found = [p for p in [target / "debug" / name, *target.glob(f"*/debug/{name}")] if p.is_file()]
    if not found:
        return target / "debug" / name
    return max(found, key=lambda p: p.stat().st_mtime)


def image_of(pid: int) -> Optional[str]:
    """The executable a live process runs, or None if that cannot be told."""
    try:
        if os.name == "nt":
            import ctypes
            from ctypes import wintypes

            kernel = ctypes.windll.kernel32  # type: ignore[attr-defined]
            handle = kernel.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
            if not handle:
                return None
            try:
                size = wintypes.DWORD(32768)
                buffer = ctypes.create_unicode_buffer(size.value)
                if not kernel.QueryFullProcessImageNameW(handle, 0, buffer, ctypes.byref(size)):
                    return None
                return buffer.value
            finally:
                kernel.CloseHandle(handle)
        if os.path.exists(f"/proc/{pid}/exe"):
            return os.readlink(f"/proc/{pid}/exe")
        done = subprocess.run(["ps", "-o", "comm=", "-p", str(pid)], capture_output=True, text=True)
        return done.stdout.strip() or None
    except (OSError, ValueError):
        return None


def same_file(a: str, b: str) -> bool:
    return os.path.normcase(os.path.realpath(a)) == os.path.normcase(os.path.realpath(b))


def runs(pid: int, exe: str, home: Path) -> bool:
    """Whether ``pid`` is alive and runs ``exe``, a copy in this home's
    ``bin``: a pid the system gave to another program since, or a server of
    another home, is never stopped."""
    if not pid or not exe or not inside(Path(exe), home / "bin") or not pid_alive(pid):
        return False
    image = image_of(pid)
    return image is not None and same_file(image, exe)


#: Children this script started, by pid: their exit is reaped here, so a
#: server that stopped is not taken for a live one.
CHILDREN: Dict[int, "subprocess.Popen[bytes]"] = {}


def pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    if pid in CHILDREN:
        return CHILDREN[pid].poll() is None
    if os.name == "nt":
        import ctypes

        kernel = ctypes.windll.kernel32  # type: ignore[attr-defined]
        handle = kernel.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not handle:
            return False
        code = ctypes.c_ulong()
        kernel.GetExitCodeProcess(handle, ctypes.byref(code))
        kernel.CloseHandle(handle)
        return code.value == 259  # STILL_ACTIVE
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


def read_state(home: Path) -> dict:
    try:
        return json.loads((home / "dev.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}


def write_state(home: Path, state: dict) -> None:
    (home / "dev.json").write_text(json.dumps(state, indent=2) + "\n", encoding="utf-8")


def hidden() -> dict:
    """Popen options that open no console window and outlive this script."""
    if os.name == "nt":
        flags = 0x08000000 | 0x00000008 | 0x00000200  # NO_WINDOW, DETACHED, NEW_GROUP
        return {"creationflags": flags}
    return {"start_new_session": True}


def server_copy(home: Path, exe: Path) -> Path:
    """A copy of the build to run, in ``<home>/bin``: on Windows a running
    exe cannot be replaced, and the next build must replace it. Copies no
    process runs any more are removed."""
    folder = home / "bin"
    folder.mkdir(parents=True, exist_ok=True)
    for old in folder.glob(f"h7-server-*{EXE}"):
        try:
            old.unlink()
        except OSError:
            pass  # still running
    copy = folder / f"h7-server-{int(time.time() * 1000)}{EXE}"
    shutil.copy2(exe, copy)
    return copy


def start_server(home: Path, exe: Path, env: Dict[str, str], popen=subprocess.Popen) -> int:
    """Starts a copy of the dev server, hidden; its pid and exe go in
    ``dev.json``."""
    copy = server_copy(home, exe)
    out = open(home / "dev-server.out", "ab")
    try:
        child = popen([str(copy)], cwd=str(home), env=env, stdin=subprocess.DEVNULL,
                      stdout=out, stderr=subprocess.STDOUT, **hidden())
    finally:
        out.close()
    CHILDREN[child.pid] = child
    state = read_state(home)
    state.update({"server_pid": child.pid, "server": str(copy), "built": str(exe),
                  "started": time.time(), "stopped": False})
    write_state(home, state)
    return child.pid


def wait_up(home: Path, pid: int, deadline: float = 15.0,
            connect: Optional[Callable[[Path], "Link"]] = None) -> bool:
    """Waits until the new server answers; False if it exits or stays silent."""
    end = time.time() + deadline
    while time.time() < end:
        try:
            ask(home, "sessions.list", connect, timeout=5)
            # Ours, not another server that has this home (ours then
            # exits, having lost the home's lock).
            time.sleep(0.3)
            return pid_alive(pid)
        except (NoServer, OSError, ValueError):
            if not pid_alive(pid):
                return False
            time.sleep(0.2)
    return False


def server_tail(home: Path, lines: int = 15) -> str:
    try:
        text = (home / "dev-server.out").read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""
    return "\n".join(text.splitlines()[-lines:])


def kill_pid(pid: int) -> None:
    if os.name == "nt":
        subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"], capture_output=True,
                       creationflags=0x08000000)
    else:
        try:
            os.kill(pid, 15)
        except OSError:
            pass


def stop_server(home: Path, connect: Optional[Callable[[Path], "Link"]] = None, wait: float = 15.0,
                for_good: bool = False) -> str:
    """Stops the dev server: ``server.stop`` if it answers, else the pid in
    ``dev.json`` if that pid still runs the copy h7 dev started. Only in a
    home h7 dev made (it has ``dev.json``). ``for_good`` also tells a
    watcher waiting to restart it not to. What happened, in words."""
    if not (home / "dev.json").is_file():
        return f"no dev server was running ({home} has no dev.json)"
    state = read_state(home)
    pid = int(state.get("server_pid") or 0)
    exe = str(state.get("server") or "")
    if for_good:
        state["stopped"] = True
        write_state(home, state)
    try:
        ask(home, "server.stop", connect)
        asked = True
    except (NoServer, OSError, ValueError):
        asked = False
    if pid and asked:
        deadline = time.time() + wait
        while pid_alive(pid) and time.time() < deadline:
            time.sleep(0.1)
    if runs(pid, exe, home):
        kill_pid(pid)
        return f"stopped pid {pid}"
    return "stopped" if asked else "no dev server was running"


# --- the build --------------------------------------------------------------


def build_command(target: Path) -> List[str]:
    return ["cargo", "build", "--locked", "-p", "h7-server", "-j", "2", "--target-dir", str(target)]


class BuildLock:
    """One ``dev.py`` build at a time: ``<target>/.dev-build.lock`` holds
    the builder's pid; a lock whose pid is gone is taken over. The lock
    appears whole (a link to a file that already holds the pid)."""

    def __init__(self, target: Path):
        self.path = target / ".dev-build.lock"

    def __enter__(self) -> "BuildLock":
        self.path.parent.mkdir(parents=True, exist_ok=True)
        mine = self.path.with_name(f".dev-build.{os.getpid()}.tmp")
        mine.write_text(str(os.getpid()))
        try:
            for _ in range(2):
                try:
                    os.link(str(mine), str(self.path))
                    return self
                except FileExistsError:
                    try:
                        holder = int(self.path.read_text().strip() or 0)
                    except (OSError, ValueError):
                        holder = 0
                    if holder and pid_alive(holder):
                        raise SystemExit(f"h7 dev: another dev build runs (pid {holder})")
                    try:
                        self.path.unlink()
                    except FileNotFoundError:
                        pass
            raise SystemExit("h7 dev: cannot take the build lock")
        finally:
            mine.unlink()

    def __exit__(self, *_: object) -> None:
        try:
            self.path.unlink()
        except FileNotFoundError:
            pass


def build(root: Path, home: Path, target: Path, run=subprocess.run) -> bool:
    """Builds the dev server into ``target``; its output goes to
    ``<home>/dev-build.log``. True if it built."""
    with BuildLock(target):
        log = home / "dev-build.log"
        with open(log, "wb") as out:
            done = run(build_command(target), cwd=str(root), stdout=out, stderr=subprocess.STDOUT,
                       stdin=subprocess.DEVNULL)
    ok = done.returncode == 0
    if not ok:
        tail = log.read_text(encoding="utf-8", errors="replace").splitlines()[-15:]
        log_line(home, "the build failed; the old server goes on:\n  " + "\n  ".join(tail))
    return ok


# --- watching ---------------------------------------------------------------


def snapshot(paths: Iterable[Path]) -> Dict[str, Tuple[float, int]]:
    """Every file under ``paths`` (files or folders): its mtime and size.
    ``target`` and dot folders are left out."""
    seen: Dict[str, Tuple[float, int]] = {}
    for top in paths:
        if top.is_file():
            files: Iterable[Path] = [top]
        elif top.is_dir():
            files = (p for p in top.rglob("*")
                     if p.is_file() and not any(part == "target" or part.startswith(".")
                                                for part in p.relative_to(top).parts))
        else:
            continue
        for path in files:
            try:
                stat = path.stat()
            except OSError:
                continue
            seen[str(path)] = (stat.st_mtime, stat.st_size)
    return seen


def default_plugins(root: Path) -> List[str]:
    """The registry plugins whose ``plugin.toml`` says ``default = true``."""
    names = []
    registry = root / "plugins"
    for manifest in sorted(registry.glob("*/plugin.toml")):
        text = manifest.read_text(encoding="utf-8", errors="replace")
        if re.search(r"(?m)^\s*default\s*=\s*true\s*$", text):
            names.append(manifest.parent.name)
    return names


def sync_plugin(root: Path, home: Path, name: str) -> List[str]:
    """Copies plugin ``name``'s changed files from the registry into the dev
    home's ``scripts/<name>/``, only if that folder is there (the server
    seeded it). Removes nothing. The files it copied."""
    source = root / "plugins" / name
    target = home / "scripts" / name
    if not target.is_dir() or not source.is_dir():
        return []
    # A scripts folder linked somewhere else (the real home's) is not ours.
    if os.path.islink(home / "scripts") or os.path.islink(target) or not inside(target, home):
        raise SystemExit(f"h7 dev: {target} leads out of the dev home; not copying plugins there")
    copied = []
    for path in sorted(source.rglob("*")):
        if not path.is_file():
            continue
        rel = path.relative_to(source)
        dest = target / rel
        data = path.read_bytes()
        try:
            if dest.read_bytes() == data:
                continue
        except OSError:
            pass
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data)
        copied.append(str(rel).replace("\\", "/"))
    return copied


def changed_plugins(root: Path, before: dict, now: dict) -> List[str]:
    """The registry plugins with a file added, changed or removed between
    two snapshots."""
    registry = root / "plugins"
    names = set()
    for path in set(before) ^ set(now) | {p for p in now if p in before and before[p] != now[p]}:
        try:
            names.add(Path(path).relative_to(registry).parts[0])
        except (ValueError, IndexError):
            continue
    return sorted(names)


class Watcher:
    """Rebuilds and swaps the server, and copies plugin edits, until stopped."""

    def __init__(self, root: Path, home: Path, target: Path, env: Dict[str, str], echo: bool,
                 build_fn=build, start_fn=start_server, stop_fn=stop_server,
                 connect: Optional[Callable[[Path], "Link"]] = None, sleep=time.sleep):
        self.root, self.home, self.target, self.env, self.echo = root, home, target, env, echo
        self.build_fn, self.start_fn, self.stop_fn = build_fn, start_fn, stop_fn
        self.connect, self.sleep = connect, sleep
        self.stopped = threading.Event()
        self.swapping = threading.Lock()
        self.plugins = default_plugins(root)

    def say(self, text: str) -> None:
        log_line(self.home, text, self.echo)

    def server_paths(self) -> List[Path]:
        return [self.root / p for p in SERVER_SOURCES] + [self.root / f for f in SERVER_FILES]

    def plugin_paths(self) -> List[Path]:
        return [self.root / "plugins" / name for name in self.plugins]

    def swap(self) -> None:
        """After a good build: waits for no live turn, then restarts,
        unless ``h7 dev stop`` came meanwhile. One at a time: a swap that
        already waits starts the newest build anyway."""
        if not self.swapping.acquire(blocking=False):
            return
        try:
            self._swap()
        finally:
            self.swapping.release()

    def _swap(self) -> None:
        waited = False
        while not self.stopped.is_set():
            live = turns(self.home, self.connect)
            if live == 0:
                break
            if not waited:
                what = f"{live} running turn(s)" if live else "the server to answer"
                self.say(f"rebuilt; waiting for {what} before restarting")
                waited = True
            self.sleep(IDLE_POLL)
        if self.stopped.is_set():
            return
        if read_state(self.home).get("stopped"):
            self.say("rebuilt; not restarting: h7 dev stop asked for no server")
            return
        self.say("restarting the dev server: " + self.stop_fn(self.home))
        if read_state(self.home).get("stopped"):
            self.say("not starting it again: h7 dev stop asked for no server")
            return
        pid = self.start_fn(self.home, server_exe(self.target), self.env)
        self.say(f"the dev server runs again (pid {pid}); windows reconnect by themselves")

    def step(self, before_server: dict, before_plugins: dict) -> Tuple[dict, dict]:
        """One look: acts on what changed since ``before_*``; the new
        snapshots."""
        plugins_now = snapshot(self.plugin_paths())
        if plugins_now != before_plugins:
            # Only the plugins whose files changed: a copy in the dev home
            # that you edited there stays as it is otherwise.
            for name in changed_plugins(self.root, before_plugins, plugins_now):
                copied = sync_plugin(self.root, self.home, name)
                if copied:
                    self.say(f"plugin {name}: copied {', '.join(copied)}; the server reloads it")
        server_now = snapshot(self.server_paths())
        if server_now != before_server:
            # Let a burst of saves settle before building.
            self.sleep(SETTLE)
            settled = snapshot(self.server_paths())
            if settled != server_now:
                return before_server, plugins_now
            self.say("sources changed: building")
            if self.build_fn(self.root, self.home, self.target):
                self.swap()
            server_now = settled
        return server_now, plugins_now

    def sync_all(self) -> None:
        """Brings every seeded default up to the checkout (edits made while
        no watcher ran)."""
        for name in self.plugins:
            copied = sync_plugin(self.root, self.home, name)
            if copied:
                self.say(f"plugin {name}: copied {', '.join(copied)}; the server reloads it")

    def run(self) -> None:
        server = snapshot(self.server_paths())
        plugins = snapshot(self.plugin_paths())
        try:
            self.sync_all()
        except (OSError, SystemExit) as e:
            self.say(f"copying plugins: {e}")
        while not self.stopped.is_set():
            self.sleep(POLL)
            try:
                server, plugins = self.step(server, plugins)
            except SystemExit as e:  # a build lock held by another run
                self.say(str(e))
            except Exception as e:  # keep watching whatever one step did
                self.say(f"watching: {e}")


# --- commands ---------------------------------------------------------------


def look():
    """h7up's ``ui`` (packaging/h7up), the look of ``h7 update``; None when the
    checkout has none."""
    tools = str(ROOT / "packaging")
    if tools not in sys.path:
        sys.path.append(tools)
    try:
        from h7up import ui
    except ImportError:
        return None
    return ui


def status(home: Path, stream=None) -> int:
    """What runs in the dev home. Plain ``key  value`` lines off a terminal
    (and with NO_COLOR, TERM=dumb, CI, H7_PLAIN); on one, a check or a
    cross for the server and whether it answers."""
    stream = stream or sys.stdout
    state = read_state(home)
    pid = int(state.get("server_pid") or 0)
    alive = pid_alive(pid)
    server = str(state.get("server", "-"))
    try:
        sessions = ask(home, "sessions.list").get("sessions", [])
        answers, said = True, f"{len(sessions)} thread(s), {live_turns(sessions)} running"
    except (NoServer, OSError, ValueError) as e:
        answers, said = False, str(e)
    ui = look()
    out = ui.Output(stream) if ui else None
    if out is None or not out.rich:
        print(f"home     {home}", file=stream)
        print(f"server   {server}", file=stream)
        print(f"pid      {pid or '-'} ({'running' if alive else 'not running'})", file=stream)
        print(f"answers  {'yes; ' + said if answers else 'no (' + said + ')'}", file=stream)
        return 0

    def row(ok: bool, title: str, detail: str) -> None:
        mark = out.green(out.sym.ok) if ok else out.red(out.sym.fail)
        print(f"  {mark} {title.ljust(22)}  {out.grey(detail)}", file=stream)

    ui.header(out, "h7 dev status", str(home))
    row(alive, "h7-server running" if alive else "h7-server not running", f"pid {pid or '-'} \u00b7 {server}")
    row(answers, "It answers" if answers else "It does not answer", said.replace(", ", " \u00b7 ") if answers else said)
    print("", file=stream)
    return 0


def logs(home: Path, follow: bool) -> int:
    path = home / "dev.log"
    if not path.exists():
        print(f"h7 dev: no log yet at {path}")
        return 0
    with open(path, encoding="utf-8", errors="replace") as f:
        lines = f.readlines()
        sys.stdout.write("".join(lines[-40:]))
        while follow:
            line = f.readline()
            if line:
                sys.stdout.write(line)
                sys.stdout.flush()
            else:
                time.sleep(0.5)
    return 0


def find_bun(tui: Path) -> Optional[str]:
    """The TUI's own Bun (``npm ci`` puts it in node_modules), else one on
    the PATH."""
    for name in ("bun.exe", "bun.cmd", "bun") if os.name == "nt" else ("bun",):
        local = tui / "node_modules" / ".bin" / name
        if local.is_file():
            return str(local)
    return shutil.which("bun")


def tui_command(bun: str, watch: bool) -> List[str]:
    return [bun, "--watch", "src/main.tsx"] if watch else [bun, "src/main.tsx"]


def run(root: Path, home: Path, args: argparse.Namespace, env: Dict[str, str], real: Path) -> int:
    if not shutil.which("cargo"):
        raise SystemExit("h7 dev: cargo is not on the PATH")
    tui = root / "clients" / "tui"
    if not args.no_tui and not (tui / "node_modules").is_dir():
        if inside(root, real):
            raise SystemExit(f"h7 dev: {tui} has no node_modules, and h7 dev writes nothing in your "
                             "H7 home: run `npm ci` there yourself, or use --no-tui")
        npm = shutil.which("npm")
        if not npm:
            raise SystemExit("h7 dev: the TUI needs `npm ci` in clients/tui, and npm is not on the PATH; "
                             "or use --no-tui")
        subprocess.run([npm, "ci"], cwd=str(tui), check=True)
    bun = None if args.no_tui else find_bun(tui)
    if not args.no_tui and not bun:
        raise SystemExit("h7 dev: no Bun in clients/tui/node_modules or on the PATH; or use --no-tui")
    target = target_dir(root, real, home)
    log_line(home, f"building {root} into {target} (cargo, -j 2; output in {home / 'dev-build.log'})", True)
    built = build(root, home, target)
    exe = server_exe(target)
    if not built:
        print(f"h7 dev: the build failed; see {home / 'dev-build.log'}", file=sys.stderr)
        if not exe.exists():
            return 1
        log_line(home, "using the last good build", True)
    denv = dev_env(env, home, exe, git_label(root))
    watcher = Watcher(root, home, target, denv, echo=args.no_tui)
    live = turns(home)
    if live != 0:
        # One runs, and may be busy: it restarts only once idle, as after
        # a rebuild.
        if args.no_watch:
            raise SystemExit("h7 dev: a dev server runs and may have work going; "
                             f"`h7 dev stop{name_arg(args)}` first, or run without --no-watch")
        log_line(home, "a dev server already runs; it restarts on this build once no turn runs", True)
        threading.Thread(target=watcher.swap, daemon=True).start()
    else:
        if (home / "dev.json").is_file():
            stop_server(home)  # one that no longer answers
        pid = start_server(home, exe, denv)
        if not wait_up(home, pid):
            print(f"h7 dev: the dev server did not come up; its output:\n{server_tail(home)}", file=sys.stderr)
            return 1
        log_line(home, f"dev server started (pid {pid}, home {home})", True)

    # A window that finds no server starts the copy that last ran, not the
    # cargo output (which the next build must be free to replace).
    denv["H7_SERVER"] = str(read_state(home).get("server") or exe)
    if not args.no_watch:
        threading.Thread(target=watcher.run, daemon=True).start()
    try:
        if args.no_tui:
            if args.no_watch:
                return 0
            print("h7 dev: watching; Ctrl+C stops watching (the dev server keeps running)")
            while True:
                time.sleep(3600)
        assert bun is not None
        return subprocess.run(tui_command(bun, not args.no_watch), cwd=str(tui), env=denv).returncode
    except KeyboardInterrupt:
        return 0
    finally:
        watcher.stopped.set()
        print(f"h7 dev: the dev server keeps running; `h7 dev stop{name_arg(args)}` stops it")


def restart(home: Path, real: Path, env: Dict[str, str], now: bool,
            connect: Optional[Callable[[Path], "Link"]] = None, start_fn=start_server) -> int:
    """``h7 dev restart [--now]``: the dev server again, on the newest
    build, without building. Only when no turn runs, unless ``--now``."""
    if not (home / "dev.json").is_file():
        print(f"h7 dev: {home} is not a dev home yet; run h7 dev first", file=sys.stderr)
        return 1
    live = turns(home, connect)
    if live != 0 and not now:
        what = f"{live} turn(s) running" if live else "the dev server does not answer"
        print(f"h7 dev: {what}; `h7 dev restart --now` restarts it anyway", file=sys.stderr)
        return 1
    exe = server_exe(target_dir(ROOT, real, home))
    if not exe.is_file():
        print(f"h7 dev: no build at {exe}; run h7 dev first", file=sys.stderr)
        return 1
    print(f"h7 dev: {stop_server(home, connect)}")
    pid = start_fn(home, exe, dev_env(env, home, exe))
    print(f"h7 dev: the dev server runs again (pid {pid}); windows reconnect by themselves")
    return 0


def name_arg(args: argparse.Namespace) -> str:
    return f" --name {args.name}" if args.name else ""


def parse(argv: List[str]) -> argparse.Namespace:
    p = argparse.ArgumentParser(prog="h7 dev", description="Run this checkout's H7 in a dev home.")
    p.add_argument("command", nargs="?", default="run", choices=["run", "stop", "status", "logs", "restart"])
    p.add_argument("--name", help="a dev home of its own: ~/.h7-dev-NAME")
    p.add_argument("--no-tui", action="store_true", help="no window: build, start and watch")
    p.add_argument("--no-watch", action="store_true", help="build and start once")
    p.add_argument("-f", "--follow", action="store_true", help="logs: keep printing")
    p.add_argument("--now", action="store_true", help="restart: even with turns running")
    args = p.parse_args(argv)
    if args.name is not None and not re.fullmatch(r"[A-Za-z0-9._-]{1,40}", args.name):
        p.error("--name: letters, digits, '.', '_' and '-' only")
    return args


def main(argv: Optional[List[str]] = None) -> int:
    args = parse(sys.argv[1:] if argv is None else argv)
    env = dict(os.environ)
    user = Path.home()
    home = dev_home(user, args.name)
    real = real_home(env, user)
    guard(home, real, user / ".h7")
    if args.command == "stop":
        print(f"h7 dev: {stop_server(home, for_good=True)}")
        return 0
    if args.command == "status":
        return status(home)
    if args.command == "logs":
        return logs(home, args.follow)
    if args.command == "restart":
        return restart(home, real, env, args.now)
    copied = setup_home(home, real)
    if copied:
        print(f"h7 dev: a new dev home at {home}; copied {', '.join(copied)} from your H7 home")
    return run(ROOT, home, args, env, real)


if __name__ == "__main__":
    sys.exit(main())
