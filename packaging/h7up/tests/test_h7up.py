"""install.py and h7 update, on temporary homes and local git repos. No
network, no real build, no real H7: scripts/build is a stub that writes
placeholder files, and h7 and h7-server are small Python stand-ins. The
user's PATH and ~/.h7 are never touched."""

from __future__ import annotations

import contextlib
import errno
import io
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
import unittest
import unittest.mock
from pathlib import Path

from h7up import cli, codes, core, source
from h7up.core import EXE, WINDOWS
from h7up.source import workspace_version

REPO = Path(__file__).resolve().parents[3]
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0) if WINDOWS else 0
#: The status of a failed update (h7/update_failed and h7/update_io, class setup).
FAILED = codes.exit_status(core.Codes.FAILED)

FAKE_BUILD = textwrap.dedent(
    """\
    import os, sys
    from pathlib import Path
    if os.environ.get("FAKE_BUILD_FAIL"):
        print("cargo: error"); sys.exit(3)
    dist = Path(os.environ.get("H7_DIST") or "dist")
    dist.mkdir(parents=True, exist_ok=True)
    exe = ".exe" if os.name == "nt" else ""
    marker = os.environ.get("FAKE_BUILD_MARKER") or Path("marker.txt").read_text().strip()
    for name in ("h7", "h7-server"):
        (dist / (name + exe)).write_text(marker)
    # "lackup" in the marker: a build without h7up.
    for tool in ("h7pkg",) if "lackup" in marker else ("h7pkg", "h7up"):
        (dist / tool).mkdir(exist_ok=True)
        (dist / tool / "__main__.py").write_text("")
    with open(os.environ["FAKE_LOG"], "a") as log:
        log.write("build " + marker + "\\n")
    print("built " + marker)
    """
)

# Stand-ins for h7 and h7-server: argv is <version folder> <command...>.
FAKE_H7 = textwrap.dedent(
    """\
    import os, re, sys, time
    from pathlib import Path
    folder, args = Path(sys.argv[1]), sys.argv[2:]
    if args == ["--version"]:
        # Not logged. "noh7" in the marker the build wrote fails it. A
        # marker that is no version is said as 0.2.0-<marker>.
        marker = (folder / ("h7" + (".exe" if os.name == "nt" else ""))).read_text().strip()
        if "noh7" in marker:
            sys.exit("h7: broken")
        print("h7 " + (marker if re.fullmatch(r"\\d+\\.\\d+\\.\\d+\\S*", marker) else "0.2.0-" + marker))
        sys.exit(0)
    server = Path(os.environ["FAKE_SERVER"])
    if args[:2] == ["stop", "--when-idle"]:
        # An h7 from before --when-idle ("nowait" in its marker, or
        # FAKE_NOWAIT for every h7) does not know it.
        marker = (folder / ("h7" + (".exe" if os.name == "nt" else ""))).read_text().strip()
        if "nowait" in marker or os.environ.get("FAKE_NOWAIT"):
            sys.exit("h7: unknown argument: stop")
        # "blind" in the marker: an h7 that reaches no server here (an H7
        # 0.6 h7 and a 0.5 server); it stops nothing.
        if "blind" in marker:
            print("h7-server is not running")
            sys.exit(0)
        # While busy.txt (next to FAKE_SERVER) is there, a turn runs: it
        # is listed, and the server stops once the file is gone.
        busy = server.with_name("busy.txt")
        if busy.exists():
            print(f"H7 {args[3]} is ready. It switches once these are done (to switch at once: Ctrl+C, then run the same command with --now):")
            print("  " + busy.read_text().strip(), flush=True)
            deadline = time.time() + float(os.environ.get("FAKE_IDLE_WAIT", "20"))
            while busy.exists() and time.time() < deadline:
                time.sleep(0.05)
            if busy.exists():
                sys.exit("h7: still busy")
            print("every thread is idle: switching")
    with open(os.environ["FAKE_LOG"], "a") as log:
        log.write(f"h7 {' '.join(args)} {folder.name}\\n")
    if args[:1] == ["stop"] and server.read_text() != "stuck":
        server.write_text("gone")
    """
)
# The self-test (--version, --self-test) goes by the marker the build wrote
# into h7-server (it says the version its h7 says, with "-<marker>" when
# they differ): "noversion" fails --version, "deaf" fails --self-test,
# "hang" never ends, "noflag" ignores --version and starts serving its
# H7_HOME (written to "version-saw.txt"), "olddies" is an older server that
# listens and then exits by itself, and "old" is an older h7-server that does not know
# --self-test and serves its H7_HOME (what it would take Claude's folder and
# program from is written to "old-saw.json"). It is not logged. --self-test takes
# the folder to make its home in: it is written to "self-test-dir" next to
# FAKE_SERVER, and a home is made in it (left there when it is killed).
FAKE_SERVER = textwrap.dedent(
    """\
    import json, os, re, sys, time
    from pathlib import Path
    folder, args = Path(sys.argv[1]), sys.argv[2:]
    exe = ".exe" if os.name == "nt" else ""
    marker = (folder / ("h7-server" + exe)).read_text().strip()
    h7 = (folder / ("h7" + exe)).read_text().strip() if (folder / ("h7" + exe)).is_file() else marker
    version = h7 if re.fullmatch(r"\\d+\\.\\d+\\.\\d+\\S*", h7) else "0.2.0-" + h7
    if marker != h7:
        version += "-" + marker
    if args == ["--version"]:
        if "noversion" in marker:
            sys.exit("h7-server: broken")
        if "noflag" in marker:
            Path(os.environ["FAKE_SERVER"]).with_name("version-saw.txt").write_text(os.environ["H7_HOME"])
            time.sleep(60)
        print("h7-server " + version)
        sys.exit(0)
    if args[:1] == ["--self-test"]:
        scratch = Path(args[1])
        Path(os.environ["FAKE_SERVER"]).with_name("self-test-dir").write_text(str(scratch))
        (scratch / "h7st-home").mkdir()
        if "deaf" in marker:
            sys.exit("h7-server: cannot listen")
        if "olddies" in marker:
            (Path(os.environ["H7_HOME"]) / "fake-listening").write_text("")
            sys.exit("h7-server: crashed")
        if "old" in marker:
            home = Path(os.environ["H7_HOME"])
            saw = {"CLAUDE_CONFIG_DIR": os.environ.get("CLAUDE_CONFIG_DIR"), "config": (home / "config.toml").read_text(encoding="utf-8")}
            Path(os.environ["FAKE_SERVER"]).with_name("old-saw.json").write_text(json.dumps(saw))
            (home / "fake-listening").write_text("")
        if "old" in marker or "hang" in marker:
            time.sleep(60)
        (scratch / "h7st-home").rmdir()
        print("h7-server " + version + ": self-test ok")
        sys.exit(0)
    with open(os.environ["FAKE_LOG"], "a") as log:
        log.write(f"h7-server {' '.join(args)} {folder.name}\\n")
    print("installed motion")
    """
)


def another_install_meanwhile(state: dict):
    """Patches ``Home.update_lock`` so that another install has written
    ``state`` into ``install.json`` by the time the lock is taken (as if
    it held the lock first), unless there is one already."""
    real = core.Home.update_lock

    @contextlib.contextmanager
    def update_lock(home, say, timeout=core.UPDATE_LOCK_TIMEOUT):
        if not home.state_file.exists():
            home.path.mkdir(parents=True, exist_ok=True)
            home.state_file.write_text(json.dumps(state))
        with real(home, say, timeout):
            yield

    return unittest.mock.patch.object(core.Home, "update_lock", update_lock)


def make_build(folder: Path) -> None:
    """Placeholder files that make ``folder`` a whole build."""
    for exe in ("h7", "h7-server"):
        (folder / (exe + EXE)).write_text("")
    (folder / "h7up").mkdir(exist_ok=True)
    (folder / "h7up" / "__main__.py").write_text("")


def git(*args: str, cwd: Path, env: dict) -> str:
    done = subprocess.run(
        ["git", *args], cwd=cwd, env=env, capture_output=True, text=True, creationflags=NO_WINDOW
    )
    if done.returncode != 0:
        raise AssertionError(f"git {args}: {done.stderr}")
    return done.stdout.strip()


class FakeRegistry(core.UserEnvironment):
    def __init__(self, value=None, kind=2):
        self.value, self.kind, self.writes = value, kind, 0

    def get_path(self):
        return self.value, self.kind

    def set_path(self, value, kind):
        self.value, self.kind = value, kind
        self.writes += 1


class FakeSystem(core.System):
    def __init__(self, env, stubs: Path, registry: FakeRegistry):
        super().__init__(env)
        self.stubs, self.fake_registry, self.clock = stubs, registry, 0.0
        # Seconds listening() waits before it looks (a server that dies
        # right after it listens is then gone when it is seen listening).
        self.listen_delay = 0.0

    def tool(self, folder, name):
        return [sys.executable, str(self.stubs / f"{name}.py"), str(folder)]

    def server_state(self, home):
        state = Path(self.env["FAKE_SERVER"]).read_text()
        return "listening" if state in ("listening", "stuck") else "gone"

    def listening(self, home):
        time.sleep(self.listen_delay)
        return (home / "fake-listening").exists()

    def sleep(self, seconds):
        self.clock += seconds

    def now(self):
        return self.clock

    def registry(self):
        return self.fake_registry


class World:
    """A bare 'GitHub' repo, a working copy to push from, the user's clone
    of it, and an empty H7 home (with a space in its path)."""

    def __init__(self, root: Path):
        self.root = root
        self.log = root / "log.txt"
        self.server = root / "server.txt"
        self.server.write_text("gone")
        self.log.write_text("")
        gitconfig = root / "gitconfig"
        gitconfig.write_text("[init]\n\tdefaultBranch = main\n")
        self.env = {
            **os.environ,
            "GIT_CONFIG_GLOBAL": str(gitconfig),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.com",
            "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com",
            "FAKE_PYTHON": sys.executable,
            "FAKE_LOG": str(self.log),
            "FAKE_SERVER": str(self.server),
        }
        self.home = root / "h7 home"
        self.env["H7_HOME"] = str(self.home)
        self.env.pop("H7_DIST", None)
        self.remote = root / "remote.git"
        git("init", "--bare", "-q", str(self.remote), cwd=root, env=self.env)
        self.work = root / "work"
        self.work.mkdir()
        git("init", "-q", cwd=self.work, env=self.env)
        (self.work / "Cargo.toml").write_text(
            '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "0.2.0"\nedition = "2024"\n'
        )
        (self.work / "marker.txt").write_text("one\n")
        scripts = self.work / "scripts"
        scripts.mkdir()
        (scripts / "fakebuild.py").write_text(FAKE_BUILD)
        (scripts / "build").write_text('#!/usr/bin/env bash\nset -e\n"$FAKE_PYTHON" scripts/fakebuild.py\n')
        (scripts / "build.cmd").write_text('@echo off\r\n"%FAKE_PYTHON%" scripts\\fakebuild.py || exit /b 1\r\n')
        git("add", "-A", cwd=self.work, env=self.env)
        git("commit", "-q", "-m", "one", cwd=self.work, env=self.env)
        git("remote", "add", "origin", str(self.remote), cwd=self.work, env=self.env)
        git("push", "-q", "-u", "origin", "main", cwd=self.work, env=self.env)
        self.clone = root / "clone"
        git("clone", "-q", str(self.remote), str(self.clone), cwd=root, env=self.env)
        self.stubs = root / "stubs"
        self.stubs.mkdir()
        (self.stubs / "h7.py").write_text(FAKE_H7)
        (self.stubs / "h7-server.py").write_text(FAKE_SERVER)
        self.registry = FakeRegistry("C:\\Tools;%USERPROFILE%\\bin")
        self.system = FakeSystem(self.env, self.stubs, self.registry)
        self.out: list[str] = []
        self.h7home = core.Home(self.home)

    def push(self, marker: str) -> str:
        (self.work / "marker.txt").write_text(marker + "\n")
        git("commit", "-q", "-am", marker, cwd=self.work, env=self.env)
        git("push", "-q", cwd=self.work, env=self.env)
        return git("rev-parse", "HEAD", cwd=self.work, env=self.env)

    def run(self, *argv: str, ask=lambda q: False) -> int:
        self.out.clear()
        return cli.run(list(argv), self.system, self.out.append, ask)

    def install(self, *extra: str) -> int:
        return self.run("install", "--clone", str(self.clone), *extra)

    def text(self) -> str:
        return "\n".join(self.out)

    def log_lines(self) -> list[str]:
        return self.log.read_text().splitlines()

    def state(self) -> dict:
        return json.loads((self.home / "install.json").read_text())

    def head(self) -> str:
        return git("rev-parse", "HEAD", cwd=self.clone, env=self.env)

    def in_use(self) -> str:
        return (self.home / "current").read_text()

    def versions(self) -> list[str]:
        return sorted(p.name for p in (self.home / "versions").iterdir())


