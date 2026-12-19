#!/usr/bin/env python3
"""`h7 dev`: run this checkout's H7 next to the real one, and reload it as
you edit. Python 3.9 or newer, standard library only.

    python devtools/dev/dev.py [--name N] [--no-tui] [--no-watch]
    python devtools/dev/dev.py stop | status | logs [-f] [--name N]

What it does:

- **A home of its own:** ``~/.h7-dev`` (``~/.h7-dev-<name>`` with
  ``--name``). The first run copies ``config.toml`` and ``trusted.json``
  from your real home (read only; nothing else, and nothing is ever written
  there).
- **A build of its own:** ``cargo build -p h7-server -j 2`` into
  ``target/dev``, one build at a time.
- **Its server** starts hidden (no console window), its output going to
  ``<home>/dev-server.out``, its pid to ``<home>/dev.json``.
- **The TUI** runs from the sources with ``bun --watch``: saving a TUI file
  restarts the window.
- **Watching** (unless ``--no-watch``):
  - a change under ``protocol/``, ``server/``, ``Cargo.toml`` or
    ``Cargo.lock`` rebuilds the server. A failed build keeps the old
    server. A good one replaces it, but only once no turn runs and no
    approval waits (it polls; ``dev.py stop`` then a new run forces it);
  - a change to a default plugin in ``plugin-registry/`` is copied into the
    dev home's ``scripts/``, and the server reloads it by itself. An edited
    default asks for its permissions again, as any edited plugin does.
- What it does goes to ``<home>/dev.log`` (``dev.py logs -f``), not to the
  screen the TUI draws on.

Chat locks are not in H7 yet: do not send to a chat in the dev window
while the real H7 has it open.

``stop`` asks the dev server to stop, or stops the pid in ``dev.json``;
it never stops anything by name, and never the real H7.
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

#: What a change rebuilds the server for.
SERVER_SOURCES = ("protocol", "server")
SERVER_FILES = ("Cargo.toml", "Cargo.lock")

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


def setup_home(dev: Path, real: Path) -> List[str]:
    """Makes the dev home; on its first run copies ``COPIED`` from ``real``.
    Returns what it copied. Never writes to ``real``."""
    if dev.resolve() == real.resolve():
        raise SystemExit(f"h7 dev: the dev home would be your real home ({real}); use --name")
    first = not dev.exists()
    dev.mkdir(parents=True, exist_ok=True)
    copied = []
    if first:
        for name in COPIED:
            source = real / name
            if source.is_file():
                shutil.copyfile(source, dev / name)
                copied.append(name)
    return copied


def dev_env(env: Dict[str, str], home: Path, server: Path) -> Dict[str, str]:
    """The environment of the dev server and window."""
    out = dict(env)
    out["H7_HOME"] = str(home)
    out["H7_SERVER"] = str(server)
    out["H7_DEV"] = "1"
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
    """Nothing listens for the home."""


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
            raise NoServer(str(e)) from e
        key = (Path(canonical(home)) / "server-key").read_text(encoding="utf-8").strip()
        nonce = os.urandom(16).hex()
        reply = self.exchange({
            "type": "hello", "protocol": 7, "min_protocol": 6, "client": "h7-dev",
            "version": "dev", "nonce": nonce,
            "declaration": {
                "kind": "cli", "name": "h7-dev", "version": "dev",
                "platform": {"os": sys.platform, "arch": "", "runtime": "python"},
                "caps": [], "instance": os.urandom(16).hex(), "pid": os.getpid(),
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


def live_turns(sessions: Iterable[dict]) -> int:
    """Threads with a turn running or a question waiting."""
    return sum(1 for s in sessions if s.get("busy") or s.get("waiting"))


# --- processes --------------------------------------------------------------


def server_exe(root: Path) -> Path:
    return root / "target" / "dev" / "debug" / f"h7-server{EXE}"


def pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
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


def start_server(home: Path, exe: Path, env: Dict[str, str], popen=subprocess.Popen) -> int:
    """Starts the dev server, hidden; its pid, also kept in ``dev.json``."""
    out = open(home / "dev-server.out", "ab")
    try:
        child = popen([str(exe)], cwd=str(home), env=env, stdin=subprocess.DEVNULL,
                      stdout=out, stderr=subprocess.STDOUT, **hidden())
    finally:
        out.close()
    state = read_state(home)
    state.update({"server_pid": child.pid, "server": str(exe), "started": time.time()})
    write_state(home, state)
    return child.pid


def kill_pid(pid: int) -> None:
    if os.name == "nt":
        subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"], capture_output=True,
                       creationflags=0x08000000)
    else:
        try:
            os.kill(pid, 15)
        except OSError:
            pass


def stop_server(home: Path, connect: Callable[[Path], Link] = Link, wait: float = 15.0) -> str:
    """Stops the dev server: ``server.stop`` if it answers, else the pid in
    ``dev.json``. What happened, in words."""
    pid = int(read_state(home).get("server_pid") or 0)
    try:
        with connect(home) as link:
            link.request("server.stop")
        asked = True
    except (NoServer, OSError):
        asked = False
    if pid and asked:
        deadline = time.time() + wait
        while pid_alive(pid) and time.time() < deadline:
            time.sleep(0.1)
    if pid and pid_alive(pid):
        kill_pid(pid)
        return f"stopped pid {pid}"
    return "stopped" if asked else "no dev server was running"


# --- the build --------------------------------------------------------------


def build_command(root: Path) -> List[str]:
    return ["cargo", "build", "--locked", "-p", "h7-server", "-j", "2",
            "--target-dir", str(root / "target" / "dev")]


class BuildLock:
    """One ``dev.py`` build at a time: ``target/dev/.dev-build.lock`` holds
    the builder's pid; a lock whose pid is gone is taken over."""

    def __init__(self, root: Path):
        self.path = root / "target" / "dev" / ".dev-build.lock"

    def __enter__(self) -> "BuildLock":
        self.path.parent.mkdir(parents=True, exist_ok=True)
        for _ in range(2):
            try:
                fd = os.open(str(self.path), os.O_CREAT | os.O_EXCL | os.O_WRONLY)
            except FileExistsError:
                try:
                    holder = int(self.path.read_text().strip() or 0)
                except (OSError, ValueError):
                    holder = 0
                if holder and pid_alive(holder):
                    raise SystemExit(f"h7 dev: another dev build runs (pid {holder})")
                self.path.unlink(missing_ok=True)
                continue
            os.write(fd, str(os.getpid()).encode())
            os.close(fd)
            return self
        raise SystemExit("h7 dev: cannot take the build lock")

    def __exit__(self, *_: object) -> None:
        self.path.unlink(missing_ok=True)


