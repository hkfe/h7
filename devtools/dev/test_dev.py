"""`h7 dev`, devtools/dev/dev.py: homes, plugin copies, the watcher's
decisions. No cargo, no server, no window: builds, starts and stops are
stand-ins."""

import argparse
import hashlib
import importlib.util
import io
import os
import re
import subprocess
import sys
import tempfile
import time
import unittest
import unittest.mock
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "devtools" / "dev" / "dev.py"

spec = importlib.util.spec_from_file_location("h7_dev", SCRIPT)
dev = importlib.util.module_from_spec(spec)
spec.loader.exec_module(dev)


class Temp(unittest.TestCase):
    def setUp(self):
        self._dir = tempfile.TemporaryDirectory()
        self.tmp = Path(self._dir.name)

    def tearDown(self):
        self._dir.cleanup()


class HomeTest(Temp):
    def test_the_dev_home_is_apart_from_the_real_one(self):
        user = self.tmp
        self.assertEqual(dev.dev_home(user, None), user / ".h7-dev")
        self.assertEqual(dev.dev_home(user, "b"), user / ".h7-dev-b")
        self.assertEqual(dev.real_home({}, user), user / ".h7")
        self.assertEqual(dev.real_home({"H7_HOME": str(user / "x")}, user), user / "x")
        self.assertEqual(dev.real_home({"H7_HOME": ""}, user), user / ".h7")

    def test_the_first_run_copies_the_config_and_trust_only(self):
        real = self.tmp / "real"
        real.mkdir()
        (real / "config.toml").write_text("a = 1\n")
        (real / "trusted.json").write_text("{}")
        (real / "server-key").write_text("secret")
        (real / "scripts").mkdir()
        before = sorted(p.name for p in real.iterdir())
        home = self.tmp / "dev"
        self.assertEqual(dev.setup_home(home, real), ["config.toml", "trusted.json"])
        self.assertFalse((home / "server-key").exists())
        self.assertFalse((home / "scripts").exists())
        # Later runs keep the dev home's own copies.
        (home / "config.toml").write_text("a = 2\n")
        self.assertEqual(dev.setup_home(home, real), [])
        self.assertEqual((home / "config.toml").read_text(), "a = 2\n")
        self.assertEqual(sorted(p.name for p in real.iterdir()), before)
        self.assertEqual((real / "config.toml").read_text(), "a = 1\n")

    def test_it_refuses_the_real_home_and_any_home_sharing_it(self):
        real = self.tmp / "real"
        real.mkdir()
        for dev_home in (real, real / "dev", self.tmp):
            with self.assertRaises(SystemExit):
                dev.setup_home(dev_home, real)
        dev.guard(self.tmp / "real-dev", real)

    def test_the_default_home_is_guarded_even_with_h7_home_set(self):
        user = self.tmp
        (user / ".h7").mkdir()
        with self.assertRaises(SystemExit):
            dev.guard(user / ".h7", user / "elsewhere", user / ".h7")

    def test_a_link_inside_the_dev_home_is_refused(self):
        home = self.tmp / "dev"
        home.mkdir()
        outside = self.tmp / "outside"
        outside.mkdir()
        try:
            os.symlink(outside, home / "bin", target_is_directory=True)
        except (OSError, NotImplementedError):
            self.skipTest("no symlinks here")
        with self.assertRaises(SystemExit):
            dev.guard(home, self.tmp / "real")

    def test_a_link_to_the_real_home_is_refused(self):
        real = self.tmp / "real"
        real.mkdir()
        link = self.tmp / "link"
        try:
            os.symlink(real, link, target_is_directory=True)
        except (OSError, NotImplementedError):
            self.skipTest("no symlinks here")
        with self.assertRaises(SystemExit):
            dev.guard(link, real)

    def test_a_checkout_in_the_real_home_builds_in_the_dev_home(self):
        real = self.tmp / "real"
        home = self.tmp / "dev"
        self.assertEqual(dev.target_dir(real / "src", real, home), home / "target")
        self.assertEqual(dev.target_dir(self.tmp / "h7", real, home), self.tmp / "h7" / "target" / "dev")

    def test_the_environment_names_the_dev_home_and_server(self):
        env = dev.dev_env({"PATH": "p", "H7_HOME": "real", "H7_LOCK_DIR": "x"}, Path("d"), Path("s"))
        self.assertEqual(env["H7_HOME"], "d")
        self.assertEqual(env["H7_SERVER"], "s")
        self.assertEqual(env["PATH"], "p")
        self.assertNotIn("H7_LOCK_DIR", env)
        self.assertEqual(env["H7_DEV_LABEL"], "dev")

    def test_the_label_names_the_branch_and_commit(self):
        def git(branch, sha):
            def run(argv, **kwargs):
                self.assertEqual(kwargs.get("timeout"), 5)
                out = branch if "--abbrev-ref" in argv else sha
                if isinstance(out, Exception):
                    raise out
                return subprocess.CompletedProcess(argv, 0 if out else 128, stdout=f"{out}\n")
            return run
        self.assertEqual(dev.git_label(Path("."), git("main", "abc1234")), "dev main@abc1234")
        # A detached HEAD: the commit alone.
        self.assertEqual(dev.git_label(Path("."), git("HEAD", "abc1234")), "dev abc1234")
        self.assertEqual(dev.git_label(Path("."), git("", "")), "dev")
        self.assertEqual(dev.git_label(Path("."), git(OSError("no git"), OSError("no git"))), "dev")