class Case(unittest.TestCase):
    def setUp(self):
        # A short folder: under a long TMPDIR (macOS) the self-test's
        # socket would not fit, and the tests that run it would fail.
        self._tmp = tempfile.TemporaryDirectory(dir=None if WINDOWS else "/tmp")
        self.w = World(Path(self._tmp.name))

    def tearDown(self):
        self._tmp.cleanup()


class InstallTest(Case):
    def test_install_builds_links_and_records(self):
        w = self.w
        self.assertEqual(w.install("--yes"), 0, w.text())
        name = f"0.2.0-{w.head()[:7]}"
        self.assertEqual(w.versions(), [name])
        self.assertEqual(w.in_use(), name)
        folder = w.home / "versions" / name
        self.assertEqual((folder / f"h7{EXE}").read_text(), "one")
        state = w.state()
        self.assertEqual(state["mode"], "source")
        self.assertEqual(Path(state["clone"]), w.clone.resolve())
        self.assertEqual((state["branch"], state["commit"], state["version"]), ("main", w.head(), "0.2.0"))
        self.assertEqual((state["current"], state["previous"]), (name, []))
        # The home is not ~/.h7: the launchers carry it.
        if WINDOWS:
            shim = (w.home / "bin" / "h7.cmd").read_text()
            self.assertIn("..\\current", shim)
            self.assertIn(f'if not defined H7_HOME set "H7_HOME={w.home}"', shim)
            self.assertTrue((w.home / "bin" / "h7-server.cmd").is_file())
            # Git Bash runs neither .cmd: sh launchers next to them.
            for exe in ("h7", "h7-server"):
                sh = (w.home / "bin" / exe).read_text()
                self.assertTrue(sh.startswith("#!/bin/sh\n"), sh)
                self.assertIn(f'/{exe}.exe" "$@"', sh)
                self.assertIn(f"H7_HOME='{w.home}'", sh)
            self.assertEqual(w.registry.value, f"C:\\Tools;%USERPROFILE%\\bin;{w.home / 'bin'}")
            self.assertEqual(w.registry.kind, 2)
        else:
            for link in ("h7pkg", "h7up"):
                self.assertEqual((w.home / "bin" / link).resolve(), (folder / link).resolve())
            for exe in ("h7", "h7-server"):
                sh = w.home / "bin" / exe
                self.assertFalse(sh.is_symlink())
                self.assertIn(f"H7_HOME='{w.home}'", sh.read_text())
                self.assertTrue(os.access(sh, os.X_OK))
            self.assertIn(f'export PATH="{w.home / "bin"}:$PATH"', w.text())
        self.assertFalse([p for p in (w.home / "versions").iterdir() if p.name.startswith(".")])

    def test_install_asks_before_touching_path(self):
        w = self.w
        asked = []
        self.assertEqual(w.run("install", "--clone", str(w.clone), ask=lambda q: asked.append(q) or False), 0)
        if WINDOWS:
            self.assertEqual(len(asked), 1)
            self.assertEqual(w.registry.writes, 0)
        self.assertEqual(w.install("--no-path"), 0)
        self.assertIn("--no-path", w.text())
        self.assertEqual(w.registry.writes, 0)

    @unittest.skipUnless(WINDOWS, "the user's Path in the registry")
    def test_an_older_h7_earlier_on_the_path_is_named(self):
        w = self.w
        cargo = w.root / "cargo bin"
        cargo.mkdir()
        (cargo / "h7.exe").write_text("")
        w.registry.value = f"{cargo};C:\\Tools"
        self.assertEqual(w.install("--yes"), 0, w.text())
        self.assertIn(f"warning: {cargo / 'h7.exe'} comes first on your path".lower(), w.text().lower())
        self.assertIn("cargo uninstall h7", w.text())
        (cargo / "h7.exe").unlink()
        self.assertEqual(w.install("--yes"), 0, w.text())
        self.assertNotIn("warning:", w.text())

    def test_install_again_reuses_the_build(self):
        w = self.w
        w.install("--no-path")
        w.install("--no-path")
        self.assertEqual([line for line in w.log_lines() if line.startswith("build")], ["build one"])
        self.assertIn("is installed already", w.text())

    def test_install_again_leaves_a_running_server_alone(self):
        # Run again only to put bin on the PATH: nothing to build or switch,
        # so the server and its turns keep running.
        w = self.w
        w.install("--no-path")
        name = w.in_use()
        w.server.write_text("listening")
        (w.home / "bin" / ("h7.cmd" if WINDOWS else "h7")).unlink()
        self.assertEqual(w.install("--yes"), 0, w.text())
        self.assertNotIn(f"h7 stop {name}", w.log_lines())
        self.assertEqual(w.server.read_text(), "listening")
        self.assertNotIn("stopping h7-server", w.text())
        self.assertTrue((w.home / "bin" / ("h7.cmd" if WINDOWS else "h7")).exists())
        self.assertEqual((w.in_use(), w.state()["current"]), (name, name))
        if WINDOWS:
            self.assertEqual(w.registry.writes, 1)
        # A new commit is a new version: that one stops the server.
        w.push("two")
        git("pull", "-q", cwd=w.clone, env=w.env)
        self.assertEqual(w.install("--no-path"), 0, w.text())
        self.assertIn(f"h7 stop {name}", w.log_lines())

    def test_a_failed_build_leaves_nothing_behind(self):
        w = self.w
        w.env["FAKE_BUILD_FAIL"] = "1"
        self.assertEqual(w.install("--no-path"), FAILED)
        self.assertRegex(w.text(), r"the build failed \(exit code [13]\)")
        self.assertIn("  cargo: error", w.out)
        self.assertEqual(w.versions(), [])
        self.assertFalse((w.home / "install.json").exists())

    def test_rebuilding_the_version_in_use_is_self_tested_and_restarts_the_server(self):
        w = self.w
        self.assertEqual(w.install("--no-path"), 0, w.text())
        name = w.in_use()
        folder = w.home / "versions" / name
        # Not whole any more: install.py builds the same commit again.
        (folder / f"h7-server{EXE}").unlink()
        w.server.write_text("listening")
        w.log.write_text("")
        w.env["FAKE_BUILD_MARKER"] = "deaf"
        self.assertEqual(w.install("--no-path"), FAILED, w.text())
        self.assertIn(f"{name} failed its self-test", w.text())
        # The broken build never took the place of the one in use.
        self.assertEqual((folder / f"h7{EXE}").read_text(), "one")
        self.assertEqual(w.server.read_text(), "listening")
        self.assertNotIn(f"h7 stop {name}", w.log_lines())
        del w.env["FAKE_BUILD_MARKER"]
        self.assertEqual(w.install("--no-path"), 0, w.text())
        self.assertIn(f"self-testing {name}", w.text())
        self.assertIn(f"h7 stop {name}", w.log_lines())
        self.assertTrue(w.h7home.complete(name))
        self.assertEqual(w.in_use(), name)

    def test_a_repair_of_the_version_in_use_stops_the_server_before_it_touches_the_folder(self):
        w = self.w
        self.assertEqual(w.install("--no-path"), 0, w.text())
        name = w.in_use()
        folder = w.home / "versions" / name
        (folder / f"h7-server{EXE}").unlink()
        # The server runs from that folder, and will not stop.
        w.server.write_text("stuck")
        self.assertEqual(w.install("--no-path"), FAILED, w.text())
        self.assertIn("did not stop within 30 seconds", w.text())
        # The folder is as it was: nothing was put in place.
        self.assertEqual(sorted(p.name for p in folder.iterdir()), sorted(["build.json", f"h7{EXE}", "h7pkg", "h7up"]))
        self.assertEqual(w.in_use(), name)
        self.assertEqual([p for p in w.versions() if p.startswith(".staging")], [])

    def test_a_source_install_never_takes_over_a_release_install_that_came_first(self):
        w = self.w
        theirs = {"mode": "release", "channel": "stable", "current": "0.3.0", "previous": []}
        with another_install_meanwhile(theirs):
            self.assertEqual(w.install("--no-path"), FAILED, w.text())
        self.assertIn("another install put H7", w.text())
        self.assertIn("mode 'release'", w.text())
        self.assertEqual(w.state(), theirs)
        self.assertNotIn("build", " ".join(w.log_lines()))
        self.assertFalse((w.home / "versions").exists())

    def test_a_dirty_clone_is_built_under_a_name_of_its_own_and_never_reused(self):
        w = self.w
        (w.clone / "marker.txt").write_text("mine\n")
        self.assertEqual(w.install("--no-path"), 0, w.text())
        self.assertIn("note: the clone has changes in no commit (marker.txt)", w.text())
        first = w.in_use()
        self.assertRegex(first, rf"^0\.2\.0-{w.head()[:7]}-dirty-[0-9a-f]{{6}}$")
        self.assertTrue(w.state()["dirty"])
        self.assertEqual(w.install("--no-path"), 0, w.text())
        self.assertNotEqual(w.in_use(), first)
        self.assertEqual([line for line in w.log_lines() if line.startswith("build")], ["build mine", "build mine"])
        # Once the change is gone, h7 update builds the commit itself.
        git("checkout", "--", "marker.txt", cwd=w.clone, env=w.env)
        self.assertEqual(w.run("update"), 0, w.text())
        self.assertNotIn("up to date", w.text())
        self.assertEqual(w.in_use(), f"0.2.0-{w.head()[:7]}")
        self.assertFalse(w.state()["dirty"])

    def test_not_a_clone(self):
        w = self.w
        self.assertEqual(w.run("install", "--clone", str(w.root)), FAILED)
        self.assertIn("not a git clone", w.text())