def build(root: Path, home: Path, run=subprocess.run) -> bool:
    """Builds the dev server; its output goes to ``<home>/dev-build.log``.
    True if it built."""
    with BuildLock(root):
        log = home / "dev-build.log"
        with open(log, "wb") as out:
            done = run(build_command(root), cwd=str(root), stdout=out, stderr=subprocess.STDOUT,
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
    registry = root / "plugin-registry"
    for manifest in sorted(registry.glob("*/plugin.toml")):
        text = manifest.read_text(encoding="utf-8", errors="replace")
        if re.search(r"(?m)^\s*default\s*=\s*true\s*$", text):
            names.append(manifest.parent.name)
    return names


def sync_plugin(root: Path, home: Path, name: str) -> List[str]:
    """Copies plugin ``name``'s changed files from the registry into the dev
    home's ``scripts/<name>/``, only if that folder is there (the server
    seeded it). Removes nothing. The files it copied."""
    source = root / "plugin-registry" / name
    target = home / "scripts" / name
    if not target.is_dir() or not source.is_dir():
        return []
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


class Watcher:
    """Rebuilds and swaps the server, and copies plugin edits, until stopped."""

    def __init__(self, root: Path, home: Path, env: Dict[str, str], echo: bool,
                 build_fn=build, start_fn=start_server, stop_fn=stop_server,
                 connect: Callable[[Path], Link] = Link, sleep=time.sleep):
        self.root, self.home, self.env, self.echo = root, home, env, echo
        self.build_fn, self.start_fn, self.stop_fn = build_fn, start_fn, stop_fn
        self.connect, self.sleep = connect, sleep
        self.stopped = threading.Event()
        self.plugins = default_plugins(root)

    def say(self, text: str) -> None:
        log_line(self.home, text, self.echo)

    def server_paths(self) -> List[Path]:
        return [self.root / p for p in SERVER_SOURCES] + [self.root / f for f in SERVER_FILES]

    def plugin_paths(self) -> List[Path]:
        return [self.root / "plugin-registry" / name for name in self.plugins]

    def running_turns(self) -> int:
        try:
            with self.connect(self.home) as link:
                return live_turns(link.request("sessions.list").get("sessions", []))
        except (NoServer, OSError):
            return 0

    def swap(self) -> None:
        """After a good build: waits for no live turn, then restarts."""
        waited = False
        while not self.stopped.is_set():
            live = self.running_turns()
            if live == 0:
                break
            if not waited:
                self.say(f"rebuilt; waiting for {live} running turn(s) before restarting")
                waited = True
            self.sleep(IDLE_POLL)
        if self.stopped.is_set():
            return
        self.say("restarting the dev server: " + self.stop_fn(self.home))
        pid = self.start_fn(self.home, server_exe(self.root), self.env)
        self.say(f"the dev server runs again (pid {pid}); windows reconnect by themselves")

    def step(self, before_server: dict, before_plugins: dict) -> Tuple[dict, dict]:
        """One look: acts on what changed since ``before_*``; the new
        snapshots."""
        plugins_now = snapshot(self.plugin_paths())
        if plugins_now != before_plugins:
            for name in self.plugins:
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
            if self.build_fn(self.root, self.home):
                self.swap()
            server_now = settled
        return server_now, plugins_now

    def run(self) -> None:
        server = snapshot(self.server_paths())
        plugins = snapshot(self.plugin_paths())
        while not self.stopped.is_set():
            self.sleep(POLL)
            try:
                server, plugins = self.step(server, plugins)
            except SystemExit as e:  # a build lock held by another run
                self.say(str(e))
            except Exception as e:  # keep watching whatever one step did
                self.say(f"watching: {e}")


# --- commands ---------------------------------------------------------------


def status(home: Path) -> int:
    state = read_state(home)
    pid = int(state.get("server_pid") or 0)
    print(f"home     {home}")
    print(f"server   {state.get('server', '-')}")
    print(f"pid      {pid or '-'} ({'running' if pid_alive(pid) else 'not running'})")
    try:
        with Link(home) as link:
            sessions = link.request("sessions.list").get("sessions", [])
            print(f"answers  yes (h7-server {link.version}); {len(sessions)} thread(s), "
                  f"{live_turns(sessions)} running")
    except (NoServer, OSError) as e:
        print(f"answers  no ({e})")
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


def tui_command(root: Path) -> List[str]:
    bun = shutil.which("bun")
    if not bun:
        raise SystemExit("h7 dev: bun is not on the PATH (https://bun.sh); or use --no-tui")
    return [bun, "--watch", "src/main.tsx"]


def run(root: Path, home: Path, args: argparse.Namespace, env: Dict[str, str]) -> int:
    exe = server_exe(root)
    if not shutil.which("cargo"):
        raise SystemExit("h7 dev: cargo is not on the PATH")
    log_line(home, f"building {root} (cargo, -j 2; output in {home / 'dev-build.log'})", True)
    if not build(root, home):
        print(f"h7 dev: the build failed; see {home / 'dev-build.log'}", file=sys.stderr)
        if not exe.exists():
            return 1
        log_line(home, "starting the last good build", True)
    denv = dev_env(env, home, exe)
    try:
        with Link(home):
            running = True
    except (NoServer, OSError):
        running = False
    if running:
        log_line(home, "a dev server already runs; restarting it on this build", True)
        log_line(home, stop_server(home), True)
    pid = start_server(home, exe, denv)
    log_line(home, f"dev server started (pid {pid}, home {home})", True)

    watcher = None
    if not args.no_watch:
        watcher = Watcher(root, home, denv, echo=args.no_tui)
        threading.Thread(target=watcher.run, daemon=True).start()
    try:
        if args.no_tui:
            print("h7 dev: watching; Ctrl+C stops watching (the dev server keeps running)")
            while True:
                time.sleep(3600)
        tui = root / "clients" / "tui"
        if not (tui / "node_modules").is_dir():
            subprocess.run([tui_command(root)[0], "install"], cwd=str(tui), check=True)
        return subprocess.run(tui_command(root), cwd=str(tui), env=denv).returncode
    except KeyboardInterrupt:
        return 0
    finally:
        if watcher is not None:
            watcher.stopped.set()
        print(f"h7 dev: the dev server keeps running; `h7 dev stop{name_arg(args)}` stops it")


def name_arg(args: argparse.Namespace) -> str:
    return f" --name {args.name}" if args.name else ""


def parse(argv: List[str]) -> argparse.Namespace:
    p = argparse.ArgumentParser(prog="h7 dev", description="Run this checkout's H7 in a dev home.")
    p.add_argument("command", nargs="?", default="run", choices=["run", "stop", "status", "logs"])
    p.add_argument("--name", help="a dev home of its own: ~/.h7-dev-NAME")
    p.add_argument("--no-tui", action="store_true", help="no window: build, start and watch")
    p.add_argument("--no-watch", action="store_true", help="build and start once")
    p.add_argument("-f", "--follow", action="store_true", help="logs: keep printing")
    args = p.parse_args(argv)
    if args.name is not None and not re.fullmatch(r"[A-Za-z0-9._-]{1,40}", args.name):
        p.error("--name: letters, digits, '.', '_' and '-' only")
    return args


def main(argv: Optional[List[str]] = None) -> int:
    args = parse(sys.argv[1:] if argv is None else argv)
    env = dict(os.environ)
    user = Path.home()
    home = dev_home(user, args.name)
    if args.command == "stop":
        print(f"h7 dev: {stop_server(home)}")
        return 0
    if args.command == "status":
        return status(home)
    if args.command == "logs":
        return logs(home, args.follow)
    copied = setup_home(home, real_home(env, user))
    if copied:
        print(f"h7 dev: a new dev home at {home}; copied {', '.join(copied)} from your H7 home")
    return run(ROOT, home, args, env)


if __name__ == "__main__":
    sys.exit(main())