class TransportTest(Temp):
    def test_the_endpoint_is_the_servers(self):
        home = self.tmp
        address = dev.endpoint(home)
        if os.name == "nt":
            digest = hashlib.sha256(dev.canonical(home).lower().encode()).hexdigest()
            self.assertEqual(address, "\\\\.\\pipe\\h7-" + digest[:12])
        else:
            self.assertEqual(address, os.path.join(os.path.realpath(home), "h7.sock"))

    def test_the_proof_is_the_servers(self):
        # transport::proof in h7-protocol.
        expected = hashlib.sha256(b"h7-server-proof\nk\nn\n").hexdigest()
        self.assertEqual(dev.proof("k", "n"), expected)

    def test_no_server_is_said(self):
        with self.assertRaises(dev.NotListening):
            dev.Link(self.tmp / "none", timeout=1)
        self.assertEqual(dev.turns(self.tmp / "none"), 0)

    def test_a_server_that_hangs_does_not_hang_this(self):
        def hang():
            time.sleep(5)

        started = time.time()
        with self.assertRaises(dev.NoServer):
            dev.timed(hang, timeout=0.2)
        self.assertLess(time.time() - started, 3)

    def test_a_server_that_does_not_answer_may_be_busy(self):
        def broken(home):
            raise dev.NoServer("the server closed the connection")

        self.assertIsNone(dev.turns(self.tmp, connect=broken))

    def test_the_instance_is_one_per_home(self):
        self.assertEqual(dev.instance_of(self.tmp), dev.instance_of(self.tmp))
        self.assertNotEqual(dev.instance_of(self.tmp), dev.instance_of(self.tmp / "b"))
        self.assertEqual(len(dev.instance_of(self.tmp)), 32)

    def test_live_turns(self):
        self.assertEqual(dev.live_turns([{"busy": True}, {"waiting": True}, {"busy": False}, {}]), 2)