class UpdateTest(Case):
    def setUp(self):
        super().setUp()
        self.assertEqual(self.w.install("--no-path"), 0, self.w.text())
        self.first = self.w.in_use()
        self.w.log.write_text("")

    def test_up_to_date(self):
        w = self.w
        self.assertEqual(w.run("update"), 0)
        self.assertIn("H7 is up to date", w.text())
        self.assertEqual(w.log_lines(), [])

    def test_not_installed(self):
        w = self.w
        shutil.rmtree(w.home)
        self.assertEqual(w.run("update"), FAILED)
        self.assertIn("python install.py", w.text())

    def test_check_only_reports(self):
        w = self.w
        w.push("two")
        before = w.head()
        self.assertEqual(w.run("update", "--check"), 0)
        self.assertIn("update available: 1 new commit(s) on origin/main", w.text())
        self.assertEqual(w.head(), before)
        self.assertEqual(w.in_use(), self.first)
        self.assertEqual(w.log_lines(), [])

    def test_update_fast_forwards_builds_stops_and_switches(self):
        w = self.w
        w.server.write_text("listening")
        new = w.push("two")
        self.assertEqual(w.run("update"), 0, w.text())
        name = f"0.2.0-{new[:7]}"
        self.assertEqual(w.head(), new)
        self.assertEqual(w.in_use(), name)
        self.assertEqual(w.versions(), sorted([self.first, name]))
        # The new h7 stops the server once every thread is idle.
        self.assertEqual(
            w.log_lines(), ["build two", f"h7 stop --when-idle --update {name} {name}"]
        )
        self.assertEqual(w.server.read_text(), "gone")
        state = w.state()
        self.assertEqual((state["current"], state["previous"], state["commit"]), (name, [self.first], new))
        self.assertIn("updated H7 to 0.2.0", w.text())

    def test_the_new_build_is_self_tested_before_the_server_stops(self):
        w = self.w
        w.server.write_text("listening")
        w.push("two")
        self.assertEqual(w.run("update"), 0, w.text())
        tested = next(i for i, line in enumerate(w.out) if "self-test passed" in line)
        self.assertIn("h7-server 0.2.0-two: self-test ok", w.out[tested])
        self.assertLess(tested, next(i for i, line in enumerate(w.out) if line.startswith("stopping h7-server")))

    def test_a_build_that_fails_its_self_test_is_refused_and_the_old_one_kept(self):
        for marker, why in [
            ("deaf", "cannot listen"),
            ("noversion", "`h7-server --version` failed"),
            # h7 update --rollback needs the new h7 and the h7up next to it.
            ("noh7", "`h7 --version` failed: h7: broken"),
            ("lackup", "h7up"),
        ]:
            with self.subTest(marker=marker):
                w = self.w
                w.server.write_text("listening")
                w.log.write_text("")
                w.push(marker)
                self.assertEqual(w.run("update"), FAILED, w.text())
                self.assertIn("failed its self-test", w.text())
                self.assertIn(why, w.text())
                self.assertIn(f"H7 stays on {self.first}", w.text())
                # Nothing was stopped or switched, and the broken build is gone.
                self.assertEqual(w.server.read_text(), "listening")
                self.assertEqual(w.in_use(), self.first)
                self.assertEqual(w.state()["current"], self.first)
                self.assertEqual(w.versions(), [self.first])
                self.assertNotIn(f"h7 stop {self.first}", w.log_lines())

    def test_an_older_server_without_self_test_passes_when_it_listens(self):
        w = self.w
        w.push("old")
        self.assertEqual(w.run("update"), 0, w.text())
        self.assertIn("self-test passed: an h7-server without --self-test listened", w.text())
        self.assertEqual(w.in_use(), f"0.2.0-{w.head()[:7]}")
        # It never sees the user's Claude: its Claude folder is in the
        # self-test's folder, and the claude its config names is not there.
        scratch = Path(w.server.with_name("self-test-dir").read_text())
        saw = json.loads(w.server.with_name("old-saw.json").read_text())
        self.assertEqual(Path(saw["CLAUDE_CONFIG_DIR"]).parent, scratch)
        key, _, value = saw["config"].strip().partition(" = ")
        self.assertEqual(key, "claude")
        claude = Path(json.loads(value))
        self.assertEqual(claude.parent.parent, scratch)
        self.assertFalse(claude.parent.exists())

    def test_a_server_that_never_listens_is_refused(self):
        w = self.w
        w.push("hang")
        with unittest.mock.patch.object(core, "SELF_TEST_TIMEOUT", 1.0):
            self.assertEqual(w.run("update"), FAILED, w.text())
        self.assertIn("did not listen within 1 seconds", w.text())
        self.assertEqual(w.in_use(), self.first)
        # What the killed server left in its temporary folder is deleted.
        scratch = Path(w.server.with_name("self-test-dir").read_text())
        self.assertFalse(scratch.exists(), scratch)

    def test_a_build_that_ignores_version_never_starts_in_the_users_home(self):
        w = self.w
        w.push("noflag")
        before = sorted(p.name for p in w.home.iterdir())
        with unittest.mock.patch.object(core, "SELF_TEST_TIMEOUT", 1.0):
            self.assertEqual(w.run("update"), FAILED, w.text())
        self.assertIn("did not answer within 1 seconds", w.text())
        self.assertEqual(w.in_use(), self.first)
        # It started in a temporary home, which is deleted, not in the H7 home.
        saw = Path(w.server.with_name("version-saw.txt").read_text())
        self.assertNotEqual(saw, w.home)
        self.assertFalse(saw.exists(), saw)
        self.assertEqual(sorted(p.name for p in w.home.iterdir()), before)

    def test_an_older_server_that_exits_by_itself_after_it_listens_is_refused(self):
        w = self.w
        w.push("olddies")
        w.system.listen_delay = 1.0
        self.assertEqual(w.run("update"), FAILED, w.text())
        self.assertIn("h7-server: crashed", w.text())
        self.assertEqual(w.in_use(), self.first)

    def test_an_older_server_that_exits_just_before_it_is_stopped_is_refused(self):
        # It exits by itself between poll() and kill(): that is a crash, not
        # a server that was stopped while it served.
        w = self.w
        w.push("olddies")
        real = subprocess.Popen

        class Late(real):  # type: ignore[misc,valid-type]
            def poll(self):
                if "--self-test" in self.args and (Path(self.args[-1]) / "home" / "fake-listening").exists():
                    real.wait(self)
                    return None
                return real.poll(self)

        with unittest.mock.patch.object(core.subprocess, "Popen", Late):
            self.assertEqual(w.run("update"), FAILED, w.text())
        self.assertIn("h7-server: crashed", w.text())
        self.assertEqual(w.in_use(), self.first)

    def test_a_failed_build_is_never_left_in_part(self):
        # Windows may not delete a file of it yet: what is left must not be
        # taken for that version.
        w = self.w
        new = w.push("deaf")
        name = f"0.2.0-{new[:7]}"
        real = shutil.rmtree

        def partly(path, ignore_errors=False):
            # A version folder loses all but its (locked) executables.
            path = Path(path)
            if path.parent == w.home / "versions" and not path.name.startswith(".staging-"):
                (path / "build.json").unlink()
                real(path / "h7up")
                return
            real(path, ignore_errors=ignore_errors)

        with unittest.mock.patch.object(core.shutil, "rmtree", partly):
            self.assertEqual(w.run("update"), FAILED, w.text())
        self.assertFalse(w.h7home.folder(name).exists())
        self.assertFalse(w.h7home.complete(name))
        # The next update deletes what is left.
        w.push("two")
        self.assertEqual(w.run("update"), 0, w.text())
        self.assertFalse(any(v.startswith(".discarded-") for v in w.versions()), w.versions())

    def test_without_a_temp_folder_the_self_test_runs_in_the_h7_home(self):
        w = self.w
        w.push("two")
        real, made = tempfile.mkdtemp, []

        def no_temp(prefix=None, dir=None, **kwargs):
            if dir is None or Path(dir) != w.home:
                raise OSError(28, "No space left on device")
            made.append(real(prefix=prefix, dir=dir, **kwargs))
            return made[-1]

        with unittest.mock.patch.object(core.tempfile, "mkdtemp", no_temp):
            self.assertEqual(w.run("update"), 0, w.text())
        self.assertIn("self-test passed", w.text())
        self.assertEqual(len(made), 1)
        self.assertEqual(Path(made[0]).parent, w.home)
        self.assertFalse(Path(made[0]).exists())

    def test_a_temp_folder_without_hard_links_runs_the_self_test_in_the_h7_home(self):
        # The server key is written with a hard link: a FAT or exFAT temp
        # folder is no fault of the build.
        w = self.w
        w.push("two")
        real, tried = os.link, []

        def fat(src, dst, *args, **kwargs):
            tried.append(Path(dst).parent)
            if Path(dst).parent.parent != w.home:
                raise OSError(1, "Operation not permitted")
            return real(src, dst, *args, **kwargs)

        with unittest.mock.patch.object(core.os, "link", fat):
            self.assertEqual(w.run("update"), 0, w.text())
        self.assertIn("self-test passed", w.text())
        self.assertEqual(len(tried), 2, tried)
        self.assertEqual(tried[-1].parent, w.home)

    def test_no_hard_links_anywhere_keeps_the_build_and_switches_nothing(self):
        w = self.w
        new = w.push("two")
        name = f"0.2.0-{new[:7]}"

        def fat(*args, **kwargs):
            raise OSError(1, "Operation not permitted")

        with unittest.mock.patch.object(core.os, "link", fat):
            self.assertEqual(w.run("update"), FAILED, w.text())
        self.assertIn("takes no hard links", w.text())
        self.assertNotIn("failed its self-test", w.text())
        self.assertEqual(w.in_use(), self.first)
        self.assertTrue(w.h7home.complete(name))

    @unittest.skipIf(WINDOWS, "a pipe's name does not depend on the folder")
    def test_a_socket_path_too_long_keeps_the_build_and_switches_nothing(self):
        # Without /tmp the self-test runs in the H7 home: a long one leaves
        # no room for its socket, which is no fault of the build.
        w = self.w
        new = w.push("two")
        name = f"0.2.0-{new[:7]}"
        room = len(os.fsencode(os.path.realpath(w.home))) + core.SELF_TEST_SOCKET + 5
        real = tempfile.mkdtemp

        def no_tmp(prefix=None, dir=None, **kwargs):
            if dir == "/tmp":
                raise OSError(28, "No space left on device")
            return real(prefix=prefix, dir=dir, **kwargs)

        with unittest.mock.patch.object(core.tempfile, "mkdtemp", no_tmp):
            with unittest.mock.patch.object(core, "SOCKET_PATH_MAX", room):
                self.assertEqual(w.run("update"), FAILED, w.text())
        self.assertIn("too long a path for the self-test's socket", w.text())
        self.assertNotIn("failed its self-test", w.text())
        self.assertEqual(w.in_use(), self.first)
        self.assertTrue(w.h7home.complete(name))
        self.assertFalse([v for v in os.listdir(w.home) if v.startswith(".self-test-")])

    def test_no_folder_to_self_test_in_keeps_the_build_and_switches_nothing(self):
        w = self.w
        new = w.push("two")
        name = f"0.2.0-{new[:7]}"

        def nowhere(*args, **kwargs):
            raise OSError(28, "No space left on device")

        with unittest.mock.patch.object(core.tempfile, "mkdtemp", nowhere):
            self.assertEqual(w.run("update"), FAILED, w.text())
        self.assertIn(f"cannot make a folder to self-test {name}", w.text())
        self.assertNotIn("failed its self-test", w.text())
        self.assertEqual(w.in_use(), self.first)
        self.assertTrue(w.h7home.complete(name))
        # Next time it is tried again, not built again.
        w.log.write_text("")
        self.assertEqual(w.run("update"), 0, w.text())
        self.assertEqual(w.in_use(), name)
        self.assertNotIn("build two", w.log_lines())

    def test_keeps_current_and_previous_only(self):
        w = self.w
        w.push("two")
        w.run("update")
        second = w.in_use()
        w.push("three")
        self.assertEqual(w.run("update"), 0, w.text())
        third = w.in_use()
        self.assertEqual(w.versions(), sorted([second, third]))
        self.assertEqual(w.state()["previous"], [second])

    def test_refuses_a_dirty_clone_and_touches_nothing(self):
        w = self.w
        w.push("two")
        (w.clone / "marker.txt").write_text("mine\n")
        before = w.head()
        self.assertEqual(w.run("update"), FAILED)
        self.assertIn("uncommitted changes (marker.txt)", w.text())
        self.assertIn("never resets or stashes", w.text())
        self.assertEqual((w.clone / "marker.txt").read_text(), "mine\n")
        self.assertEqual(w.head(), before)
        self.assertEqual(w.in_use(), self.first)
        self.assertEqual(git("stash", "list", cwd=w.clone, env=w.env), "")
        self.assertEqual(w.run("update", "--check"), 0)
        self.assertIn("but h7 update would stop", w.text())

    def test_untracked_files_do_not_block(self):
        w = self.w
        w.push("two")
        (w.clone / "notes.txt").write_text("x")
        self.assertEqual(w.run("update"), 0, w.text())

    def test_refuses_unpushed_commits(self):
        w = self.w
        (w.clone / "marker.txt").write_text("local\n")
        git("commit", "-q", "-am", "local", cwd=w.clone, env=w.env)
        before = w.head()
        self.assertEqual(w.run("update"), FAILED)
        self.assertIn("1 commit(s) on main that origin/main does not have", w.text())
        self.assertEqual(w.head(), before)

    def test_refuses_a_diverged_clone(self):
        w = self.w
        w.push("two")
        (w.clone / "marker.txt").write_text("local\n")
        git("commit", "-q", "-am", "local", cwd=w.clone, env=w.env)
        before = w.head()
        self.assertEqual(w.run("update"), FAILED)
        self.assertIn("only fast-forwards", w.text())
        self.assertEqual(w.head(), before)

    def test_a_rewritten_upstream_is_not_called_the_users_commits(self):
        w = self.w
        # The maintainers rewrite the branch the clone follows.
        (w.work / "marker.txt").write_text("rewritten\n")
        git("commit", "-q", "-a", "--amend", "-m", "one, again", cwd=w.work, env=w.env)
        git("push", "-q", "--force", cwd=w.work, env=w.env)
        before = w.head()
        self.assertEqual(w.run("update"), FAILED)
        self.assertIn("origin/main was rewritten (force-pushed)", w.text())
        self.assertIn("none of them yours", w.text())
        self.assertIn("reset --keep origin/main", w.text())
        self.assertNotIn("Push them", w.text())
        self.assertEqual(w.head(), before)

    def test_no_upstream(self):
        w = self.w
        git("branch", "-q", "--unset-upstream", cwd=w.clone, env=w.env)
        self.assertEqual(w.run("update"), FAILED)
        self.assertIn("tracks no remote branch", w.text())

    def test_follows_the_branch_it_was_installed_from(self):
        w = self.w
        git("checkout", "-q", "-b", "experiment", "--track", "origin/main", cwd=w.clone, env=w.env)
        w.push("two")
        self.assertEqual(w.run("update"), FAILED)
        self.assertIn("is on experiment, and H7 was installed from main", w.text())
        self.assertEqual(w.in_use(), self.first)
        self.assertEqual(w.log_lines(), [])
        git("checkout", "-q", "main", cwd=w.clone, env=w.env)
        self.assertEqual(w.run("update"), 0, w.text())
        self.assertEqual(w.state()["branch"], "main")

    def test_new_files_in_the_folders_the_build_reads_block(self):
        w = self.w
        w.push("two")
        extra = w.clone / "plugins" / "mine"
        extra.mkdir(parents=True)
        (extra / "plugin.toml").write_text("default = true\n")
        self.assertEqual(w.run("update"), FAILED)
        self.assertIn("uncommitted changes (plugins/mine/plugin.toml)", w.text())
        self.assertEqual(w.in_use(), self.first)

    def test_an_upstream_branch_deleted_on_the_remote(self):
        w = self.w
        git("push", "-q", "origin", "main:feature", cwd=w.work, env=w.env)
        git("fetch", "-q", cwd=w.clone, env=w.env)
        git("checkout", "-q", "-b", "feature", "--track", "origin/feature", cwd=w.clone, env=w.env)
        self.assertEqual(w.install("--no-path"), 0, w.text())
        git("push", "-q", "origin", "--delete", "feature", cwd=w.work, env=w.env)
        self.assertEqual(w.run("update"), FAILED)
        self.assertIn("follows feature on origin, and origin no longer has it", w.text())
        self.assertIn("switch main", w.text())
        self.assertNotIn("up to date", w.text())

    def test_a_clone_on_a_retired_branch_moves_to_the_one_that_took_over(self):
        w = self.w
        git("push", "-q", "origin", "main:frozen", cwd=w.work, env=w.env)
        git("fetch", "-q", cwd=w.clone, env=w.env)
        git("checkout", "-q", "-b", "frozen", "--track", "origin/frozen", cwd=w.clone, env=w.env)
        self.assertEqual(w.install("--no-path"), 0, w.text())
        new = w.push("two")
        with unittest.mock.patch.dict(source.RETIRED, {"frozen": "main"}, clear=True):
            self.assertEqual(w.run("update", "--check"), 0, w.text())
            self.assertIn("would switch the clone to main", w.text())
            self.assertEqual(git("rev-parse", "--abbrev-ref", "HEAD", cwd=w.clone, env=w.env), "frozen")
            self.assertEqual(w.run("update"), 0, w.text())
        self.assertIn("frozen is frozen and H7 now moves on main: switched the clone", w.text())
        self.assertEqual(git("rev-parse", "--abbrev-ref", "HEAD", cwd=w.clone, env=w.env), "main")
        self.assertEqual(w.head(), new)
        self.assertEqual(w.state()["branch"], "main")
        self.assertEqual(w.state()["commit"], new)

    def test_a_clone_with_changes_stays_on_a_retired_branch(self):
        w = self.w
        git("push", "-q", "origin", "main:frozen", cwd=w.work, env=w.env)
        git("fetch", "-q", cwd=w.clone, env=w.env)
        git("checkout", "-q", "-b", "frozen", "--track", "origin/frozen", cwd=w.clone, env=w.env)
        self.assertEqual(w.install("--no-path"), 0, w.text())
        (w.clone / "marker.txt").write_text("mine\n")
        with unittest.mock.patch.dict(source.RETIRED, {"frozen": "main"}, clear=True):
            w.run("update")
        self.assertIn("so it stays on frozen", w.text())
        self.assertIn("switch main", w.text())
        self.assertEqual(git("rev-parse", "--abbrev-ref", "HEAD", cwd=w.clone, env=w.env), "frozen")
        self.assertEqual(w.state()["branch"], "frozen")

    def test_an_update_during_a_turn_switches_after_the_turn_ends(self):
        w = self.w
        w.server.write_text("listening")
        busy = w.server.with_name("busy.txt")
        busy.write_text("fix the tests: a turn is running (Bash cargo test)")
        new = w.push("two")
        name = f"0.2.0-{new[:7]}"
        done: list[int] = []
        updating = threading.Thread(target=lambda: done.append(w.run("update")))
        updating.start()
        try:
            # Staged and self-tested, the update waits: nothing stopped or switched.
            deadline = time.time() + 20
            while "  fix the tests: a turn is running (Bash cargo test)" not in w.out and time.time() < deadline:
                time.sleep(0.05)
            self.assertIn(f"H7 {name} is ready. It switches once these are done (to switch at once: Ctrl+C, then run the same command with --now):", w.out)
            self.assertTrue((w.home / "versions" / name).is_dir())
            self.assertEqual(w.server.read_text(), "listening")
            self.assertEqual(w.in_use(), self.first)
        finally:
            # The turn ends.
            busy.unlink()
            updating.join(30)
        self.assertEqual(done, [0], w.text())
        self.assertEqual(w.in_use(), name)
        self.assertEqual(w.server.read_text(), "gone")
        # The new h7 waited and stopped the server; the old one was not needed.
        self.assertIn(f"h7 stop --when-idle --update {name} {name}", w.log_lines())
        self.assertNotIn(f"h7 stop {self.first}", w.log_lines())

    def test_ctrl_c_while_an_update_waits_switches_nothing(self):
        w = self.w
        w.server.write_text("listening")
        w.push("two")
        with unittest.mock.patch.object(w.system, "follow", side_effect=KeyboardInterrupt):
            self.assertEqual(w.run("update"), 130, w.text())
        self.assertEqual(w.out[-1], "stopped: nothing was switched, H7 stays on the old version")
        self.assertEqual(w.in_use(), self.first)
        self.assertEqual(w.server.read_text(), "listening")

    def test_now_stops_the_server_without_waiting(self):
        w = self.w
        w.server.write_text("listening")
        w.server.with_name("busy.txt").write_text("fix the tests: a turn is running")
        new = w.push("two")
        self.assertEqual(w.run("update", "--now"), 0, w.text())
        self.assertEqual(w.in_use(), f"0.2.0-{new[:7]}")
        self.assertIn(f"h7 stop {self.first}", w.log_lines())
        self.assertNotIn("is ready", w.text())

    def test_a_thread_title_like_an_old_h7s_refusal_is_shown_and_its_failure_raised(self):
        w = self.w
        w.server.write_text("listening")
        busy = w.server.with_name("busy.txt")
        busy.write_text("why h7: unknown argument: stop happens")
        w.push("two")
        # The turn never ends: the waiter gives up, and the update with it.
        w.env["FAKE_IDLE_WAIT"] = "1"
        self.assertNotEqual(w.run("update"), 0, w.text())
        self.assertIn("  why h7: unknown argument: stop happens", w.text())
        self.assertIn("waiting for every thread to be idle failed: h7: still busy. Nothing was switched.", w.text())
        self.assertEqual(w.in_use(), self.first)
        self.assertEqual(w.server.read_text(), "listening")

    def test_an_h7_that_cannot_wait_for_idle_threads(self):
        w = self.w
        w.server.write_text("listening")
        # The new h7 is too old to wait: the one in use waits instead.
        new = w.push("nowait")
        name = f"0.2.0-{new[:7]}"
        self.assertEqual(w.run("update"), 0, w.text())
        self.assertIn(f"h7 stop --when-idle --update {name} {self.first}", w.log_lines())
        self.assertNotIn("unknown argument", w.text())
        # Neither can: the server stops at once, as before.
        w.server.write_text("listening")
        w.log.write_text("")
        w.env["FAKE_NOWAIT"] = "1"
        w.push("three")
        self.assertEqual(w.run("update"), 0, w.text())
        self.assertIn(f"h7 stop {name}", w.log_lines())
        self.assertIn("cannot wait for idle threads", w.text())

    def test_an_h7_that_cannot_reach_the_server_leaves_the_wait_to_the_one_in_use(self):
        w = self.w
        w.server.write_text("listening")
        # The new h7 speaks only H7 0.6 and the server is 0.5: the h7 in
        # use waits for its threads and stops it.
        new = w.push("blind")
        name = f"0.2.0-{new[:7]}"
        self.assertEqual(w.run("update"), 0, w.text())
        self.assertEqual(w.in_use(), name)
        self.assertEqual(w.server.read_text(), "gone")
        self.assertIn(f"h7 stop --when-idle --update {name} {self.first}", w.log_lines())
        self.assertNotIn("is not running", w.text())

    def test_a_server_that_will_not_stop(self):
        w = self.w
        w.server.write_text("stuck")
        w.push("two")
        self.assertEqual(w.run("update"), FAILED)
        self.assertIn("did not stop within 30 seconds", w.text())
        self.assertEqual(w.in_use(), self.first)
        self.assertEqual(w.state()["current"], self.first)
        # Once it stops, the update goes ahead without building again.
        w.server.write_text("gone")
        w.log.write_text("")
        self.assertEqual(w.run("update"), 0, w.text())
        self.assertNotIn("build two", w.log_lines())
        self.assertNotEqual(w.in_use(), self.first)

    def test_rollback_and_back(self):
        w = self.w
        w.push("two")
        w.run("update")
        second = w.in_use()
        w.server.write_text("listening")
        w.log.write_text("")
        self.assertEqual(w.run("update", "--rollback"), 0, w.text())
        self.assertEqual(w.in_use(), self.first)
        # It waits for idle threads too, with the h7 it goes back to.
        self.assertEqual(w.log_lines(), [f"h7 stop --when-idle --update {self.first} {self.first}"])
        self.assertEqual((w.state()["current"], w.state()["previous"]), (self.first, [second]))
        self.assertEqual(w.versions(), sorted([self.first, second]))
        self.assertEqual(w.run("update", "--rollback"), 0)
        self.assertEqual(w.in_use(), second)

    def test_a_rollback_to_a_build_that_fails_its_self_test_is_refused(self):
        w = self.w
        w.push("two")
        self.assertEqual(w.run("update"), 0, w.text())
        second = w.in_use()
        # The first build is broken now: it is kept, and nothing switches.
        (w.home / "versions" / self.first / f"h7-server{EXE}").write_text("deaf")
        w.server.write_text("listening")
        self.assertEqual(w.run("update", "--rollback"), FAILED, w.text())
        self.assertIn(f"{self.first} failed its self-test", w.text())
        self.assertIn(f"H7 stays on {second}", w.text())
        self.assertEqual(w.in_use(), second)
        self.assertEqual((w.state()["current"], w.state()["previous"]), (second, [self.first]))
        self.assertEqual(w.versions(), sorted([self.first, second]))
        self.assertEqual(w.server.read_text(), "listening")

    def test_rollback_without_a_previous_version(self):
        w = self.w
        self.assertEqual(w.run("update", "--rollback"), FAILED)
        self.assertIn("no previous version", w.text())

    def test_update_after_rollback_reuses_the_build(self):
        w = self.w
        w.push("two")
        w.run("update")
        w.run("update", "--rollback")
        w.log.write_text("")
        self.assertEqual(w.run("update"), 0, w.text())
        self.assertNotIn("build two", w.log_lines())

    def test_another_update_never_moves_the_clone_during_a_build(self):
        # It fast-forwarded the clone while this one built: the build took
        # the new files under the old commit's name.
        w = self.w
        two = w.push("two")
        building, other_waits = threading.Event(), threading.Event()
        real, calls = w.system.stream, []

        def stream(*args, **kwargs):
            calls.append(1)
            if len(calls) == 1:
                building.set()
                other_waits.wait(10)
            return real(*args, **kwargs)

        w.system.stream = stream
        outs: dict = {"a": [], "b": []}
        codes = {}

        def update(key, say):
            codes[key] = cli.run(["update"], w.system, say, lambda q: False)

        def say_b(line):
            outs["b"].append(line)
            if "waiting for another h7 update" in line:
                other_waits.set()

        a = threading.Thread(target=update, args=("a", outs["a"].append))
        a.start()
        self.assertTrue(building.wait(30))
        three = w.push("three")
        b = threading.Thread(target=update, args=("b", say_b))
        b.start()
        other_waits.wait(10)
        other_waits.set()
        a.join(60)
        b.join(60)
        self.assertEqual(codes, {"a": 0, "b": 0}, outs)
        built_two = w.home / "versions" / f"0.2.0-{two[:7]}" / f"h7-server{EXE}"
        self.assertEqual(built_two.read_text().strip(), "two")
        self.assertEqual(w.in_use(), f"0.2.0-{three[:7]}")
        self.assertEqual(w.state()["previous"], [f"0.2.0-{two[:7]}"])


