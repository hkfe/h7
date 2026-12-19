"""`h7 dev`, devtools/dev/dev.py: homes, plugin copies, the watcher's
decisions. No cargo, no server, no window: builds, starts and stops are
stand-ins."""

import argparse
import hashlib
import importlib.util
import os
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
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

    def test_it_refuses_the_real_home(self):
        real = self.tmp / "real"
        real.mkdir()
        with self.assertRaises(SystemExit):
            dev.setup_home(real, real)

    def test_the_environment_names_the_dev_home_and_server(self):
        env = dev.dev_env({"PATH": "p", "H7_HOME": "real", "H7_LOCK_DIR": "x"}, Path("d"), Path("s"))
        self.assertEqual(env["H7_HOME"], "d")
        self.assertEqual(env["H7_SERVER"], "s")
        self.assertEqual(env["PATH"], "p")
        self.assertNotIn("H7_LOCK_DIR", env)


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
        with self.assertRaises(dev.NoServer):
            dev.Link(self.tmp / "none", timeout=1)

    def test_live_turns(self):
        self.assertEqual(dev.live_turns([{"busy": True}, {"waiting": True}, {"busy": False}, {}]), 2)


class PluginTest(Temp):
    def registry(self):
        root = self.tmp / "repo"
        for name, default in (("chats", True), ("extra", False)):
            folder = root / "plugin-registry" / name
            (folder / "lua").mkdir(parents=True)
            (folder / "plugin.toml").write_text(f'name = "{name}"\ndefault = {"true" if default else "false"}\n')
            (folder / "lua" / "init.lua").write_text("return 1\n")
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
        (seeded / "lua").mkdir(parents=True)
        (seeded / "lua" / "init.lua").write_text("return 1\n")
        (seeded / "lock.json").write_text("{}")
        copied = dev.sync_plugin(root, home, "chats")
        self.assertEqual(copied, ["plugin.toml"])
        (root / "plugin-registry" / "chats" / "lua" / "init.lua").write_text("return 2\n")
        self.assertEqual(dev.sync_plugin(root, home, "chats"), ["lua/init.lua"])
        self.assertEqual((seeded / "lua" / "init.lua").read_text(), "return 2\n")
        # What the server keeps there stays.
        self.assertTrue((seeded / "lock.json").exists())
        self.assertEqual(dev.sync_plugin(root, home, "chats"), [])


class Recorder:
    def __init__(self, live=(0,)):
        self.calls = []
        self.live = list(live)

    def build(self, root, home):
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
        (root / "plugin-registry").mkdir()
        (root / "Cargo.toml").write_text("")
        home = self.tmp / "home"
        home.mkdir()
        w = dev.Watcher(root, home, {}, echo=False, build_fn=rec.build, start_fn=rec.start,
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
    def test_without_a_server_or_pid_it_says_so(self):
        def no_server(home):
            raise dev.NoServer("none")

        self.assertEqual(dev.stop_server(self.tmp, connect=no_server), "no dev server was running")

    def test_a_dead_pid_is_not_stopped(self):
        dev.write_state(self.tmp, {"server_pid": 2 ** 22 + 12345})

        def no_server(home):
            raise dev.NoServer("none")

        self.assertEqual(dev.stop_server(self.tmp, connect=no_server), "no dev server was running")


class ArgsTest(unittest.TestCase):
    def test_commands_and_names(self):
        self.assertEqual(dev.parse([]).command, "run")
        self.assertEqual(dev.parse(["stop", "--name", "b"]).name, "b")
        self.assertTrue(dev.parse(["--no-tui"]).no_tui)
        with self.assertRaises(SystemExit):
            dev.parse(["--name", "../x"])

    def test_the_build_stays_small(self):
        command = dev.build_command(Path("r"))
        self.assertIn("-j", command)
        self.assertEqual(command[command.index("-j") + 1], "2")
        self.assertIn(str(Path("r") / "target" / "dev"), command)
        self.assertIn("h7-server", command)

    def test_the_shims_run_dev_py(self):
        for shim in ("dev", "dev.cmd"):
            self.assertIn("devtools", (ROOT / "scripts" / shim).read_text())
            self.assertIn("dev.py", (ROOT / "scripts" / shim).read_text())

    def test_the_name_flag_round_trips_into_the_hint(self):
        self.assertEqual(dev.name_arg(argparse.Namespace(name="b")), " --name b")
        self.assertEqual(dev.name_arg(argparse.Namespace(name=None)), "")


if __name__ == "__main__":
    unittest.main()