class PluginTest(Temp):
    def registry(self):
        root = self.tmp / "repo"
        for name, default in (("chats", True), ("extra", False)):
            folder = root / "plugins" / name
            folder.mkdir(parents=True)
            (folder / "plugin.toml").write_text(f'name = "{name}"\ndefault = {"true" if default else "false"}\n')
            (folder / "init.luau").write_text("return 1\n")
        return root

    def test_default_plugins_are_the_registry_defaults(self):
        self.assertEqual(dev.default_plugins(self.registry()), ["chats"])

    def test_a_change_is_copied_into_a_seeded_folder_only(self):
        root = self.registry()
        home = self.tmp / "home"
        # Not seeded yet: nothing is made.
        self.assertEqual(dev.sync_plugin(root, home, "chats"), [])
        self.assertFalse((home / "scripts" / "chats").exists())
        seeded = home / "scripts" / "chats"
        seeded.mkdir(parents=True)
        (seeded / "init.luau").write_text("return 1\n")
        (seeded / "data.json").write_text("{}")
        (home / "scripts" / "lock.json").write_text("{}")
        copied = dev.sync_plugin(root, home, "chats")
        self.assertEqual(copied, ["plugin.toml"])
        (root / "plugins" / "chats" / "init.luau").write_text("return 2\n")
        self.assertEqual(dev.sync_plugin(root, home, "chats"), ["init.luau"])
        self.assertEqual((seeded / "init.luau").read_text(), "return 2\n")
        # What the server keeps there stays.
        self.assertTrue((seeded / "data.json").exists())
        self.assertTrue((home / "scripts" / "lock.json").exists())
        self.assertEqual(dev.sync_plugin(root, home, "chats"), [])


class ChangedTest(Temp):
    def test_only_the_plugins_whose_files_changed(self):
        root = self.tmp
        reg = root / "plugins"
        a, b, c = (str(reg / n / "init.lua") for n in ("a", "b", "c"))
        before = {a: (1.0, 1), b: (1.0, 1), c: (1.0, 1)}
        now = {a: (2.0, 1), b: (1.0, 1), str(reg / "d" / "x.lua"): (1.0, 1)}
        self.assertEqual(dev.changed_plugins(root, before, now), ["a", "c", "d"])
        self.assertEqual(dev.changed_plugins(root, before, dict(before)), [])


class Recorder:
    def __init__(self, live=(0,)):
        self.calls = []
        self.live = list(live)

    def build(self, root, home, target):
        self.calls.append("build")
        return self.ok

    def start(self, home, exe, env):
        self.calls.append("start")
        return 42

    def stop(self, home):
        self.calls.append("stop")
        return "stopped"


class FakeLink:
    def __init__(self, turns):
        self.turns = turns

    def __call__(self, home):
        return self

    def __enter__(self):
        return self

    def __exit__(self, *_):
        pass

    def request(self, kind):
        assert kind == "sessions.list"
        busy = self.turns.pop(0) if self.turns else 0
        return {"sessions": [{"busy": True}] * busy}


class WatcherTest(Temp):
    def watcher(self, rec, turns=()):
        root = self.tmp / "repo"
        (root / "server" / "x" / "src").mkdir(parents=True)
        (root / "protocol").mkdir()
        (root / "plugins").mkdir()
        (root / "Cargo.toml").write_text("")
        home = self.tmp / "home"
        home.mkdir()
        w = dev.Watcher(root, home, self.tmp / "target", {}, echo=False, build_fn=rec.build, start_fn=rec.start,
                        stop_fn=rec.stop, connect=FakeLink(list(turns)), sleep=lambda _: None)
        return w, root

    def touch(self, path, text):
        path.write_text(text)
        # A later mtime even on a coarse clock.
        later = time.time() + 5
        os.utime(path, (later, later))

    def test_a_good_build_restarts_once_no_turn_runs(self):
        rec = Recorder()
        rec.ok = True
        w, root = self.watcher(rec, turns=[1, 1, 0])
        server, plugins = dev.snapshot(w.server_paths()), dev.snapshot(w.plugin_paths())
        self.touch(root / "server" / "x" / "src" / "lib.rs", "fn main() {}")
        w.step(server, plugins)
        self.assertEqual(rec.calls, ["build", "stop", "start"])
        self.assertIn("waiting for 1 running turn", (w.home / "dev.log").read_text())

    def test_a_stop_while_waiting_means_no_restart(self):
        rec = Recorder()
        rec.ok = True
        w, root = self.watcher(rec)
        dev.write_state(w.home, {"stopped": True})
        server, plugins = dev.snapshot(w.server_paths()), dev.snapshot(w.plugin_paths())
        self.touch(root / "Cargo.toml", "[workspace]")
        w.step(server, plugins)
        self.assertEqual(rec.calls, ["build"])

    def test_a_server_that_does_not_say_is_waited_for(self):
        rec = Recorder()
        rec.ok = True
        w, root = self.watcher(rec)
        answers = iter([None, None, 0])
        dev_turns = dev.turns
        dev.turns = lambda home, connect=None: next(answers)
        try:
            w.swap()
        finally:
            dev.turns = dev_turns
        self.assertEqual(rec.calls, ["stop", "start"])
        self.assertIn("waiting for the server to answer", (w.home / "dev.log").read_text())

    def test_a_failed_build_keeps_the_server(self):
        rec = Recorder()
        rec.ok = False
        w, root = self.watcher(rec)
        server, plugins = dev.snapshot(w.server_paths()), dev.snapshot(w.plugin_paths())
        self.touch(root / "Cargo.toml", "[workspace]")
        w.step(server, plugins)
        self.assertEqual(rec.calls, ["build"])

    def test_nothing_changed_does_nothing(self):
        rec = Recorder()
        rec.ok = True
        w, _ = self.watcher(rec)
        server, plugins = dev.snapshot(w.server_paths()), dev.snapshot(w.plugin_paths())
        self.assertEqual(w.step(server, plugins), (server, plugins))
        self.assertEqual(rec.calls, [])

    def test_target_folders_are_not_watched(self):
        rec = Recorder()
        rec.ok = True
        w, root = self.watcher(rec)
        server, plugins = dev.snapshot(w.server_paths()), dev.snapshot(w.plugin_paths())
        (root / "server" / "x" / "target").mkdir()
        self.touch(root / "server" / "x" / "target" / "out", "x")
        w.step(server, plugins)
        self.assertEqual(rec.calls, [])