class _QuietSystem(core.System):
    """Every version passes its self-test; no server runs."""

    def __init__(self):
        super().__init__({})

    def run(self, argv, *args, **kwargs):
        return subprocess.CompletedProcess(argv, 0, f"{Path(argv[0]).stem} 0.1.0\n", "")

    def self_test(self, server, timeout, tmp):
        return True, "h7-server 0.1.0: self-test ok"

    def server_state(self, home):
        return "gone"

    def sleep(self, seconds):
        pass


class PiecesTest(unittest.TestCase):
    def test_pruning_keeps_a_kept_version_spelled_another_way(self):
        # Where case is ignored, previous 0.5.0-RC and a switch to
        # 0.5.0-rc are one folder: it must survive the cleanup.
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp))
            for v in ("0.5.0-RC", "0.4.0", "0.3.0"):
                home.folder(v).mkdir(parents=True)
            if not home.folder("0.5.0-rc").exists():
                self.skipTest("this file system tells case apart")
            self.assertEqual(home.prune({"0.5.0-rc", "0.4.0"}), [])
            self.assertEqual(sorted(p.name for p in home.versions.iterdir()), ["0.4.0", "0.5.0-RC"])

    def test_a_timed_run_ends_even_when_a_program_it_started_keeps_its_output(self):
        # On Windows subprocess.run then waited, with no limit, for the
        # pipe the left-over program holds.
        child = "import subprocess, sys, time; subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(8)']); time.sleep(8)"
        system = core.System(dict(os.environ))
        started = time.monotonic()
        with self.assertRaises(subprocess.TimeoutExpired):
            system.run([sys.executable, "-c", child], timeout=1)
        self.assertLess(time.monotonic() - started, 6)
        done = system.run([sys.executable, "-c", "print('out'); import sys; sys.exit('err')"], timeout=10)
        self.assertEqual((done.returncode, done.stdout.strip(), done.stderr.strip()), (1, "out", "err"))

    def test_a_timed_run_that_is_interrupted_leaves_no_program_running(self):
        started = []

        class Interrupted(subprocess.Popen):
            def __init__(self, *args, **kwargs):
                super().__init__(*args, **kwargs)
                started.append(self)

            def wait(self, timeout=None):
                if len(started) == 1 and not hasattr(self, "_interrupted"):
                    self._interrupted = True
                    raise KeyboardInterrupt
                return super().wait(timeout)

        system = core.System(dict(os.environ))
        with unittest.mock.patch.object(core.subprocess, "Popen", Interrupted):
            with self.assertRaises(KeyboardInterrupt):
                system.run([sys.executable, "-c", "import time; time.sleep(60)"], timeout=30)
        self.assertEqual(len(started), 1)
        self.assertIsNotNone(started[0].poll())

    def test_ctrl_c_stops_a_followed_program_that_says_nothing(self):
        # A waiting `h7 stop --when-idle` is silent until the busy list
        # changes: Ctrl+C must not wait for its next line.
        import _thread

        system = core.System(dict(os.environ))
        child = "import sys, time; print('waiting', flush=True); time.sleep(60); print('late')"
        said: list[str] = []
        started: list[subprocess.Popen] = []
        real = subprocess.Popen

        def popen(*args, **kwargs):
            proc = real(*args, **kwargs)
            started.append(proc)
            return proc

        def say(line: str) -> None:
            said.append(line)
            threading.Timer(0.5, _thread.interrupt_main).start()

        begun = time.monotonic()
        with unittest.mock.patch.object(core.subprocess, "Popen", popen):
            with self.assertRaises(KeyboardInterrupt):
                system.follow([sys.executable, "-c", child], Path.cwd(), say)
        self.assertLess(time.monotonic() - begun, 15)
        self.assertEqual(said, ["waiting"])
        self.assertIsNotNone(started[0].poll())
        # Not interrupted, it passes on every line and the exit code.
        lines: list[str] = []
        code = system.follow([sys.executable, "-c", "print('a'); print('b'); import sys; sys.exit(3)"], Path.cwd(), lines.append)
        self.assertEqual((code, lines), (3, ["a", "b"]))

    def test_no_room_for_a_timed_runs_output_is_a_scratch_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "missing"
            with self.assertRaises(core.ScratchError) as caught:
                core.System(dict(os.environ)).run([sys.executable, "-c", "pass"], timeout=10, scratch=missing)
            self.assertIn(str(missing), str(caught.exception))
            # Made in the folder it is given.
            seen = []
            real = tempfile.TemporaryFile

            def temporary_file(*args, **kwargs):
                seen.append(kwargs.get("dir"))
                return real(*args, **kwargs)

            with unittest.mock.patch.object(core.tempfile, "TemporaryFile", temporary_file):
                done = core.System(dict(os.environ)).run([sys.executable, "-c", "print(1)"], timeout=10, scratch=Path(tmp))
            self.assertEqual((done.returncode, done.stdout.strip()), (0, "1"))
            self.assertEqual(seen, [Path(tmp), Path(tmp)])

    def test_a_bare_program_is_never_taken_from_the_current_folder(self):
        # CreateProcess tries the current folder first: a git.exe or
        # cmd.exe left where `h7 update` runs from ran instead.
        with tempfile.TemporaryDirectory() as tmp:
            here, tools = Path(tmp) / "here", Path(tmp) / "tools"
            here.mkdir()
            tools.mkdir()
            (here / "git.exe").write_text("")
            (tools / "git.exe").write_text("")
            env = {"Path": f".;here;{tools}", "PATHEXT": ".com;.exe"}
            before = os.getcwd()
            os.chdir(here)
            try:
                found = core.find_program("git", env, windows=True)
                with self.assertRaises(FileNotFoundError):
                    core.find_program("nope", env, windows=True)
            finally:
                os.chdir(before)
            self.assertEqual(found, os.path.join(str(tools), "git.exe"))
            cmd = core.find_program("cmd.exe", {"SYSTEMROOT": str(tools)}, windows=True)
            self.assertEqual(cmd, os.path.join(str(tools), "System32", "cmd.exe"))
            self.assertEqual(core.find_program("git", env, windows=False), "git")
            self.assertEqual(core.find_program(str(here / "git.exe"), env, windows=True), str(here / "git.exe"))

    def test_a_failed_self_test_never_deletes_the_version_in_use_by_another_spelling(self):
        # Where case is ignored, 0.5.0-rc is 0.5.0-RC's folder: it was
        # deleted, as its name was not the one in use.
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "home")
            live = home.folder("0.5.0-RC")
            live.mkdir(parents=True)
            if not home.folder("0.5.0-rc").exists():
                self.skipTest("this file system tells case apart")
            for name in ("h7", "h7-server"):
                (live / (name + EXE)).write_text("")
            home.pointer.write_text("0.5.0-RC")

            class Broken(core.System):
                def run(self, *args, **kwargs):
                    return subprocess.CompletedProcess(args, 1, "", "h7-server: broken")

            with self.assertRaises(core.Failure):
                core.self_test(home, core.State(current="0.5.0-RC"), "0.5.0-rc", Broken({}), lambda _: None)
            self.assertTrue((live / ("h7-server" + EXE)).is_file())

    def test_two_updates_never_switch_at_once(self):
        # One update's self-test of X fails while another switches to X: the
        # first must not delete X once it is in use.
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "home")
            for v in ("Y", "X"):
                home.folder(v).mkdir(parents=True)
                make_build(home.folder(v))
            home.link("Y")
            probing, b_waits = threading.Event(), threading.Event()

            class Fake(core.System):
                def __init__(self, passes):
                    super().__init__({})
                    self.passes = passes

                def run(self, argv, *args, **kwargs):
                    return subprocess.CompletedProcess(argv, 0, f"{Path(argv[0]).stem} 0.1.0\n", "")

                def self_test(self, server, timeout, tmp):
                    if not self.passes:
                        probing.set()
                        b_waits.wait(10)
                        return False, "broken"
                    return True, "h7-server 0.1.0: self-test ok"

                def server_state(self, home):
                    return "gone"

                def sleep(self, seconds):
                    pass

            errors = {}

            def update(key, passes, say):
                try:
                    core.switch(home, core.State(current="Y"), "X", Fake(passes), say)
                except core.Failure as e:
                    errors[key] = str(e)

            def say_b(line):
                if "waiting for another h7 update" in line:
                    b_waits.set()

            a = threading.Thread(target=update, args=("a", False, lambda _: None))
            a.start()
            self.assertTrue(probing.wait(10))
            b = threading.Thread(target=update, args=("b", True, say_b))
            b.start()
            b.join(30)
            b_waits.set()
            a.join(30)
            self.assertIn("failed its self-test", errors["a"])
            self.assertTrue(home.complete(home.in_use()), (home.in_use(), errors))

    def test_an_update_lock_held_too_long_fails_clearly(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "home")
            said, caught = [], []

            def other():
                try:
                    with core.Home(home.path).update_lock(said.append, timeout=0.3):
                        caught.append("the lock was taken twice")
                except core.Failure as e:
                    caught.append(str(e))

            with home.update_lock(said.append):
                # The thread that holds it takes it again at once.
                with home.update_lock(said.append, timeout=0):
                    pass
                t = threading.Thread(target=other)
                t.start()
                t.join(10)
            self.assertIn("did not finish within 0.3 seconds", caught[0])
            self.assertIn("waiting for another h7 update", said[0])
            # Released: it is taken at once.
            with home.update_lock(said.append, timeout=0):
                pass

    def test_a_self_test_runs_without_the_users_trace_folder(self):
        env = core.System({"H7_TRACE_DIR": "trace", "PATH": "p"}).scratch_env(Path("t"))
        self.assertNotIn("H7_TRACE_DIR", env)
        self.assertEqual(env["PATH"], "p")

    def test_a_self_test_socket_must_fit(self):
        # A short path that need not exist: the temp folder may be long.
        base = os.path.realpath(os.sep + "t")
        room = core.SOCKET_PATH_MAX - core.SELF_TEST_SOCKET - len(os.fsencode(base)) - 1
        self.assertTrue(core.socket_fits(Path(base) / ("a" * room), windows=False))
        self.assertFalse(core.socket_fits(Path(base) / ("a" * (room + 1)), windows=False))
        self.assertTrue(core.socket_fits(Path(base) / ("a" * (room + 1)), windows=True))

    def test_an_update_with_an_old_state_keeps_the_previous_version(self):
        # Two updates read install.json before either switched: the second
        # must not lose the version the first kept to roll back to.
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "home")
            for v in ("A", "B"):
                home.folder(v).mkdir(parents=True)
                make_build(home.folder(v))
            home.link("A")
            home.save(core.State(current="A"))
            first, second = home.load(), home.load()
            system = _QuietSystem()
            with unittest.mock.patch.object(core, "stop_server", wraps=core.stop_server) as stop:
                core.switch(home, first, "B", system, lambda _: None)
                core.switch(home, second, "B", system, lambda _: None)
            # The second finds B in use: its server keeps running.
            self.assertEqual(stop.call_count, 1)
            self.assertEqual(home.load().previous, ["A"])
            self.assertTrue(home.complete("A"))

    def _home_with(self, tmp: str, *versions: str) -> core.Home:
        home = core.Home(Path(tmp) / "home")
        for v in versions:
            home.folder(v).mkdir(parents=True)
            make_build(home.folder(v))
            (home.folder(v) / f"h7{EXE}").write_text(v)
        return home

    def test_a_switch_that_stopped_half_way_is_done_again_in_full(self):
        # `current` was written (B), install.json was not (still A): the
        # retry must self-test B, stop the server and keep A to go back to.
        for passes in (True, False):
            with self.subTest(passes=passes), tempfile.TemporaryDirectory() as tmp:
                home = self._home_with(tmp, "A", "B")
                home.link("A")
                home.save(core.State(current="A"))
                home.link("B")
                tested = []

                class Fake(_QuietSystem):
                    def self_test(self, server, timeout, tmp):
                        tested.append(server)
                        return (True, "h7-server 0.1.0: self-test ok") if passes else (False, "broken")

                with unittest.mock.patch.object(core, "stop_server") as stop:
                    if passes:
                        core.switch(home, home.load(), "B", Fake(), lambda _: None)
                    else:
                        with self.assertRaises(core.Failure) as caught:
                            core.switch(home, home.load(), "B", Fake(), lambda _: None)
                        self.assertIn("H7 stays on A", str(caught.exception))
                self.assertEqual(len(tested), 1)
                self.assertTrue(home.complete("A"))
                if passes:
                    self.assertEqual(stop.call_count, 1)
                    self.assertEqual((home.in_use(), home.load().current, home.load().previous), ("B", "B", ["A"]))
                else:
                    self.assertEqual(stop.call_count, 0)
                    # bin/ is back on the version it says H7 stays on.
                    self.assertEqual((home.in_use(), home.load().current), ("A", "A"))

    def test_a_version_kept_to_go_back_to_is_replaced_only_by_one_that_passes(self):
        # A, the previous version, has no build.json: an install of A puts
        # a new A in its place. One that fails its self-test must not.
        for passes in (True, False):
            with self.subTest(passes=passes), tempfile.TemporaryDirectory() as tmp:
                home = self._home_with(tmp, "A", "B")
                home.link("B")
                state = core.State(current="B", previous=["A"])
                home.save(state)
                staged = home.staging()
                make_build(staged)
                (staged / f"h7{EXE}").write_text("new A")

                class Fake(_QuietSystem):
                    def self_test(self, server, timeout, tmp):
                        return (True, "h7-server 0.1.0: self-test ok") if passes else (False, "broken")

                if passes:
                    self.assertEqual(core.adopt_tested(home, state, staged, core.Build("A", ""), Fake(), lambda _: None), ("A", True))
                    self.assertEqual((home.folder("A") / f"h7{EXE}").read_text(), "new A")
                else:
                    with self.assertRaises(core.Failure):
                        core.adopt_tested(home, state, staged, core.Build("A", ""), Fake(), lambda _: None)
                    self.assertEqual((home.folder("A") / f"h7{EXE}").read_text(), "A")
                    self.assertTrue(staged.is_dir())

    def test_a_replacement_that_cannot_be_put_in_place_leaves_the_old_folder_whole(self):
        real = core._replace_folder
        for failing in ("aside", "into place", "both"):
            with self.subTest(failing=failing), tempfile.TemporaryDirectory() as tmp:
                home = self._home_with(tmp, "A")
                staged = home.staging()
                make_build(staged)
                (staged / f"h7{EXE}").write_text("new A")
                calls = []

                def replace_folder(src, dst, sleep=time.sleep):
                    calls.append((src, dst))
                    step = {1: "aside", 2: "into place"}.get(len(calls), "back")
                    if step == failing or (failing == "both" and step != "aside"):
                        raise PermissionError(errno.EACCES, "in use", str(src))
                    real(src, dst, sleep)

                with unittest.mock.patch.object(core, "_replace_folder", replace_folder):
                    with self.assertRaises(core.Failure) as caught:
                        home.adopt(staged, core.Build("A", ""))
                if failing == "both":
                    # Not put back: where it is is said.
                    aside = calls[0][1]
                    self.assertIn(str(aside), str(caught.exception))
                    self.assertEqual((aside / f"h7{EXE}").read_text(), "A")
                else:
                    self.assertEqual((home.folder("A") / f"h7{EXE}").read_text(), "A")
                    self.assertTrue(home.complete("A"))
                    self.assertEqual([p for p in home.versions.iterdir() if p.name.startswith(".discarded")], [])

    def test_a_replaced_folder_windows_will_not_delete_yet_goes_with_the_next_prune(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = self._home_with(tmp, "A")
            staged = home.staging()
            make_build(staged)
            (staged / f"h7{EXE}").write_text("new A")
            with unittest.mock.patch.object(core.shutil, "rmtree"):
                self.assertEqual(home.adopt(staged, core.Build("A", "")), "A")
            self.assertEqual((home.folder("A") / f"h7{EXE}").read_text(), "new A")
            self.assertEqual(home.prune({"A"}), [])
            self.assertEqual([p.name for p in home.versions.iterdir()], ["A"])

    def test_a_self_test_takes_only_what_a_working_build_says(self):
        cases = [
            ("h7-server usage: h7-server [serve]", "h7 0.5.0", "h7-server 0.5.0: self-test ok", "did not say its version"),
            ("h7-server 0.5.0", "h7 usage", "h7-server 0.5.0: self-test ok", "did not say its version"),
            ("h7-server 0.5.0", "h7 0.4.0", "h7-server 0.5.0: self-test ok", "its h7 is 0.4.0 and its h7-server 0.5.0"),
            ("h7-server 0.5.0", "h7 0.5.0", "h7-server 0.4.0: self-test ok", "its self-test 0.4.0"),
            # A nightly's or a preview's h7 may say more; a testkit build's
            # h7-server says so.
            ("h7-server 0.5.0+testkit", "h7 0.5.0-nightly.20261219", "h7-server 0.5.0: self-test ok", None),
        ]
        for server_says, h7_says, test_says, why in cases:
            with self.subTest(server=server_says, h7=h7_says), tempfile.TemporaryDirectory() as tmp:
                home = self._home_with(tmp, "A", "B")
                home.link("A")

                class Fake(_QuietSystem):
                    def run(self, argv, *args, **kwargs):
                        said = server_says if Path(argv[0]).stem == "h7-server" else h7_says
                        return subprocess.CompletedProcess(argv, 0, said + "\n", "")

                    def self_test(self, server, timeout, tmp):
                        return True, test_says

                state = core.State(current="A")
                if why is None:
                    core.self_test(home, state, "B", Fake(), lambda _: None)
                    continue
                with self.assertRaises(core.Failure) as caught:
                    core.self_test(home, state, "B", Fake(), lambda _: None)
                self.assertIn(why, str(caught.exception))

    def test_a_self_test_that_only_mentions_self_test_ok_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            system = core.System(dict(os.environ))
            for says, passes in [
                ("h7-server: self-test ok is not what I do", False),
                ("starting\\nh7-server 0.5.0: self-test ok", True),
            ]:
                scratch = system.scratch(Path(tmp))
                try:
                    passed, _ = system.self_test([sys.executable, "-c", f"print('{says}')"], 30, scratch)
                finally:
                    shutil.rmtree(scratch, ignore_errors=True)
                self.assertEqual(passed, passes, says)

    def test_an_update_never_deletes_what_another_is_building(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "home")
            for v in ("A",):
                home.folder(v).mkdir(parents=True)
                make_build(home.folder(v))
            home.link("A")
            home.save(core.State(current="A"))
            building, other_waits = threading.Event(), threading.Event()

            class Slow:
                def describe(self):
                    return core.Build("0.3.0", "c" * 40)

                def stage(self, folder, say):
                    building.set()
                    other_waits.wait(10)
                    make_build(folder)
                    return core.Build("0.3.0", "c" * 40)

            errors = []

            def build():
                try:
                    cli.deploy(home, home.load(), Slow(), _QuietSystem(), lambda _: None, 1.0)
                except Exception as e:  # noqa: BLE001
                    errors.append(repr(e))

            def say_other(line):
                if "waiting for another h7 update" in line:
                    other_waits.set()

            t = threading.Thread(target=build)
            t.start()
            self.assertTrue(building.wait(10))
            # This switch (a rollback to A) waits for the build: its prune
            # must not delete the staging folder the build is going into.
            core.switch(home, home.load(), "A", _QuietSystem(), say_other)
            other_waits.set()
            t.join(30)
            self.assertEqual(errors, [])
            built = core.Build("0.3.0", "c" * 40).name
            self.assertEqual(home.in_use(), "A")
            self.assertEqual(home.load().previous, [built])
            self.assertTrue(home.complete(built))

    def test_two_updates_to_one_build_stop_the_server_once(self):
        # Both read install.json before either switched: the second must
        # find the build in use, not stop the server it just started.
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "home")
            home.folder("A").mkdir(parents=True)
            make_build(home.folder("A"))
            home.link("A")
            home.save(core.State(current="A"))
            building, other_waits = threading.Event(), threading.Event()
            built = core.Build("0.3.0", "c" * 40)

            class Slow:
                def describe(self):
                    return built

                def stage(self, folder, say):
                    building.set()
                    other_waits.wait(10)
                    make_build(folder)
                    return built

            first, second = home.load(), home.load()
            said, errors = [], []

            def update(state, say):
                try:
                    cli.deploy(home, state, Slow(), _QuietSystem(), say, 1.0)
                except Exception as e:  # noqa: BLE001
                    errors.append(repr(e))

            def say_second(line):
                said.append(line)
                if "waiting for another h7 update" in line:
                    other_waits.set()

            with unittest.mock.patch.object(core, "stop_server", wraps=core.stop_server) as stop:
                a = threading.Thread(target=update, args=(first, lambda _: None))
                a.start()
                self.assertTrue(building.wait(10))
                b = threading.Thread(target=update, args=(second, say_second))
                b.start()
                b.join(30)
                a.join(30)
            self.assertEqual(errors, [])
            self.assertEqual(stop.call_count, 1)
            self.assertIn(f"{built.name} is installed already; h7-server keeps running", said)
            state = home.load()
            self.assertEqual((home.in_use(), state.current, state.previous), (built.name, built.name, ["A"]))

    def test_a_home_that_cannot_be_locked_fails_at_once(self):
        # Not another update: no lock works there (a file system without
        # locks). It used to wait five minutes, then blame another update.
        target = "msvcrt.locking" if WINDOWS else "fcntl.flock"
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "home")
            said = []
            started = time.monotonic()
            with unittest.mock.patch(target, side_effect=OSError(errno.ENOLCK, "No locks available")):
                with self.assertRaises(core.Failure) as caught:
                    with home.update_lock(said.append, timeout=30):
                        pass
            self.assertIn("cannot lock", str(caught.exception))
            self.assertLess(time.monotonic() - started, 5)
            self.assertEqual(said, [])

    def test_no_room_for_the_self_tests_output_keeps_the_build(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "home")
            for v in ("A", "B"):
                home.folder(v).mkdir(parents=True)
                make_build(home.folder(v))
            home.link("A")

            class Full(core.System):
                def run(self, argv, *args, **kwargs):
                    return subprocess.CompletedProcess(argv, 0, f"{Path(argv[0]).stem} 0.1.0\n", "")

                def scratch(self, home):
                    tmp = super().scratch(home)
                    # out.txt cannot be made (as on a full disk).
                    (tmp / "out.txt").mkdir()
                    return tmp

            with self.assertRaises(core.Failure) as caught:
                core.self_test(home, core.State(current="A"), "B", Full({}), lambda _: None)
            self.assertIn("cannot self-test B", str(caught.exception))
            self.assertIn("H7 stays on A", str(caught.exception))
            self.assertTrue(home.complete("B"))

    def test_no_room_for_the_version_checks_output_keeps_the_build(self):
        # The system temp folder is full; the version check's output went
        # there, and the build was taken for broken and deleted.
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "home")
            for v in ("A", "B"):
                home.folder(v).mkdir(parents=True)
                make_build(home.folder(v))
            home.link("A")

            class Real(core.System):
                def tool(self, folder, name):
                    return [sys.executable, "-c", f"print('{name} x')"]

            full = OSError(errno.ENOSPC, "No space left on device")
            with unittest.mock.patch.object(core.tempfile, "TemporaryFile", side_effect=full):
                with self.assertRaises(core.Failure) as caught:
                    core.self_test(home, core.State(current="A"), "B", Real({}), lambda _: None)
            self.assertIn("cannot self-test B", str(caught.exception))
            self.assertIn("No space left", str(caught.exception))
            self.assertTrue(home.complete("B"))

    def test_a_new_build_is_renamed_in_once_nothing_holds_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            staged, target = Path(tmp) / ".staging", Path(tmp) / "v1"
            staged.mkdir()
            (staged / "h7").write_text("one")
            real = os.replace
            held = [2]
            waits = []

            def replace(src, dst):
                if held[0]:
                    held[0] -= 1
                    raise PermissionError(5, "Access is denied")
                real(src, dst)

            with unittest.mock.patch.object(core.os, "replace", replace):
                core._replace_folder(staged, target, waits.append)
            self.assertEqual((target / "h7").read_text(), "one")
            self.assertEqual(len(waits), 2)

            held[0] = 100
            (staged).mkdir()
            with unittest.mock.patch.object(core.os, "replace", replace):
                with self.assertRaises(PermissionError):
                    core._replace_folder(staged, Path(tmp) / "v2", waits.append)
            self.assertLess(sum(waits), 10)

    def test_built_from_names_the_tree(self):
        # A BUILT_FROM entry that is not in the tree would let new files in
        # a real build input go unnoticed.
        for entry in source.BUILT_FROM:
            self.assertTrue((REPO / entry).exists(), entry)

    def test_workspace_version(self):
        text = (REPO / "Cargo.toml").read_text(encoding="utf-8")
        self.assertRegex(workspace_version(text) or "", r"^\d+\.\d+\.\d+")
        self.assertEqual(workspace_version('[package]\nversion = "9"\n[workspace.package]\nversion = "1.2.3"\n'), "1.2.3")
        self.assertIsNone(workspace_version('[package]\nversion = "9"\n'))

    def test_user_path_is_appended_once_and_never_cut(self):
        long = ";".join(f"C:\\very\\long\\folder\\number{i}" for i in range(80))
        reg = FakeRegistry(long, kind=2)
        bin_dir = Path("C:/Users/x/.h7/bin")
        self.assertTrue(core.add_to_user_path(bin_dir, reg))
        self.assertTrue(reg.value.startswith(long + ";"))
        self.assertGreater(len(reg.value), 1024)
        self.assertFalse(core.add_to_user_path(bin_dir, reg))
        self.assertEqual(reg.writes, 1)
        empty = FakeRegistry(None)
        core.add_to_user_path(bin_dir, empty)
        self.assertEqual(empty.value, str(bin_dir))

    @unittest.skipUnless(WINDOWS, "the user's Path in the registry")
    def test_new_terminals_are_checked_against_the_registry(self):
        # The PATH a new terminal gets is read from the registry, not from the
        # PATH this runs with: a program started before the install (VS Code,
        # an app launcher) keeps its old PATH, and its terminals have no h7.
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "h7 home")
            home.bin.mkdir(parents=True)

            class Machine(FakeRegistry):
                def get_system_path(self):
                    return "C:\\Windows\\System32"

            def run(env, value=None):
                reg = Machine(value)
                out: list[str] = []
                system = core.System(dict(env, PATHEXT=".COM;.EXE;.BAT;.CMD"))
                system.registry = lambda: reg  # type: ignore[method-assign]
                cli.put_on_path(home, system, out.append, lambda q: True, True, False)
                return reg, "\n".join(out)

            # bin with no launcher: said, not "added" and done.
            reg, out = run({"PATH": "C:\\Windows"})
            self.assertEqual(reg.value, str(home.bin))
            self.assertIn("a new terminal would still not find h7", out)

            (home.bin / "h7.cmd").write_text("")
            # Run from VS Code, whose PATH predates the install.
            reg, out = run({"PATH": "C:\\Windows", "TERM_PROGRAM": "vscode"})
            self.assertIn(f"new terminals run h7 from {home.bin}", out)
            self.assertIn("quit VS Code (every window) and start it again", out)
            # The same when bin was on the user's Path already.
            reg, out = run({"PATH": "C:\\Windows", "TERM_PROGRAM": "vscode"}, f"C:\\Tools;{home.bin}")
            self.assertEqual(reg.writes, 0)
            self.assertIn("is on your PATH", out)
            self.assertIn("quit VS Code", out)
            # Windows Terminal: a new tab rereads it.
            _, out = run({"PATH": "C:\\Windows", "WT_SESSION": "x"})
            self.assertIn("open a new Windows Terminal tab", out)
            _, out = run({"PATH": "C:\\Windows"})
            self.assertIn("open a new terminal window", out)
            # A terminal that has it already: nothing to do.
            _, out = run({"PATH": f"C:\\Windows;{home.bin}", "TERM_PROGRAM": "vscode"})
            self.assertIn(f"new terminals run h7 from {home.bin}", out)
            self.assertNotIn("VS Code", out)

    def test_new_terminal_path_is_the_machines_then_the_users(self):
        class Machine(FakeRegistry):
            def get_system_path(self):
                return "C:\\Windows"

        self.assertEqual(core.new_terminal_path(Machine("C:\\Tools")), "C:\\Windows;C:\\Tools")
        self.assertEqual(core.new_terminal_path(FakeRegistry("C:\\Tools")), "C:\\Tools")
        self.assertEqual(core.new_terminal_path(FakeRegistry(None)), "")

    def test_the_first_h7_on_a_path_is_found(self):
        with tempfile.TemporaryDirectory() as tmp:
            old, new = Path(tmp) / "old", Path(tmp) / "new"
            old.mkdir()
            new.mkdir()
            (new / "h7").write_text("")
            if not WINDOWS:
                self.assertEqual(core.first_on_path("h7", f"{old}:{new}", windows=False), new / "h7")
            (old / "h7.exe").write_text("")
            (new / "h7.cmd").write_text("")
            found = core.first_on_path("h7", f"{old};{new}", windows=True, pathext=".exe;.cmd")
            self.assertEqual(str(found).lower(), str(old / "h7.exe").lower())
            self.assertIsNone(core.first_on_path("h7", "", windows=False))

    def test_pipe_name_strips_the_long_path_prefix(self):
        self.assertRegex(core.pipe_name(Path(".")), r"^h7-[0-9a-f]{12}$")

    def test_the_build_runs_devtools_scripts_or_an_older_clone_s_scripts(self):
        with tempfile.TemporaryDirectory() as tmp:
            clone = Path(tmp)
            old = core.System().build_command(clone)
            (clone / "devtools" / "scripts").mkdir(parents=True)
            new = core.System().build_command(clone)
        if WINDOWS:
            self.assertEqual(old[-1], "scripts\\build.cmd")
            self.assertEqual(new[-1], "devtools\\scripts\\build.cmd")
        else:
            self.assertEqual(old, ["bash", "scripts/build"])
            self.assertEqual(new, ["bash", "devtools/scripts/build"])

    def test_no_server_on_a_fresh_home(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(core.System().server_state(Path(tmp)), "gone")
            self.assertEqual(core.System().server_state(Path(tmp) / "missing"), "gone")

    def test_a_server_still_holding_its_lock_is_closing(self):
        with tempfile.TemporaryDirectory() as tmp:
            lock = Path(tmp) / "server.lock"
            lock.write_bytes(b"")
            self.assertEqual(core.System().server_state(Path(tmp)), "gone")
            with open(lock, "r+b") as held:
                if WINDOWS:
                    import msvcrt

                    msvcrt.locking(held.fileno(), msvcrt.LK_NBLCK, 1)
                else:
                    import fcntl

                    fcntl.flock(held.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
                self.assertEqual(core.System().server_state(Path(tmp)), "closing")
                self.assertEqual(core.System().server_state(Path(tmp)), "closing")
            self.assertEqual(core.System().server_state(Path(tmp)), "gone")

    def test_a_06_server_holding_its_store_lock_is_listening(self):
        # An H7 0.6 server listens on endpoints of its own; its store's lock
        # says it runs until it exits.
        with tempfile.TemporaryDirectory() as tmp:
            lock = Path(tmp) / core.STORE_LOCK
            lock.parent.mkdir(parents=True)
            lock.write_bytes(b"")
            self.assertEqual(core.System().server_state(Path(tmp)), "gone")
            with open(lock, "r+b") as held:
                if WINDOWS:
                    import msvcrt

                    msvcrt.locking(held.fileno(), msvcrt.LK_NBLCK, 1)
                else:
                    import fcntl

                    fcntl.flock(held.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
                self.assertEqual(core.System().server_state(Path(tmp)), "listening")
            self.assertEqual(core.System().server_state(Path(tmp)), "gone")

    @unittest.skipIf(WINDOWS, "a Unix socket")
    def test_a_listening_socket_is_seen(self):
        with tempfile.TemporaryDirectory() as tmp:
            sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            sock.bind(os.path.join(os.path.realpath(tmp), "h7.sock"))
            sock.listen(1)
            self.assertEqual(core.System().server_state(Path(tmp)), "listening")
            sock.close()
            # A socket nobody answers on, and no lock: left from a crash.
            self.assertEqual(core.System().server_state(Path(tmp)), "gone")

    @unittest.skipUnless(WINDOWS, "a named pipe")
    def test_a_listening_pipe_is_seen(self):
        import ctypes
        from ctypes import wintypes

        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.CreateNamedPipeW.restype = wintypes.HANDLE
        kernel32.CreateNamedPipeW.argtypes = [wintypes.LPCWSTR] + [wintypes.DWORD] * 6 + [wintypes.LPVOID]
        with tempfile.TemporaryDirectory() as tmp:
            name = "\\\\.\\pipe\\" + core.pipe_name(Path(tmp))
            handle = kernel32.CreateNamedPipeW(name, 3, 0, 1, 512, 512, 0, None)
            self.assertNotEqual(handle, wintypes.HANDLE(-1).value)
            try:
                self.assertEqual(core.System().server_state(Path(tmp)), "listening")
            finally:
                kernel32.CloseHandle(handle)
            self.assertEqual(core.System().server_state(Path(tmp)), "gone")

    @unittest.skipUnless(WINDOWS, "a cmd.exe launcher")
    def test_the_windows_launcher_runs_the_current_version(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "a home")
            for name in ("0.1.0-aaaaaaa", "0.2.0-bbbbbbb"):
                folder = home.folder(name)
                folder.mkdir(parents=True)
                # cmd.exe, renamed: `h7 /c exit 7` exits 7.
                shutil.copy(Path(os.environ["SYSTEMROOT"]) / "System32" / "cmd.exe", folder / "h7.exe")
                (folder / "h7-server.exe").write_text("")
            home.link("0.2.0-bbbbbbb")
            run = lambda *a: subprocess.run(  # noqa: E731
                [str(home.bin / "h7.cmd"), *a], capture_output=True, text=True, creationflags=NO_WINDOW,
                stdin=subprocess.DEVNULL,
            )
            done = run("/c", "echo %CD% & exit 7")
            self.assertEqual(done.returncode, 7, done.stderr)
            home.link("0.1.0-aaaaaaa")
            self.assertEqual(home.in_use(), "0.1.0-aaaaaaa")
            self.assertEqual(run("/c", "exit 3").returncode, 3)

    @unittest.skipUnless(WINDOWS, "a cmd.exe launcher")
    def test_the_windows_launcher_sets_a_home_that_is_not_the_default(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "100% home")
            folder = home.folder("0.2.0-bbbbbbb")
            folder.mkdir(parents=True)
            shutil.copy(Path(os.environ["SYSTEMROOT"]) / "System32" / "cmd.exe", folder / "h7.exe")
            (folder / "h7-server.exe").write_text("")
            home.link("0.2.0-bbbbbbb")
            env = {k: v for k, v in os.environ.items() if k.upper() != "H7_HOME"}
            run = lambda env: subprocess.run(  # noqa: E731
                [str(home.bin / "h7.cmd"), "/c", "echo [%H7_HOME%]"], capture_output=True, text=True,
                creationflags=NO_WINDOW, stdin=subprocess.DEVNULL, env=env,
            )
            self.assertEqual(run(env).stdout.strip(), f"[{home.path}]")
            self.assertEqual(run({**env, "H7_HOME": "C:\\elsewhere"}).stdout.strip(), "[C:\\elsewhere]")

    @unittest.skipIf(WINDOWS, "an sh launcher")
    def test_the_sh_launcher_runs_the_current_version_with_its_home(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "it's home")
            for name in ("0.1.0-aaaaaaa", "0.2.0-bbbbbbb"):
                folder = home.folder(name)
                folder.mkdir(parents=True)
                (folder / "h7").write_text(f'#!/bin/sh\necho "{name} $H7_HOME $*"\n')
                (folder / "h7").chmod(0o755)
                (folder / "h7-server").write_text("")
            home.link("0.2.0-bbbbbbb")
            env = {k: v for k, v in os.environ.items() if k != "H7_HOME"}
            run = lambda env: subprocess.run(  # noqa: E731
                [str(home.bin / "h7"), "a b", "c"], capture_output=True, text=True, stdin=subprocess.DEVNULL, env=env,
            )
            self.assertEqual(run(env).stdout.strip(), f"0.2.0-bbbbbbb {home.path} a b c")
            home.link("0.1.0-aaaaaaa")
            self.assertEqual(run({**env, "H7_HOME": "/elsewhere"}).stdout.strip(), "0.1.0-aaaaaaa /elsewhere a b c")

    def test_the_default_home_keeps_plain_launchers(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "h")
            folder = home.folder("0.2.0-bbbbbbb")
            folder.mkdir(parents=True)
            make_build(folder)
            with unittest.mock.patch.object(core, "default_home", lambda: home.path):
                home.link("0.2.0-bbbbbbb")
            if WINDOWS:
                self.assertNotIn("H7_HOME", (home.bin / "h7.cmd").read_text())
                self.assertNotIn("H7_HOME", (home.bin / "h7").read_text())
            else:
                self.assertTrue((home.bin / "h7").is_symlink())


    @unittest.skipUnless(WINDOWS, "a cmd.exe launcher")
    def test_a_launcher_rewritten_while_its_exe_runs_runs_nothing_more(self):
        # h7 update runs through bin\\h7.cmd and may rewrite it: cmd.exe
        # then reads on in the new file from where it was in the old one.
        with tempfile.TemporaryDirectory() as tmp:
            home = core.Home(Path(tmp) / "a home")
            folder = home.folder("0.2.0-bbbbbbb")
            folder.mkdir(parents=True)
            shutil.copy(Path(os.environ["SYSTEMROOT"]) / "System32" / "cmd.exe", folder / "h7.exe")
            (folder / "h7-server.exe").write_text("")
            home.link("0.2.0-bbbbbbb")
            shim = home.bin / "h7.cmd"
            longer = Path(tmp) / "longer.cmd"
            # Another launcher: whatever lies where cmd.exe was must not run.
            longer.write_bytes(b"@echo off\r\n" + b"".join(b"echo LEAK%d\r\n" % i for i in range(60)))
            rewrite = Path(tmp) / "rewrite.cmd"
            rewrite.write_text(f'@copy /y "{longer}" "{shim}" >nul\r\n')
            done = subprocess.run(
                [str(shim), "/c", f"{rewrite} & exit 5"], capture_output=True, text=True,
                creationflags=NO_WINDOW, stdin=subprocess.DEVNULL,
            )
            self.assertEqual(shim.read_bytes(), longer.read_bytes())
            self.assertNotIn("LEAK", done.stdout + done.stderr)
            self.assertEqual(done.returncode, 5, done.stdout + done.stderr)


class InstallScriptTest(unittest.TestCase):
    """``python install.py`` as the user runs it, with the real System and
    a stub build."""

    def test_install_py(self):
        with tempfile.TemporaryDirectory() as tmp:
            w = World(Path(tmp))
            env = dict(w.env)
            done = subprocess.run(
                [sys.executable, str(REPO / "install.py"), "--clone", str(w.clone), "--home", str(w.home), "--no-path"],
                env=env, capture_output=True, text=True, creationflags=NO_WINDOW, stdin=subprocess.DEVNULL,
            )
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertIn("installed h7 0.2.0", done.stdout)
            self.assertIn("left your PATH alone", done.stdout)
            state = json.loads((w.home / "install.json").read_text())
            self.assertEqual(state["commit"], w.head())

    def test_standalone_install_py_updates_its_clone(self):
        # Run again, install.py on its own builds what its branch has now,
        # not the checkout of the first run.
        import importlib.util

        spec = importlib.util.spec_from_file_location("h7_install_script", REPO / "install.py")
        script = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(script)
        with tempfile.TemporaryDirectory() as tmp:
            w = World(Path(tmp))
            src = w.home / "src"
            git("clone", "-q", str(w.remote), str(src), cwd=w.root, env=w.env)
            with unittest.mock.patch.dict(os.environ, w.env, clear=True):
                new = w.push("two")
                with contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(script.clone_standalone(w.home, "main"), src)
                self.assertEqual(git("rev-parse", "HEAD", cwd=src, env=w.env), new)
                # --branch must be the clone's branch.
                with self.assertRaises(SystemExit) as refused:
                    script.clone_standalone(w.home, "other", True)
                self.assertIn("not other", str(refused.exception))
                # Local changes are refused, as h7 update refuses them.
                w.push("three")
                (src / "marker.txt").write_text("mine\n")
                with contextlib.redirect_stdout(io.StringIO()):
                    with self.assertRaises(SystemExit) as dirty:
                        script.clone_standalone(w.home, "main", True)
                self.assertIn("uncommitted changes", str(dirty.exception))
                self.assertEqual(git("rev-parse", "HEAD", cwd=src, env=w.env), new)

    def test_standalone_install_py_never_moves_its_clone_during_an_update(self):
        # An h7 update holds the lock while it builds <home>/src.
        import importlib.util

        spec = importlib.util.spec_from_file_location("h7_install_script_lock", REPO / "install.py")
        script = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(script)
        with tempfile.TemporaryDirectory() as tmp:
            w = World(Path(tmp))
            src = w.home / "src"
            git("clone", "-q", str(w.remote), str(src), cwd=w.root, env=w.env)
            first = git("rev-parse", "HEAD", cwd=src, env=w.env)
            with unittest.mock.patch.dict(os.environ, w.env, clear=True):
                new = w.push("two")
                out, done = io.StringIO(), threading.Event()

                def refresh():
                    script.clone_standalone(w.home, "main")
                    done.set()

                with contextlib.redirect_stdout(out):
                    with core.Home(w.home).update_lock(lambda _: None):
                        t = threading.Thread(target=refresh)
                        t.start()
                        deadline = time.monotonic() + 10
                        while "waiting for an h7 update" not in out.getvalue() and time.monotonic() < deadline:
                            time.sleep(0.05)
                        self.assertIn("waiting for an h7 update", out.getvalue())
                        self.assertFalse(done.is_set())
                        self.assertEqual(git("rev-parse", "HEAD", cwd=src, env=w.env), first)
                    t.join(30)
                self.assertTrue(done.is_set())
                self.assertEqual(git("rev-parse", "HEAD", cwd=src, env=w.env), new)

    def test_standalone_install_py_leaves_a_retired_branch(self):
        import importlib.util

        spec = importlib.util.spec_from_file_location("h7_install_script_retired", REPO / "install.py")
        script = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(script)
        with tempfile.TemporaryDirectory() as tmp:
            w = World(Path(tmp))
            git("push", "-q", "origin", "main:frozen", cwd=w.work, env=w.env)
            src = w.home / "src"
            git("clone", "-q", "-b", "frozen", str(w.remote), str(src), cwd=w.root, env=w.env)
            with unittest.mock.patch.dict(os.environ, w.env, clear=True), \
                    unittest.mock.patch.dict(script.RETIRED, {"frozen": "main"}, clear=True):
                new = w.push("two")
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    self.assertEqual(script.clone_standalone(w.home, "main"), src)
                self.assertIn("switched", out.getvalue())
                self.assertEqual(git("rev-parse", "--abbrev-ref", "HEAD", cwd=src, env=w.env), "main")
                self.assertEqual(git("rev-parse", "HEAD", cwd=src, env=w.env), new)

    def test_install_py_help(self):
        done = subprocess.run(
            [sys.executable, str(REPO / "install.py"), "--help"],
            capture_output=True, text=True, creationflags=NO_WINDOW, stdin=subprocess.DEVNULL,
        )
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("python install.py", done.stdout)


if __name__ == "__main__":
    unittest.main()