class StopTest(Temp):
    @staticmethod
    def no_server(home):
        raise dev.NotListening("none")

    def test_a_home_h7_dev_did_not_make_is_left_alone(self):
        def never(home):
            raise AssertionError("connected to a home without dev.json")

        self.assertIn("has no dev.json", dev.stop_server(self.tmp, connect=never))

    def test_a_dead_pid_is_not_stopped(self):
        dev.write_state(self.tmp, {"server_pid": 2 ** 22 + 12345, "server": "x"})
        self.assertEqual(dev.stop_server(self.tmp, connect=self.no_server), "no dev server was running")

    def test_a_pid_running_another_program_is_not_stopped(self):
        # This test's own process runs Python, not the recorded server.
        exe = str(self.tmp / "bin" / "h7-server")
        self.assertFalse(dev.runs(os.getpid(), exe, self.tmp))
        # Nor the very program, when it is not this home's copy.
        self.assertFalse(dev.runs(os.getpid(), sys.executable, self.tmp))
        dev.write_state(self.tmp, {"server_pid": os.getpid(), "server": exe})
        self.assertEqual(dev.stop_server(self.tmp, connect=self.no_server), "no dev server was running")

    def test_a_stop_for_good_tells_the_watcher(self):
        dev.write_state(self.tmp, {})
        dev.stop_server(self.tmp, connect=self.no_server, for_good=True)
        self.assertTrue(dev.read_state(self.tmp)["stopped"])


class RestartTest(Temp):
    def test_it_waits_for_running_turns_unless_now(self):
        home = self.tmp / "dev"
        home.mkdir()
        dev.write_state(home, {})
        started = []

        def start(h, exe, env):
            started.append(exe)
            return 7

        busy = FakeLink([1, 1])
        self.assertEqual(dev.restart(home, self.tmp / "real", {}, False, connect=busy, start_fn=start), 1)
        self.assertEqual(started, [])

    def test_a_home_without_dev_json_is_refused(self):
        self.assertEqual(dev.restart(self.tmp, self.tmp / "real", {}, True), 1)


class ArgsTest(unittest.TestCase):
    def test_commands_and_names(self):
        self.assertEqual(dev.parse([]).command, "run")
        self.assertEqual(dev.parse(["stop", "--name", "b"]).name, "b")
        self.assertTrue(dev.parse(["--no-tui"]).no_tui)
        self.assertTrue(dev.parse(["restart", "--now"]).now)
        with self.assertRaises(SystemExit):
            dev.parse(["--name", "../x"])

    def test_the_build_stays_small(self):
        command = dev.build_command(Path("t"))
        self.assertIn("-j", command)
        self.assertEqual(command[command.index("-j") + 1], "2")
        self.assertEqual(command[command.index("--target-dir") + 1], "t")
        self.assertIn("h7-server", command)

    def test_the_server_is_found_with_or_without_a_target_triple(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp)
            name = "h7-server" + dev.EXE
            self.assertEqual(dev.server_exe(target), target / "debug" / name)
            triple = target / "x86_64-unknown-linux-gnu" / "debug"
            triple.mkdir(parents=True)
            (triple / name).write_text("")
            self.assertEqual(dev.server_exe(target), triple / name)

    def test_the_build_lock_is_one_at_a_time(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp)
            with dev.BuildLock(target):
                with self.assertRaises(SystemExit):
                    with dev.BuildLock(target):
                        pass
            # A lock left by a process that is gone is taken over.
            (target / ".dev-build.lock").write_text(str(2 ** 22 + 12345))
            with dev.BuildLock(target):
                pass
            self.assertFalse((target / ".dev-build.lock").exists())

    def test_the_tui_runs_with_or_without_watching(self):
        self.assertEqual(dev.tui_command("bun", True), ["bun", "--watch", "src/main.tsx"])
        self.assertEqual(dev.tui_command("bun", False), ["bun", "src/main.tsx"])

    def test_the_shims_run_dev_py(self):
        for shim in ("dev", "dev.cmd"):
            self.assertIn("devtools", (ROOT / "devtools" / "scripts" / shim).read_text())
            self.assertIn("dev.py", (ROOT / "devtools" / "scripts" / shim).read_text())

    def test_the_name_flag_round_trips_into_the_hint(self):
        self.assertEqual(dev.name_arg(argparse.Namespace(name="b")), " --name b")
        self.assertEqual(dev.name_arg(argparse.Namespace(name=None)), "")



class StatusTest(Temp):
    """h7 dev status: key and value lines off a terminal, the same facts on one."""

    def status(self, stream, answers=True):
        def ask(home, what):
            if not answers:
                raise dev.NoServer("nothing listens")
            return {"sessions": [{"busy": True}, {}]}

        with unittest.mock.patch.object(dev, "read_state", lambda home: {"server_pid": 42, "server": "srv"}), \
                unittest.mock.patch.object(dev, "pid_alive", lambda pid: True), \
                unittest.mock.patch.object(dev, "ask", ask), \
                unittest.mock.patch.object(dev, "live_turns", lambda sessions: 1):
            self.assertEqual(dev.status(self.tmp, stream), 0)
        return stream.getvalue()

    def test_plain_lines(self):
        self.assertEqual(
            self.status(io.StringIO()),
            f"home     {self.tmp}\nserver   srv\npid      42 (running)\nanswers  yes; 2 thread(s), 1 running\n",
        )
        self.assertIn("answers  no (nothing listens)", self.status(io.StringIO(), answers=False))

    def test_a_terminal_shows_the_same_facts(self):
        class Tty(io.StringIO):
            encoding = "utf-8"

            def isatty(self):
                return True

        env = {k: v for k, v in os.environ.items() if k not in ("CI", "GITHUB_ACTIONS", "NO_COLOR", "H7_PLAIN", "TERM")}
        ui = dev.look()
        with unittest.mock.patch.dict(os.environ, env, clear=True), \
                unittest.mock.patch.object(ui, "enable_vt", lambda stream: True), \
                unittest.mock.patch.object(ui, "capabilities", lambda s, e, vt=None: ui.Caps(True, True, True)):
            shown = re.sub(r"\x1b\[[0-9;?]*[A-Za-z]", "", self.status(Tty()))
        for fact in (str(self.tmp), "h7-server running", "pid 42", "srv", "2 thread(s)", "1 running"):
            with self.subTest(fact=fact):
                self.assertIn(fact, shown)


if __name__ == "__main__":
    unittest.main()
