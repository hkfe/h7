"""The install handler and devtools/scripts/registry.py, on temporary homes and a
local registry. No network."""

from __future__ import annotations

import importlib.util
import io
import os
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

from h7pkg import cli, codes, core

#: The status of a failed h7 plugin command (h7/pkg_failed, class setup).
FAILED = codes.exit_status(core.Codes.FAILED)

REPO = Path(__file__).resolve().parents[3]


def load_registry_script():
    spec = importlib.util.spec_from_file_location("registry_script", REPO / "devtools" / "scripts" / "registry.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


registry_script = load_registry_script()
# The repository's v1 indexes are retired; the tests build v1 indexes for
# temporary registries, as before.
registry_script.V1_RETIRED = False


#: The defaults, as the test registry has them, with what they need.
DEFAULTS = {
    "motion": [], "themes": [], "status": ["motion"], "agents": ["motion"],
    "thinking": ["motion"], "git": [], "chats": [], "models": [],
    "working": ["motion"], "saver": ["motion"], "autotitle": [],
}


def manifest(name, version="0.1.0", requires=(), min_h7="0.2.0", description=None, default=False):
    reqs = ", ".join(f'"{r}"' for r in requires)
    return (
        f'name = "{name}"\nversion = "{version}"\n'
        f'description = "{description or name + " plugin"}"\nauthor = "test"\n'
        f"requires = [{reqs}]\nmin_h7 = \"{min_h7}\"\n"
        + ("default = true\n" if default else "")
    )


class World:
    """A temp repo root (plugins/ with the defaults, and h7-server's
    build.rs and seed.rs) and a temp H7 home."""

    def __init__(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name) / "repo"
        self.home = Path(self.temp.name) / "home"
        self.registry = self.root / "plugins"
        self.registry.mkdir(parents=True)
        self.git("init", "-q")
        server = self.root / "server/h7-server"
        (server / "src").mkdir(parents=True)
        (server / "build.rs").write_text('let defaults = registry.join("registry.toml");\n')
        (server / "src/seed.rs").write_text('include!(concat!(env!("OUT_DIR"), "/defaults.rs"));\n')
        api = self.root / "server/h7-lua/src/api_version.rs"
        api.parent.mkdir(parents=True)
        api.write_text('pub const API_VERSION: &str = "1.2.3";\n')
        (self.root / "Cargo.toml").write_text('[workspace.package]\nversion = "0.2.0"\n')
        for name, requires in DEFAULTS.items():
            self.plugin(name, version="0.2.0", requires=requires, default=True)
        self.home.mkdir()

    def close(self):
        self.temp.cleanup()

    def git(self, *args):
        return subprocess.run(
            ["git", "-c", "user.name=Test", "-c", "user.email=test@example.com",
             "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", *args],
            cwd=self.root, check=True, capture_output=True, text=True,
        ).stdout.strip()

    def commit(self):
        self.git("add", ".")
        self.git("commit", "-qm", "Registry fixture")
        return self.git("rev-parse", "HEAD")

    def index_v2(self):
        return json.loads((self.registry / "index.v2.json").read_bytes())

    def plugin(self, name, code="return {}\n", extra=None, **kw):
        d = self.registry / name
        if d.exists():
            shutil.rmtree(d)
        d.mkdir()
        (d / "plugin.toml").write_text(manifest(name, **kw), encoding="utf-8")
        (d / "init.luau").write_text(code, encoding="utf-8")
        for rel, text in (extra or {}).items():
            (d / rel).write_text(text, encoding="utf-8")

    def build(self):
        with redirect_stdout(io.StringIO()):
            assert registry_script.main(["build"], self.root) == 0

    def seed_defaults(self, *names):
        """What h7-server's seed would leave: default folders, locked."""
        lock = core.read_lock(self.home)
        for name in names or DEFAULTS:
            d = core.plugins_dir(self.home) / name
            d.mkdir(parents=True, exist_ok=True)
            (d / "init.luau").write_text(f"-- {name}\nreturn {{}}\n")
            lock["plugins"][name] = {
                "version": "0.2.0",
                "hash": core.hash_dir(d),
                "source": "default",
                "requires": DEFAULTS[name],
            }
        core.write_lock(self.home, lock)

    def run(self, *argv, server=None):
        env = {"H7_HOME": str(self.home), "H7_VERSION": "0.2.0"}
        if server:
            env["H7_SERVER"] = server
        return cli.run(list(argv) + ["--registry", str(self.registry)], env)

    def lock(self):
        return core.read_lock(self.home)


class Base(unittest.TestCase):
    def setUp(self):
        self.w = World()
        self.addCleanup(self.w.close)

    def ok(self, *argv, **kw):
        code, lines = self.w.run(*argv, **kw)
        self.assertEqual(code, 0, lines)
        return lines

    def fails(self, *argv, **kw):
        code, lines = self.w.run(*argv, **kw)
        self.assertEqual(code, FAILED, lines)
        return "\n".join(lines)


class LockWriteTest(unittest.TestCase):
    def test_the_lockfile_is_written_through_a_temp_file_of_its_own_and_retried(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            real = core.os.replace
            seen = []
            held = [2]

            def replace(src, dst):
                seen.append(Path(src).name)
                if held[0]:
                    held[0] -= 1
                    raise PermissionError(13, "in use")
                real(src, dst)

            waits = []
            with mock.patch.object(core.os, "replace", replace):
                core.write_lock(home, {"version": 2, "plugins": {"a": {}}, "removed": []}, waits.append)
            self.assertEqual(core.read_lock(home)["plugins"], {"a": {}})
            self.assertEqual(len(waits), 2)
            # Never the fixed name another writer (h7-server) would share.
            self.assertNotEqual(seen[0], "lock.json.tmp")
            self.assertTrue(seen[0].startswith("lock.json.") and seen[0].endswith(".tmp"))
            self.assertEqual(sorted(p.name for p in (home / "scripts").iterdir()), ["lock.json"])


class SchemaThreeTest(unittest.TestCase):
    def test_schema_3_is_read_as_h7_reads_it_with_or_without_tomllib(self):
        yes = [
            "schema = 3\n",
            "\ufeffschema = 3\n",
            '"schema" = 3\n',
            "'schema' = 3  # ported\n",
            "schema = +3\n",
            "schema=0x3\n",
            "schema = 0b1_1\n",
            # TOML 1.1 (a trailing comma in an inline table): h7 reads it.
            "schema = 3\nx = { a = 1, }\n",
            'name = "a"\nschema = 3\n[x]\nschema = 2\n',
        ]
        no = [
            "schema = 2\n",
            "schema = 30\n",
            'schema = "3"\n',
            'name = "a"\n[x]\nschema = 3\n',
            "schema = 1_0\n",
            'name = "a"\nnotes = """\nschema = 3\n"""\nschema = 2\n',
            "notes = '''\nschema = 3\n'''\n",
        ]
        for text in yes + no:
            want = text in yes
            with mock.patch.dict(sys.modules, {"tomllib": None}):
                self.assertIs(core.says_schema_3(text), want, ("no tomllib", text))
            if sys.version_info >= (3, 11):
                self.assertIs(core.says_schema_3(text), want, text)

    @unittest.skipIf(sys.version_info < (3, 11), "tomllib")
    def test_a_float_is_not_schema_3(self):
        self.assertFalse(core.says_schema_3("schema = 3.0\n"))


class PlaceTest(unittest.TestCase):
    """Swapping a plugin's folder in, while Windows holds a new file."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.home = core.Home.open(Path(self._tmp.name))
        core.place(self.home, "sparkle", {"init.luau": b"-- one\n"})
        self.init = core.plugin_folder(self.home.path, "sparkle") / "init.luau"

    def tearDown(self):
        self._tmp.cleanup()

    def held(self, times):
        """``os.replace`` refusing the move into the plugin folder ``times`` times."""
        real, left = core.os.replace, [times]

        def replace(src, dst):
            if Path(dst) == self.init.parent and Path(src).name == "sparkle" and left[0]:
                left[0] -= 1
                raise PermissionError(5, "Access is denied")
            real(src, dst)

        return mock.patch.object(core.os, "replace", replace)

    def test_a_briefly_held_folder_is_tried_again(self):
        with self.held(3), mock.patch.object(core.time, "sleep") as sleep:
            core.place(self.home, "sparkle", {"init.luau": b"-- two\n"})
        self.assertEqual(self.init.read_bytes(), b"-- two\n")
        self.assertEqual(sleep.call_count, 3)
        self.assertFalse((self.home.path / ".installing").exists())

    def test_a_swap_that_keeps_failing_leaves_the_old_plugin(self):
        with self.held(100), mock.patch.object(core.time, "sleep"):
            with self.assertRaises(PermissionError):
                core.place(self.home, "sparkle", {"init.luau": b"-- two\n"})
        self.assertEqual(self.init.read_bytes(), b"-- one\n")


class HashTest(unittest.TestCase):
    def test_the_hash_matches_seed_rs(self):
        # The same vector is in server/h7-server/src/seed.rs.
        files = {"init.luau": b"return 1\n", "lib/a.luau": b"x\r\ny\n"}
        self.assertEqual(
            core.hash_files(files),
            "ed399986d0afd193f0244fbab6f99fc88b27bcbfb1304bf2e9a11257cc9a180d",
        )
        self.assertEqual(core.hash_files(files), core.hash_files({**files, "lib/a.luau": b"x\ny\n"}))

    def test_clutter_in_a_plugin_folder_is_not_an_edit(self):
        # A .DS_Store, Thumbs.db or editor backup froze a default for good.
        with tempfile.TemporaryDirectory() as temp:
            d = Path(temp)
            (d / "lib").mkdir()
            (d / "init.luau").write_text("return 1\n")
            (d / "lib/a.luau").write_text("x\n")
            before = core.hash_dir(d)
            for rel in [".DS_Store", "Thumbs.db", "desktop.ini", "init.luau~", "lib/.a.luau.swp",
                        ".git/HEAD", "__pycache__/x.pyc"]:
                (d / rel).parent.mkdir(parents=True, exist_ok=True)
                (d / rel).write_text("junk")
            self.assertEqual(core.hash_dir(d), before)
            self.assertIn("Thumbs.db", core.read_dir(d, everything=True))
            (d / "lib/a.luau").write_text("y\n")
            self.assertNotEqual(core.hash_dir(d), before)

    def test_unsafe_paths_are_refused(self):
        for bad in ["../x", "/abs", "a/../b", "C:/x", "a\\b", ""]:
            with self.assertRaises(core.Failure, msg=bad):
                core.safe_path(bad)
        self.assertEqual(str(core.safe_path("lib/a.luau")), "lib/a.luau")


class InstallTest(Base):
    def setUp(self):
        super().setUp()
        self.w.plugin("sparkle", requires=["motion"], extra={"palette.luau": "return {}\n"})
        self.w.plugin("celebrate", requires=["motion", "sparkle"])
        self.w.build()
        self.w.seed_defaults()

    def test_install_resolves_dependencies_and_writes_the_lockfile(self):
        lines = self.ok("install", "celebrate")
        self.assertEqual(lines, ["installed sparkle 0.1.0", "installed celebrate 0.1.0"])
        plugins = core.plugins_dir(self.w.home)
        self.assertTrue((plugins / "sparkle" / "palette.luau").is_file())
        lock = self.w.lock()
        index = json.loads((self.w.root / "plugins/index.json").read_text())
        for name in ("sparkle", "celebrate"):
            entry = lock["plugins"][name]
            self.assertEqual(entry["source"], "registry")
            self.assertEqual(entry["version"], "0.1.0")
            self.assertEqual(entry["hash"], index["plugins"][name]["hash"])
            self.assertEqual(entry["hash"], core.hash_dir(plugins / name))
        self.assertEqual(lock["plugins"]["motion"]["source"], "default")
        self.assertEqual(self.ok("install", "celebrate"), ["celebrate 0.1.0 is already installed"])

    def test_the_lockfile_is_version_2_and_keeps_what_it_does_not_know(self):
        self.ok("install", "celebrate")
        lock = self.w.lock()
        self.assertEqual(lock["version"], 2)
        self.assertIs(lock["plugins"]["celebrate"]["explicit"], True)
        self.assertIs(lock["plugins"]["sparkle"]["explicit"], False)
        self.assertRegex(lock["plugins"]["sparkle"]["installed_at"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        # A newer H7's fields survive a reinstall; those about the old files go.
        lock["plugins"]["sparkle"]["future"] = {"a": 1}
        lock["plugins"]["sparkle"]["commit"] = "abc"
        lock["plugins"]["sparkle"]["installed_at"] = "2000-01-01T00:00:00Z"
        lock["plugins"]["sparkle"]["hash"] = "outdated"
        lock["future_top"] = [1]
        core.write_lock(self.w.home, lock)
        (core.plugins_dir(self.w.home) / "sparkle").joinpath("init.luau").write_text("-- old\n")
        lock = self.w.lock()
        lock["plugins"]["sparkle"]["hash"] = core.hash_dir(core.plugins_dir(self.w.home) / "sparkle")
        core.write_lock(self.w.home, lock)
        self.ok("install", "sparkle")
        lock = self.w.lock()
        sparkle = lock["plugins"]["sparkle"]
        self.assertEqual(sparkle["future"], {"a": 1})
        self.assertNotIn("commit", sparkle)
        self.assertEqual(sparkle["installed_at"], "2000-01-01T00:00:00Z")
        # Asked for by name now.
        self.assertIs(sparkle["explicit"], True)
        self.assertEqual(lock["future_top"], [1])

    def failing_swap(self, at):
        """``place`` that fails on its ``at``-th call (from 1)."""
        real = core.place
        calls = [0]

        def place(*args, **kw):
            calls[0] += 1
            if calls[0] == at:
                raise OSError("the disk is full")
            real(*args, **kw)

        return mock.patch.object(core, "place", place)

    def test_an_install_that_fails_part_way_is_undone(self):
        plugins = core.plugins_dir(self.w.home)
        before = self.w.lock()
        with self.failing_swap(2):
            self.assertIn("the disk is full", self.fails("install", "celebrate"))
        # sparkle went in first; it is gone again, and so is its entry.
        self.assertFalse((plugins / "sparkle").exists())
        self.assertFalse((plugins / "celebrate").exists())
        self.assertEqual(self.w.lock()["plugins"], before["plugins"])
        self.assertFalse(core.journal_path(self.w.home).exists())
        self.assertFalse((self.w.home / ".installing").exists())
        self.assertEqual(self.ok("install", "celebrate"), ["installed sparkle 0.1.0", "installed celebrate 0.1.0"])

    def test_an_update_that_fails_part_way_puts_the_old_plugins_back(self):
        self.ok("install", "celebrate")
        plugins = core.plugins_dir(self.w.home)
        before = self.w.lock()
        old = {n: core.read_dir(plugins / n) for n in ("sparkle", "celebrate")}
        self.w.plugin("sparkle", version="0.2.0", requires=["motion"], code="-- two\n")
        self.w.plugin("celebrate", version="0.2.0", requires=["motion", "sparkle"], code="-- two\n")
        self.w.build()
        with self.failing_swap(2):
            self.fails("update")
        for name in ("sparkle", "celebrate"):
            self.assertEqual(core.read_dir(plugins / name), old[name], name)
        self.assertEqual(self.w.lock()["plugins"], before["plugins"])
        self.assertFalse(core.journal_path(self.w.home).exists())

    def test_an_install_killed_part_way_is_undone_by_the_next_command(self):
        plugins = core.plugins_dir(self.w.home)
        before = self.w.lock()
        # Killed: nothing undoes it then.
        with self.failing_swap(2), mock.patch.object(core.Txn, "undo"):
            self.fails("install", "celebrate")
        self.assertTrue(core.journal_path(self.w.home).exists())
        self.assertTrue((plugins / "sparkle").exists())
        lines = self.ok("install", "celebrate")
        # Today's words and the code, as h7-server says a code; the command
        # goes on, so no next step.
        self.assertEqual(
            lines[0],
            f"an earlier install stopped part-way; undone (sparkle, celebrate): {core.Codes.TXN_RECOVERED}",
        )
        self.assertEqual(core.Codes.TXN_RECOVERED.partition("/")[2], "pkg_txn_recovered")
        renamed = [old for old, entry in codes.RENAMED.items() if entry["new"] == core.Codes.TXN_RECOVERED]
        self.assertEqual([old.partition("/")[2] for old in renamed], ["txn_recovered"])
        self.assertEqual(lines[1:], ["installed sparkle 0.1.0", "installed celebrate 0.1.0"])
        self.assertFalse(core.journal_path(self.w.home).exists())
        self.assertNotEqual(self.w.lock()["plugins"], before["plugins"])

    @unittest.skipIf(os.name == "nt", "Windows cannot make a folder named aux")
    def test_a_journal_from_before_device_names_were_refused_still_undoes(self):
        plugins = core.plugins_dir(self.w.home)
        (plugins / "aux").mkdir(parents=True)
        (plugins / "aux" / "init.luau").write_text("-- new\n")
        files = core.read_dir(plugins / "aux", everything=True)
        step = {
            "name": "aux",
            "had": False,
            "removed": False,
            "hash": core.hash_files(files),
            "files": sorted(files),
            "entry": None,
        }
        path = core.journal_path(self.w.home)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({"id": "0123abcd", "op": "install", "steps": [step]}), encoding="utf-8")
        self.assertIn("undone (aux)", core.recover(self.w.home)[0])
        self.assertFalse((plugins / "aux").exists())
        self.assertFalse(path.exists())

    def test_a_journal_that_cannot_be_read_stops_the_command(self):
        path = core.journal_path(self.w.home)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("{ not json", encoding="utf-8")
        self.assertIn("cannot be read", self.fails("remove", "motion", "--force"))
        self.assertTrue(path.exists())
        self.assertTrue((core.plugins_dir(self.w.home) / "motion").exists())

    def test_an_undo_that_stops_part_way_can_run_again(self):
        self.ok("install", "celebrate")
        plugins = core.plugins_dir(self.w.home)
        before = self.w.lock()
        old = core.read_dir(plugins / "sparkle")
        self.w.plugin("sparkle", version="0.2.0", requires=["motion"], code="-- two\n")
        self.w.build()
        # Killed after the swap, then killed again while undoing, before the
        # lockfile was put back.
        with mock.patch.object(core.Txn, "commit"):
            self.ok("update", "sparkle")
        self.assertEqual(self.w.lock()["plugins"]["sparkle"]["version"], "0.2.0")
        with mock.patch.object(core, "write_lock", side_effect=OSError("killed")):
            self.assertRaises(OSError, core.recover, self.w.home)
        self.assertEqual(core.read_dir(plugins / "sparkle"), old)
        lines = core.recover(self.w.home)
        self.assertIn("undone (sparkle)", lines[0])
        self.assertEqual(self.w.lock()["plugins"]["sparkle"], before["plugins"]["sparkle"])
        self.assertEqual(core.read_dir(plugins / "sparkle"), old)

    def test_a_folder_made_after_an_install_was_killed_is_kept(self):
        plugins = core.plugins_dir(self.w.home)
        # Killed after the journal, before the swap.
        with self.failing_swap(1), mock.patch.object(core.Txn, "undo"):
            self.fails("install", "sparkle")
        (plugins / "sparkle").mkdir()
        (plugins / "sparkle" / "init.luau").write_text("-- mine\n")
        self.assertIn("undone (sparkle)", core.recover(self.w.home)[0])
        self.assertEqual((plugins / "sparkle" / "init.luau").read_text(), "-- mine\n")

    def test_the_same_files_made_after_an_install_was_killed_are_undone(self):
        plugins = core.plugins_dir(self.w.home)
        # Killed after the journal, before the swap made its folder.
        with self.failing_swap(1), mock.patch.object(core.Txn, "undo"):
            self.fails("install", "sparkle")
        # Then the very files it would have installed appear (a seed, a copy).
        shutil.copytree(self.w.registry / "sparkle", plugins / "sparkle")
        self.assertIn("undone (sparkle)", core.recover(self.w.home)[0])
        self.assertFalse(core.journal_path(self.w.home).exists())
        self.assertFalse((plugins / "sparkle").exists())
        self.assertEqual(self.ok("install", "sparkle"), ["installed sparkle 0.1.0"])

    def test_a_folder_put_where_a_kept_one_must_come_back_stops_the_undo(self):
        self.ok("install", "celebrate")
        plugins = core.plugins_dir(self.w.home)
        self.w.plugin("sparkle", version="0.2.0", requires=["motion"], code="-- two\n")
        self.w.build()
        with mock.patch.object(core.Txn, "commit"):
            self.ok("update", "sparkle")
        (plugins / "sparkle" / "mine.txt").write_text("mine\n")
        with self.assertRaises(core.Failure):
            core.recover(self.w.home)
        self.assertEqual((plugins / "sparkle" / "mine.txt").read_text(), "mine\n")
        self.assertTrue(core.journal_path(self.w.home).exists())

    def test_a_new_folder_with_more_files_than_installed_is_kept(self):
        plugins = core.plugins_dir(self.w.home)
        with mock.patch.object(core.Txn, "commit"):
            self.ok("install", "sparkle")
        (plugins / "sparkle" / ".git").mkdir()
        (plugins / "sparkle" / ".git" / "HEAD").write_text("ref\n")
        core.recover(self.w.home)
        self.assertTrue((plugins / "sparkle" / ".git" / "HEAD").exists())
        self.assertNotIn("sparkle", self.w.lock()["plugins"])

    def test_a_journal_with_a_bad_step_stops_the_command(self):
        with self.failing_swap(2), mock.patch.object(core.Txn, "undo"):
            self.fails("install", "celebrate")
        path = core.journal_path(self.w.home)
        data = json.loads(path.read_text())
        data["steps"][0]["name"] = 7
        path.write_text(json.dumps(data))
        self.assertIn("not one h7 wrote", self.fails("remove", "motion", "--force"))
        self.assertTrue((core.plugins_dir(self.w.home) / "sparkle").exists())

    def test_a_lock_that_cannot_be_saved_after_the_swaps_undoes_the_install(self):
        self.ok("install", "celebrate")
        self.ok("remove", "celebrate")
        before = self.w.lock()
        real = core.Home.save

        def save(home):
            # The save that marks sparkle, asked for by name, explicit.
            if home.lock["plugins"].get("sparkle", {}).get("explicit") is True:
                raise OSError("the disk is full")
            real(home)

        with mock.patch.object(core.Home, "save", save):
            self.assertIn("the disk is full", self.fails("install", "celebrate", "sparkle"))
        self.assertFalse((core.plugins_dir(self.w.home) / "celebrate").exists())
        self.assertEqual(self.w.lock()["plugins"], before["plugins"])
        self.assertFalse(core.journal_path(self.w.home).exists())

    def test_an_install_killed_before_its_commit_undoes_the_explicit_mark(self):
        self.ok("install", "celebrate")
        self.ok("remove", "celebrate")
        before = self.w.lock()
        # Killed after the lock was saved, before the journal went.
        with mock.patch.object(core.Txn, "commit"):
            self.ok("install", "celebrate", "sparkle")
        self.assertIs(self.w.lock()["plugins"]["sparkle"]["explicit"], True)
        self.assertIn("undone (celebrate)", core.recover(self.w.home)[0])
        self.assertEqual(self.w.lock()["plugins"], before["plugins"])
        self.assertIs(self.w.lock()["plugins"]["sparkle"]["explicit"], False)

    def test_installing_a_dependency_by_name_makes_it_explicit(self):
        self.ok("install", "celebrate")
        self.assertIs(self.w.lock()["plugins"]["sparkle"]["explicit"], False)
        self.assertEqual(self.ok("install", "sparkle"), ["sparkle 0.1.0 is already installed"])
        self.assertIs(self.w.lock()["plugins"]["sparkle"]["explicit"], True)

    def test_a_failed_install_leaves_the_lock_as_it_was(self):
        self.ok("install", "celebrate")
        before = self.w.lock()
        (core.plugins_dir(self.w.home) / "celebrate" / "init.luau").write_text("-- mine\n")
        # sparkle is planned first and is already installed; celebrate then fails.
        self.assertIn("nothing was changed", self.fails("install", "celebrate", "sparkle"))
        self.assertEqual(self.w.lock(), before)
        self.assertIs(self.w.lock()["plugins"]["sparkle"]["explicit"], False)

    def test_an_entry_an_older_h7_wrote_into_a_version_2_lock(self):
        self.ok("install", "sparkle")
        lock = self.w.lock()
        # What an older installer writes: the entry replaced whole.
        lock["plugins"]["sparkle"] = {
            k: lock["plugins"]["sparkle"][k] for k in ("version", "hash", "source", "requires")
        }
        lock["plugins"]["sparkle"]["hash"] = "outdated"
        core.write_lock(self.w.home, lock)
        (core.plugins_dir(self.w.home) / "sparkle/init.luau").write_text("-- old\n")
        lock = self.w.lock()
        lock["plugins"]["sparkle"]["hash"] = core.hash_dir(core.plugins_dir(self.w.home) / "sparkle")
        core.write_lock(self.w.home, lock)
        self.ok("update", "sparkle")
        sparkle = self.w.lock()["plugins"]["sparkle"]
        self.assertEqual(sparkle["hash"], core.hash_dir(core.plugins_dir(self.w.home) / "sparkle"))
        self.assertIs(sparkle["explicit"], True)
        self.assertEqual(sparkle["installed_at"], core.UNKNOWN_TIME)

    def test_a_malformed_lock_is_an_error_not_a_crash(self):
        for bad in ('{"plugins": []}', '{"plugins": null}', '{"removed": 3}', "[]"):
            core.lock_path(self.w.home).write_text(bad)
            code, lines = self.w.run("list")
            self.assertEqual(code, FAILED, (bad, lines))
            self.assertTrue(lines[0].startswith("error: cannot read"), (bad, lines))

    def test_a_version_1_lock_reads_as_version_2(self):
        core.write_lock(
            self.w.home,
            {
                "version": 1,
                "plugins": {
                    "motion": {"version": "1.0.0", "hash": "x", "source": "default"},
                    "mine": {"version": "0.1.0", "hash": "y", "source": "registry"},
                    "dep": {"version": "0.1.0", "hash": "z", "source": "registry", "explicit": False},
                },
                "removed": [],
            },
        )
        lock = core.read_lock(self.w.home)
        self.assertEqual(lock["version"], 2)
        self.assertIs(lock["plugins"]["mine"]["explicit"], True)
        self.assertEqual(lock["plugins"]["mine"]["installed_at"], core.UNKNOWN_TIME)
        self.assertNotIn("explicit", lock["plugins"]["motion"])
        self.assertIs(lock["plugins"]["dep"]["explicit"], False)
        # A newer format is left as it is.
        core.write_lock(self.w.home, {"version": 3, "plugins": {"x": {}}, "removed": []})
        self.assertEqual(core.read_lock(self.w.home), {"version": 3, "plugins": {"x": {}}, "removed": []})

    def test_installing_a_seeded_default_is_a_no_op_or_an_update(self):
        plugins = core.plugins_dir(self.w.home)
        # Seeded as the registry has it: nothing to do.
        shutil.copytree(self.w.registry / "themes", plugins / "themes", dirs_exist_ok=True)
        (plugins / "themes/init.luau").write_text("return {}\n")
        lock = self.w.lock()
        lock["plugins"]["themes"]["hash"] = core.hash_dir(plugins / "themes")
        core.write_lock(self.w.home, lock)
        self.assertEqual(self.ok("install", "themes"), ["themes 0.2.0 is already installed"])
        # Seeded differently, and not edited: updated from the registry.
        self.assertEqual(self.ok("install", "git"), ["reinstalled git 0.2.0"])
        entry = self.w.lock()["plugins"]["git"]
        self.assertEqual((entry["source"], entry["default"]), ("registry", True))
        self.assertIn("git 0.2.0  registry  [default]", self.ok("list"))
        # Edited: refused without --force.
        (plugins / "models/init.luau").write_text("-- mine\n")
        self.assertIn("you changed its files", self.fails("install", "models"))
        # Removed later, it stays removed like any default.
        self.assertIn("a default: it stays removed", self.ok("remove", "git")[0])
        self.assertIn("git", self.w.lock()["removed"])

    def test_a_bad_hash_installs_nothing(self):
        (self.w.root / "plugins/sparkle/init.luau").write_text("-- tampered\n")
        text = self.fails("install", "celebrate")
        self.assertIn("sparkle 0.1.0: its files do not match the registry's hash", text)
        self.assertFalse((core.plugins_dir(self.w.home) / "celebrate").exists())
        self.assertNotIn("celebrate", self.w.lock()["plugins"])

    def test_unknown_plugins_and_missing_dependencies_are_clear(self):
        self.assertIn("no plugin nope in the registry", self.fails("install", "nope"))
        # This index, not index.v2.json, is what is edited here.
        (self.w.root / "plugins/index.v2.json").unlink()
        self.w.plugin("needy", requires=["ghost"])
        index = json.loads((self.w.root / "plugins/index.json").read_text())
        index["plugins"]["needy"] = dict(index["plugins"]["sparkle"], requires=["ghost"])
        (self.w.root / "plugins/index.json").write_text(json.dumps(index))
        self.assertIn("needy needs ghost, which is not in the registry", self.fails("install", "needy"))

    def test_unsafe_plugin_names_in_the_index_delete_nothing(self):
        (self.w.root / "plugins/index.v2.json").unlink()
        plugins = core.plugins_dir(self.w.home)
        (plugins / "mine.luau").write_text("-- mine\n")
        (self.w.home / "config.toml").write_text("# mine\n")
        outside = Path(self.w.temp.name) / "outside"
        outside.mkdir()
        (outside / "keep.txt").write_text("keep\n")
        index_path = self.w.root / "plugins/index.json"
        index = json.loads(index_path.read_text())
        good = index["plugins"]["sparkle"]
        for bad in [".", "..", "a/b", str(outside), outside.as_posix(), "Sparkle"]:
            index["plugins"][bad] = dict(good, requires=[])
            index["plugins"]["cool"] = dict(good, requires=[bad])
            index_path.write_text(json.dumps(index))
            self.assertIn("not a valid plugin name", self.fails("install", "cool"), bad)
            self.assertIn("not a valid plugin name", self.fails("install", bad), bad)
            del index["plugins"][bad]
        self.assertTrue((plugins / "mine.luau").is_file())
        self.assertTrue((plugins / "motion/init.luau").is_file())
        self.assertTrue((self.w.home / "config.toml").is_file())
        self.assertTrue((outside / "keep.txt").is_file())
        self.assertNotIn("cool", self.w.lock()["plugins"])

    def test_place_refuses_folders_outside_the_plugin_folder(self):
        home = core.Home.open(self.w.home)
        for bad in [".", "..", "a/b", str(self.w.home)]:
            with self.assertRaises(core.Failure, msg=bad):
                core.place(home, bad, {"init.luau": b"return {}\n"})
        self.assertTrue((core.plugins_dir(self.w.home) / "motion/init.luau").is_file())
        with self.assertRaises(core.Failure):
            core.plugin_folder(self.w.home, "..")
        self.assertEqual(core.plugin_folder(self.w.home, "My_Plugin").name, "My_Plugin")
        # A remote registry serves the index and the files, so the hash
        # check does not help: the name is refused before any fetch.
        with self.assertRaises(core.Failure):
            core.Registry("https://example.invalid").download("../victim")

    def test_a_plugin_for_a_newer_h7_is_refused(self):
        self.w.plugin("future", min_h7="9.0.0")
        self.w.build()
        self.assertIn("needs h7 9.0.0 or later (this is 0.2.0)", self.fails("install", "future"))

    def test_a_removed_default_dependency_is_restored_through_h7_server(self):
        self.ok("remove", "motion", "status", "agents", "thinking", "working", "saver", "--force")
        self.assertIn("reset-defaults motion", self.fails("install", "sparkle"))
        calls = []

        def fake_seed(cmd, **kw):
            calls.append(cmd)
            self.w.seed_defaults("motion")
            lock = self.w.lock()
            lock["removed"].remove("motion")
            core.write_lock(self.w.home, lock)
            return mock.Mock(returncode=0, stdout="restored motion\n", stderr="")

        server = self.w.home / "h7-server.exe"
        server.write_text("")
        with mock.patch.object(core.subprocess, "run", fake_seed):
            lines = self.ok("install", "sparkle", server=str(server))
        self.assertEqual(calls, [[str(server), "seed", "--reset", "motion"]])
        self.assertEqual(lines, ["restored motion", "installed sparkle 0.1.0"])
        self.assertIn("motion", self.w.lock()["plugins"])
        self.assertIn("sparkle", self.w.lock()["plugins"])


    def test_a_removed_default_brings_back_the_removed_default_it_needs(self):
        self.ok("remove", "motion", "status", "agents", "thinking", "working", "saver", "--force")
        calls = []

        def fake_seed(cmd, **kw):
            calls.append(cmd)
            name = cmd[-1]
            self.w.seed_defaults(name)
            lock = self.w.lock()
            lock["removed"].remove(name)
            core.write_lock(self.w.home, lock)
            return mock.Mock(returncode=0, stdout=f"restored {name}\n", stderr="")

        server = self.w.home / "h7-server.exe"
        server.write_text("")
        with mock.patch.object(core.subprocess, "run", fake_seed):
            lines = self.ok("install", "saver", server=str(server))
        self.assertEqual(
            calls,
            [[str(server), "seed", "--reset", "motion"], [str(server), "seed", "--reset", "saver"]],
        )
        self.assertEqual(lines, ["restored motion", "restored saver"])

    def test_a_schema_3_folder_does_not_count_as_a_dependency(self):
        own = core.plugins_dir(self.w.home) / "sparkle"
        (own / "src").mkdir(parents=True)
        (own / "plugin.toml").write_text('schema = 3\nname = "sparkle"\n')
        (own / "src" / "init.luau").write_text("-- my own\n")
        err = self.fails("install", "celebrate")
        self.assertIn("celebrate needs sparkle, but your sparkle is a schema 3 plugin", err)
        self.assertFalse((core.plugins_dir(self.w.home) / "celebrate").exists())
        self.assertEqual((own / "src" / "init.luau").read_text(), "-- my own\n")
        self.assertNotIn("celebrate", self.w.lock().get("plugins", {}))

    def test_a_schema_3_plugin_further_down_an_installed_dependency_is_refused(self):
        self.w.plugin("glint")
        self.w.plugin("shine", requires=["glint"])
        self.w.plugin("party", requires=["shine"])
        self.w.build()
        self.ok("install", "shine")
        # shine (installed, kept) needs glint, which is now schema 3.
        glint = core.plugins_dir(self.w.home) / "glint"
        (glint / "init.luau").unlink()
        (glint / "src").mkdir()
        (glint / "plugin.toml").write_text('schema = 3\nname = "glint"\n')
        (glint / "src" / "init.luau").write_text("-- ported\n")
        err = self.fails("install", "party")
        self.assertIn("shine needs glint, but your glint is a schema 3 plugin", err)
        self.assertFalse((core.plugins_dir(self.w.home) / "party").exists())

    def test_a_bridged_schema_3_plugin_further_down_is_kept(self):
        # h7-server gives v1's motion module to a v1 plugin that needs
        # motion, whatever motion is: a schema 3 motion is fine.
        self.w.plugin("party", requires=["sparkle"])
        self.w.build()
        self.ok("install", "sparkle")
        motion = self.port_motion()
        self.assertIn("installed party 0.1.0", self.ok("install", "party"))
        self.assertEqual((motion / "src" / "init.luau").read_text(), "-- ported\n")
        self.assertFalse((motion / "init.luau").exists())

    def port_motion(self):
        motion = core.plugins_dir(self.w.home) / "motion"
        (motion / "init.luau").unlink()
        (motion / "src").mkdir()
        (motion / "plugin.toml").write_text('schema = 3\nname = "motion"\n')
        (motion / "src" / "init.luau").write_text("-- ported\n")
        return motion

    def test_a_forced_schema_3_plugin_further_down_is_replaced_whatever_the_order(self):
        self.w.plugin("party", requires=["sparkle"])
        self.w.build()
        for order in (("party", "motion"), ("motion", "party")):
            with self.subTest(order=order):
                self.ok("install", "sparkle")
                motion = self.port_motion()
                lines = self.ok("install", *order, "--force")
                self.assertIn("installed party 0.1.0", lines)
                self.assertTrue((motion / "init.luau").is_file())
                self.ok("remove", "party", "sparkle", "--force")

    def test_a_loose_script_does_not_inherit_the_folder_dependencies(self):
        self.w.plugin("party", requires=["sparkle"])
        self.w.build()
        self.ok("install", "sparkle")
        self.port_motion()
        # h7 loads sparkle.luau, so the folder's lock needs do not apply.
        (core.plugins_dir(self.w.home) / "sparkle.luau").write_text("return {}\n")
        self.assertIn("installed party 0.1.0", self.ok("install", "party"))

    def test_a_loose_script_must_match_the_name_exactly(self):
        # h7 does not load Sparkle.luau for sparkle, even where case is ignored.
        own = core.plugins_dir(self.w.home) / "sparkle"
        (own / "src").mkdir(parents=True)
        (own / "plugin.toml").write_text('schema = 3\nname = "sparkle"\n')
        (own / "src" / "init.luau").write_text("-- my own\n")
        (core.plugins_dir(self.w.home) / "Sparkle.luau").write_text("return {}\n")
        err = self.fails("install", "celebrate")
        self.assertIn("celebrate needs sparkle, but your sparkle is a schema 3 plugin", err)

    def test_a_loose_script_in_place_of_a_schema_3_folder_counts_as_a_dependency(self):
        # h7 loads sparkle.luau, which replaces the folder.
        own = core.plugins_dir(self.w.home) / "sparkle"
        (own / "src").mkdir(parents=True)
        (own / "plugin.toml").write_text('schema = 3\nname = "sparkle"\n')
        (own / "src" / "init.luau").write_text("-- my own\n")
        (core.plugins_dir(self.w.home) / "sparkle.luau").write_text("return {}\n")
        self.assertIn("installed celebrate 0.1.0", self.ok("install", "celebrate"))
        self.assertEqual((own / "src" / "init.luau").read_text(), "-- my own\n")

    def test_a_schema_3_manifest_beside_a_root_init_does_not_count_as_a_dependency(self):
        # Half ported: h7 refuses a schema-3 manifest with its code at the root.
        own = core.plugins_dir(self.w.home) / "sparkle"
        own.mkdir(parents=True)
        (own / "plugin.toml").write_text('schema = 3\nname = "sparkle"\n')
        (own / "init.luau").write_text("-- left over\n")
        err = self.fails("install", "celebrate")
        self.assertIn("celebrate needs sparkle, but your sparkle is a schema 3 plugin", err)
        self.assertFalse((core.plugins_dir(self.w.home) / "celebrate").exists())
        self.assertEqual((own / "init.luau").read_text(), "-- left over\n")

    def test_a_schema_2_folder_still_counts_as_a_dependency(self):
        own = core.plugins_dir(self.w.home) / "sparkle"
        own.mkdir(parents=True)
        (own / "plugin.toml").write_text('schema = 2\nname = "sparkle"\n[x]\nschema = 3\n')
        (own / "init.luau").write_text("-- my own\n")
        self.assertIn("installed celebrate 0.1.0", self.ok("install", "celebrate"))
        self.assertEqual((own / "init.luau").read_text(), "-- my own\n")

    def test_a_schema_2_folder_with_a_src_init_still_counts_as_a_dependency(self):
        # h7 runs the root init.luau; src/ is only files then.
        own = core.plugins_dir(self.w.home) / "sparkle"
        (own / "src").mkdir(parents=True)
        (own / "plugin.toml").write_text('schema = 2\nname = "sparkle"\n')
        (own / "init.luau").write_text("-- my own\n")
        (own / "src" / "init.luau").write_text("-- a file\n")
        self.assertIn("installed celebrate 0.1.0", self.ok("install", "celebrate"))
        self.assertEqual((own / "init.luau").read_text(), "-- my own\n")

    def test_a_schema_3_manifest_with_a_byte_order_mark_does_not_count_as_a_dependency(self):
        own = core.plugins_dir(self.w.home) / "sparkle"
        own.mkdir(parents=True)
        (own / "plugin.toml").write_text('\ufeffschema = 3\nname = "sparkle"\n', encoding="utf-8")
        (own / "init.luau").write_text("-- left over\n")
        err = self.fails("install", "celebrate")
        self.assertIn("celebrate needs sparkle, but your sparkle is a schema 3 plugin", err)

    def test_a_forced_schema_3_folder_is_replaced_whatever_the_order(self):
        for order in (("celebrate", "sparkle"), ("sparkle", "celebrate")):
            with self.subTest(order=order):
                own = core.plugins_dir(self.w.home) / "sparkle"
                (own / "src").mkdir(parents=True)
                (own / "plugin.toml").write_text('schema = 3\nname = "sparkle"\n')
                (own / "src" / "init.luau").write_text("-- my own\n")
                lines = self.ok("install", *order, "--force")
                self.assertIn("installed sparkle 0.1.0", lines)
                self.assertIn("installed celebrate 0.1.0", lines)
                self.assertLess(lines.index("installed sparkle 0.1.0"), lines.index("installed celebrate 0.1.0"))
                self.assertTrue((own / "init.luau").is_file())
                self.ok("remove", "celebrate", "sparkle", "--force")
                shutil.rmtree(own, ignore_errors=True)


class LockTest(Base):
    def test_one_command_at_a_time_changes_a_home(self):
        # Two that overlapped each wrote back the lockfile they had read.
        with core.exclusive(self.w.home):
            with self.assertRaises(core.Failure) as caught:
                with core.exclusive(self.w.home, wait=0.3):
                    pass
            self.assertIn("another plugin command is still running", str(caught.exception))
            with mock.patch.object(core, "LOCK_WAIT", 0.3):
                code, lines = self.w.run("remove", "git")
            self.assertEqual(code, FAILED, lines)
            self.assertIn("another plugin command is still running", "\n".join(lines))
        # Free again once the first is done.
        with core.exclusive(self.w.home, wait=0.3):
            pass

    def test_the_lockfile_is_written_through_a_temporary_file_of_its_own(self):
        core.write_lock(self.w.home, {"version": 1, "plugins": {}, "removed": []})
        left = [p.name for p in core.plugins_dir(self.w.home).iterdir()]
        self.assertEqual(sorted(left), ["lock.json"])


class UpdateTest(Base):
    def setUp(self):
        super().setUp()
        self.w.plugin("sparkle", requires=["motion"])
        self.w.build()
        self.w.seed_defaults()
        self.ok("install", "sparkle")

    def bump(self):
        self.w.plugin("sparkle", code="return { v = 2 }\n", version="0.2.0", requires=["motion"])
        self.w.build()

    def test_update_brings_registry_plugins_up_to_the_index(self):
        self.assertEqual(self.ok("update"), ["everything is up to date"])
        self.bump()
        self.assertEqual(self.ok("update"), ["updated sparkle 0.1.0 -> 0.2.0"])
        self.assertEqual(self.w.lock()["plugins"]["sparkle"]["version"], "0.2.0")
        init = core.plugins_dir(self.w.home) / "sparkle/init.luau"
        self.assertEqual(init.read_text(), "return { v = 2 }\n")
        self.assertIn("motion is a default plugin: it updates with H7", self.ok("update", "motion"))

    def test_an_edited_plugin_is_not_overwritten_without_force(self):
        init = core.plugins_dir(self.w.home) / "sparkle/init.luau"
        init.write_text("-- mine\n")
        self.bump()
        self.assertIn("you changed its files since it was installed; --force", self.fails("update", "sparkle"))
        self.assertEqual(init.read_text(), "-- mine\n")
        self.assertIn("--force", self.fails("install", "sparkle"))
        self.assertEqual(self.ok("update", "--force"), ["updated sparkle 0.1.0 -> 0.2.0"])
        self.assertEqual(init.read_text(), "return { v = 2 }\n")

    def test_an_edited_plugin_does_not_stop_the_others_updating(self):
        self.w.plugin("celebrate")
        self.w.build()
        self.ok("install", "celebrate")
        init = core.plugins_dir(self.w.home) / "sparkle/init.luau"
        init.write_text("-- mine\n")
        self.bump()
        self.w.plugin("celebrate", code="return { v = 2 }\n", version="0.2.0")
        self.w.build()
        lines = self.ok("update")
        self.assertIn("updated celebrate 0.1.0 -> 0.2.0", lines)
        self.assertIn(
            "sparkle: kept as is: you changed its files since it was installed;"
            " h7 plugin update sparkle --force replaces them",
            lines,
        )
        self.assertEqual(init.read_text(), "-- mine\n")
        self.assertEqual(self.w.lock()["plugins"]["sparkle"]["version"], "0.1.0")

    def test_a_pinned_plugin_is_kept_unless_named(self):
        self.ok("install", "sparkle")
        lock = self.w.lock()
        lock["plugins"]["sparkle"]["pinned"] = True
        core.write_lock(self.w.home, lock)
        self.bump()
        lines = self.ok("update")
        self.assertIn("sparkle: kept at 0.1.0 (pinned; h7 plugin update sparkle updates it)", lines)
        self.assertEqual(self.w.lock()["plugins"]["sparkle"]["version"], "0.1.0")
        self.assertEqual(self.ok("update", "sparkle"), ["updated sparkle 0.1.0 -> 0.2.0"])
        self.assertNotIn("pinned", self.w.lock()["plugins"]["sparkle"])

    def test_a_folder_h7_did_not_install_is_not_replaced_without_force(self):
        self.w.plugin("mine")
        self.w.build()
        own = core.plugins_dir(self.w.home) / "mine"
        own.mkdir()
        (own / "init.luau").write_text("-- my own\n")
        self.assertIn("a plugin folder of that name exists that h7 did not install", self.fails("install", "mine"))
        self.assertEqual((own / "init.luau").read_text(), "-- my own\n")

    def test_a_schema_3_folder_h7_did_not_install_is_not_replaced_without_force(self):
        self.w.plugin("mine")
        self.w.build()
        own = core.plugins_dir(self.w.home) / "mine"
        (own / "src").mkdir(parents=True)
        (own / "plugin.toml").write_text('schema = 3\nname = "mine"\n')
        (own / "src" / "init.luau").write_text("-- my own\n")
        self.assertIn("mine", core.Home.open(self.w.home).installed())
        self.assertIn("a plugin folder of that name exists that h7 did not install", self.fails("install", "mine"))
        self.assertEqual((own / "src" / "init.luau").read_text(), "-- my own\n")


class RemoveTest(Base):
    def setUp(self):
        super().setUp()
        self.w.plugin("sparkle", requires=["motion"])
        self.w.build()
        self.w.seed_defaults()
        self.ok("install", "sparkle")

    def test_a_needed_plugin_is_not_removed_without_force(self):
        text = self.fails("remove", "motion")
        self.assertIn("agents, saver, sparkle, status, thinking, working need motion", text)
        self.assertTrue((core.plugins_dir(self.w.home) / "motion").is_dir())

    def test_removing_a_default_records_it_so_seeding_keeps_it_removed(self):
        lines = self.ok("remove", "saver")
        self.assertIn("removed saver (a default: it stays removed", lines[0])
        lock = self.w.lock()
        self.assertEqual(lock["removed"], ["saver"])
        self.assertNotIn("saver", lock["plugins"])
        self.assertFalse((core.plugins_dir(self.w.home) / "saver").exists())
        self.assertIn("saver  removed default", "\n".join(self.ok("list")))

    def test_an_edited_plugin_is_removed_only_with_force(self):
        (core.plugins_dir(self.w.home) / "sparkle/init.luau").write_text("-- mine\n")
        self.assertIn("--force removes it anyway", self.fails("remove", "sparkle"))
        self.assertEqual(self.ok("remove", "sparkle", "--force"), ["removed sparkle"])
        self.assertIn("is not installed", self.fails("remove", "sparkle"))


class ListingTest(Base):
    def test_search_info_and_list(self):
        self.w.plugin("sparkle", requires=["motion"], description="Text that glints")
        self.w.plugin("celebrate", requires=["sparkle"])
        self.w.build()
        self.w.seed_defaults()
        self.ok("install", "sparkle")
        self.assertEqual(
            self.ok("search", "glint"), ["sparkle 0.1.0  Text that glints  [installed]"]
        )
        self.assertEqual(len(self.ok("search")), 2 + len(DEFAULTS))
        self.assertIn("motion 0.2.0  motion plugin  [default]  [installed]", self.ok("search", "motion"))
        self.assertIn("  default:     yes: H7 ships it", self.ok("info", "motion"))
        self.assertIn("no plugin matches 'zzz'", self.ok("search", "zzz"))
        info = "\n".join(self.ok("info", "sparkle"))
        self.assertIn("requires:    motion", info)
        self.assertIn("installed:   0.1.0 from registry", info)
        (core.plugins_dir(self.w.home) / "sparkle/init.luau").write_text("-- mine\n")
        listed = self.ok("list")
        self.assertIn("sparkle 0.1.0  registry  edited", listed)
        self.assertIn("motion 0.2.0  default  [default]", listed)

    def test_list_marks_the_v1_plugins_the_server_does_not_load(self):
        self.w.build()
        self.w.seed_defaults("motion", "themes")
        root = core.plugins_dir(self.w.home)
        (root / "oldie").mkdir()
        (root / "oldie/init.luau").write_text("return {}\n")
        (root / "two").mkdir()
        (root / "two/plugin.toml").write_text('schema = 2\nname = "two"\n')
        (root / "two/init.luau").write_text("return {}\n")
        (root / "shiny/src").mkdir(parents=True)
        (root / "shiny/plugin.toml").write_text('schema = 3 # v2\nname = "shiny"\n\n[load]\nschema = 1\n')
        (root / "shiny/src/init.luau").write_text("return {}\n")
        (root / "loose.luau").write_text("return {}\n")
        env = {"H7_HOME": str(self.w.home), "H7_VERSION": "0.2.0"}

        def listed(gate):
            extra = {} if gate is None else {"H7_V1_GATE": gate}
            code, lines = cli.run(["list"], {**env, **extra})
            self.assertEqual(code, 0, lines)
            return {line.split()[0]: line for line in lines}

        # The server sets the gate: no v1 plugin loads, a default neither.
        lines = listed("on")
        for name in ("motion", "themes", "oldie", "two"):
            self.assertIn(
                f"  needs migrate: plugin API v1 code is not loaded (h7 plugin migrate {root / name})",
                lines[name],
            )
        self.assertNotIn("needs migrate", lines["shiny"])
        self.assertIn(
            f"(your script loose.luau)  needs migrate: plugin API v1 code is not loaded "
            f"(move it to {root / 'loose' / 'init.luau'}, then h7 plugin migrate {root / 'loose'})",
            lines["loose"],
        )
        # No gate (an older server, or its tests): nothing is marked.
        self.assertFalse(any("needs migrate" in line for line in listed(None).values()))

    def test_usage_and_unknown_commands(self):
        code, lines = cli.run([], {"H7_HOME": str(self.w.home)})
        self.assertEqual(code, 0)
        self.assertIn("h7 plugin <command>", lines[0])
        code, lines = cli.run(["frobnicate"], {"H7_HOME": str(self.w.home)})
        self.assertEqual(code, 2)
        self.assertEqual(lines[0], f"unknown command: frobnicate: {core.Codes.USAGE}")
        self.assertEqual(lines[1], "  next:   run h7 plugin --help to see what it takes")

    def test_json_mode_takes_argv_on_stdin_and_answers_on_stdout(self):
        self.w.build()
        env = {"H7_HOME": str(self.w.home)}
        out = io.StringIO()
        code = cli.run_json(io.StringIO(json.dumps(["list"])), out, env)
        result = json.loads(out.getvalue())
        self.assertEqual(code, 0)
        self.assertEqual(result["code"], 0)
        self.assertEqual(result["lines"], cli.run(["list"], env)[1])
        # One argument with spaces stays one.
        out = io.StringIO()
        argv = ["info", "a b", "--registry", str(self.w.registry)]
        cli.run_json(io.StringIO(json.dumps(argv)), out, env)
        result = json.loads(out.getvalue())
        self.assertEqual(result["code"], FAILED)
        self.assertIn("a b", result["lines"][0])
        # A usage error is in the result, not lost on stderr.
        out = io.StringIO()
        cli.run_json(io.StringIO(json.dumps(["install", "x", "--registry"])), out, env)
        result = json.loads(out.getvalue())
        self.assertEqual(result["code"], 2)
        self.assertTrue(any("expected one argument" in line for line in result["lines"]), result)
        for bad in ("not json", "{}", '["list", 1]'):
            out = io.StringIO()
            self.assertEqual(cli.run_json(io.StringIO(bad), out, env), 2)
            self.assertEqual(json.loads(out.getvalue())["code"], 2)

    def test_the_registry_comes_from_config_or_github(self):
        home = self.w.home
        r = core.Registry.locate(home, None, None, {})
        self.assertEqual(r.base, "https://raw.githubusercontent.com/hkfe/h7/master/plugin-registry")
        r = core.Registry.locate(home, None, "preview-iteration02", {})
        self.assertTrue(r.base.endswith("/preview-iteration02/plugin-registry"))
        (home / "config.toml").write_text('[plugins]\nregistry_ref = "v0.3.0"\n')
        self.assertTrue(core.Registry.locate(home, None, None, {}).base.endswith("/v0.3.0/plugin-registry"))
        r = core.Registry.locate(home, None, None, {"H7_REGISTRY": "/some/where"})
        self.assertEqual(r.base, "/some/where")
        self.assertFalse(r.remote)

    def test_config_without_tomllib_reads_literal_strings_dotted_keys_and_comments(self):
        # Python 3.9 and 3.10 have no tomllib; the README's own config
        # writes paths as literal strings.
        home = self.w.home
        github = "https://raw.githubusercontent.com/hkfe/h7/{}/plugin-registry"
        cases = [
            ("[plugins]\nregistry_ref = 'v1'\n", github.format("v1")),
            ("[plugins]  # where plugins come from\nregistry_ref = \"v2\"  # a tag\n", github.format("v2")),
            ("claude = 'C:\\x'\nplugins.registry_ref = \"v3\"\n[discord]\nregistry_ref = \"no\"\n", github.format("v3")),
            ("[plugins]\nregistry = 'C:\\Users\\me\\reg'\n", "C:\\Users\\me\\reg"),
            ("[plugins]\nregistry = \"C:\\\\reg\"\n", "C:\\reg"),
            ("[plugins.allowed]\nregistry_ref = \"no\"\n", github.format("master")),
        ]
        for text, base in cases:
            (home / "config.toml").write_text(text)
            with mock.patch.dict(sys.modules, {"tomllib": None}):
                self.assertEqual(core.Registry.locate(home, None, None, {}).base, base, text)
            if sys.version_info >= (3, 11):
                self.assertEqual(core.Registry.locate(home, None, None, {}).base, base, text)

    @unittest.skipIf(sys.version_info < (3, 11), "tomllib")
    def test_a_config_that_is_not_toml_is_warned_about(self):
        home = self.w.home
        (home / "config.toml").write_text("[plugins\nregistry_ref = 'v1'\n")
        err = io.StringIO()
        with redirect_stderr(err):
            r = core.Registry.locate(home, None, None, {})
        self.assertTrue(r.base.endswith("/master/plugin-registry"))
        self.assertIn("is not valid TOML", err.getvalue())

    def test_a_github_registry_is_read_at_one_commit(self):
        sha = "0123456789abcdef0123456789abcdef01234567"
        files = {"one/init.luau": b"return 1\n"}
        index = {"format": core.INDEX_FORMAT, "plugins": {"one": {
            "version": "1.0.0", "files": ["init.luau"], "hash": core.hash_files({"init.luau": files["one/init.luau"]}),
        }}}
        asked = []

        def urlopen(request, timeout):
            url = request.full_url
            asked.append(url)
            if url.startswith("https://api.github.com/"):
                self.assertEqual(request.get_header("Accept"), "application/vnd.github.sha")
                body = (sha + "\n").encode()
            elif url.endswith("/index.v2.json") or "/plugins/" in url:
                # No 0.5 layout (plugins/registry.toml) at this ref.
                raise core.urllib.error.HTTPError(url, 404, "Not Found", {}, None)
            elif url.endswith("/index.json"):
                body = json.dumps(index).encode()
            else:
                body = files[url.split("/plugin-registry/", 1)[1]]
            return mock.MagicMock(**{"__enter__.return_value.read.return_value": body})

        r = core.Registry.locate(self.w.home, None, "feature/x", {})
        with mock.patch.object(core.urllib.request, "urlopen", urlopen):
            self.assertEqual(r.download("one"), {"init.luau": b"return 1\n"})
        self.assertEqual(asked[0], "https://api.github.com/repos/hkfe/h7/commits/feature/x")
        raw = f"https://raw.githubusercontent.com/hkfe/h7/{sha}/plugin-registry/"
        layout = f"https://raw.githubusercontent.com/hkfe/h7/{sha}/plugins/registry.toml"
        self.assertEqual(asked[1:], [layout, raw + "index.v2.json", raw + "index.json", raw + "one/init.luau"])

        # No answer from the API: the branch, as before.
        asked.clear()
        r = core.Registry.locate(self.w.home, None, "master", {})

        def offline_api(request, timeout):
            if request.full_url.startswith("https://api.github.com/"):
                asked.append(request.full_url)
                raise core.urllib.error.URLError("rate limited")
            return urlopen(request, timeout)

        with mock.patch.object(core.urllib.request, "urlopen", offline_api):
            r.index()
        self.assertEqual(asked[-1], "https://raw.githubusercontent.com/hkfe/h7/master/plugin-registry/index.json")
        self.assertEqual(len([u for u in asked if "api.github.com" in u]), 1)

    def test_the_default_ref_is_the_branch_h7_was_built_from(self):
        home = self.w.home
        github = "https://raw.githubusercontent.com/hkfe/h7/{}/plugin-registry"
        built = {"H7_DEFAULT_REF": "preview-iteration02"}
        r = core.Registry.locate(home, None, None, built)
        self.assertEqual(r.base, github.format("preview-iteration02"))
        # --ref, H7_REGISTRY_REF and the config still come first.
        self.assertTrue(core.Registry.locate(home, None, "v1", built).base.endswith("/v1/plugin-registry"))
        both = dict(built, H7_REGISTRY_REF="v2")
        self.assertTrue(core.Registry.locate(home, None, None, both).base.endswith("/v2/plugin-registry"))
        (home / "config.toml").write_text('[plugins]\nregistry_ref = "v3"\n')
        self.assertTrue(core.Registry.locate(home, None, None, built).base.endswith("/v3/plugin-registry"))
        (home / "config.toml").unlink()
        # A branch with a slash is kept as one path segment.
        r = core.Registry.locate(home, None, None, {"H7_DEFAULT_REF": "feature/x"})
        self.assertEqual(r.base, github.format("feature%2Fx"))
        # Nothing usable: master.
        self.assertEqual(core.built_ref({"H7_DEFAULT_REF": "bad ref; rm"}), "master")
        self.assertEqual(core.built_ref({}), "master")

    def test_a_built_branch_github_does_not_have_falls_back_to_master(self):
        import urllib.error

        asked = []

        def urlopen(request, timeout=None):
            asked.append(request.full_url)
            url = request.full_url
            if "/master/" not in url or url.endswith("/index.v2.json") or "/plugins/" in url:
                raise urllib.error.HTTPError(request.full_url, 404, "Not Found", {}, None)
            return io.BytesIO(json.dumps({"format": core.INDEX_FORMAT, "plugins": {}}).encode())

        built = {"H7_DEFAULT_REF": "feature/gone"}
        with mock.patch.object(core.urllib.request, "urlopen", urlopen):
            r = core.Registry.locate(self.w.home, None, None, built)
            self.assertEqual(r.index()["plugins"], {})
            self.assertEqual(r.base, "https://raw.githubusercontent.com/hkfe/h7/master/plugin-registry")
            self.assertEqual(r.notes, ["no plugin registry on GitHub at feature/gone; using master's"])
            self.assertTrue(any("/feature%2Fgone/plugin-registry/index.json" in u for u in asked), asked)
            # A ref the user chose is never swapped for another.
            asked.clear()
            r = core.Registry.locate(self.w.home, None, "feature/gone", {})
            with self.assertRaises(core.Failure):
                r.index()
            self.assertEqual(len([u for u in asked if u.endswith("index.json")]), 1)

    def test_without_h7_default_ref_the_server_is_asked(self):
        server = self.w.home / "h7-server.exe"
        server.write_text("")
        done = mock.Mock(returncode=0, stdout="staging\n")
        with mock.patch.object(core.subprocess, "run", return_value=done) as run:
            self.assertEqual(core.built_ref({"H7_SERVER": str(server)}), "staging")
        self.assertEqual(run.call_args.args[0], [str(server), "--registry-ref"])
        failed = mock.Mock(returncode=1, stdout="")
        with mock.patch.object(core.subprocess, "run", return_value=failed):
            self.assertEqual(core.built_ref({"H7_SERVER": str(server)}), "master")
        with mock.patch.object(core.subprocess, "run", side_effect=OSError("nope")):
            self.assertEqual(core.built_ref({"H7_SERVER": str(server)}), "master")


class RegistryScriptTest(Base):
    def check(self, *options):
        err = io.StringIO()
        with redirect_stdout(io.StringIO()), redirect_stderr(err):
            code = registry_script.main(["check", *options], self.w.root)
        return code, err.getvalue()

    def test_device_names_are_refused_as_runtime_refuses_them(self):
        for name in ("con", "nul", "com1", "lpt9", "COM\u00b9", "lpt\u00b3.txt", "nul .txt", "COM1 .dat"):
            self.assertTrue(core.device_name(name), name)
        for name in ("console", "com10", "com", "comx"):
            self.assertFalse(core.device_name(name), name)
        with self.assertRaises(core.Failure):
            core.safe_name("con")
        self.assertEqual(core.safe_name("console"), "console")

    @unittest.skipIf(os.name == "nt", "Windows cannot make a folder named con")
    def test_a_device_name_is_refused_in_the_registry(self):
        self.w.plugin("con")
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("plugins/con: the name is a Windows device name", err)

    def test_build_history_comes_from_release_files_and_the_working_tree(self):
        self.w.plugin("sparkle", requires=["motion"], extra={"CHANGELOG.md": "## 0.1.0\nFirst.\n"})
        folder = self.w.registry / "sparkle"
        first = core.hash_dir(folder)
        one = self.w.commit()
        self.w.git("tag", "-a", "v0.2.0", "-m", "First release")
        (folder / "init.luau").write_text("-- unreleased\n")
        self.w.commit()
        self.w.git("tag", "preview")
        (folder / "lib").mkdir()
        (folder / "lib/a.luau").write_bytes(b"return 2\r\n")
        (folder / ".luaurc").write_text("{}")
        second = core.hash_dir(folder)
        two = self.w.commit()
        self.w.git("tag", "v0.10.0")
        self.w.plugin("sparkle", version="0.2.0", extra={"CHANGELOG.md": "## v0.2.0\nSecond.\n"})
        (self.w.registry / "yanked.toml").write_text('[sparkle]\n"0.1.0" = "Broken on Windows"\n')
        self.w.build()
        data = self.w.index_v2()
        self.assertEqual((data["format"], data["api"]), (2, "1.2.3"))
        self.assertRegex(data["generated_from"], r"^[0-9a-f]{40}$")
        sparkle = data["plugins"]["sparkle"]
        self.assertEqual(sparkle["latest"], "0.2.0")
        self.assertEqual(sparkle["authors"], ["test"])
        old, new = (sparkle["versions"][v] for v in ("0.1.0", "0.2.0"))
        self.assertEqual(
            old["builds"],
            [
                {"commit": one, "hash": first, "files": ["CHANGELOG.md", "init.luau", "plugin.toml"]},
                {"commit": two, "hash": second, "files": ["CHANGELOG.md", "init.luau", "lib/a.luau", "plugin.toml"]},
            ],
        )
        self.assertEqual(old["files"], ["CHANGELOG.md", "init.luau", "lib/a.luau", "plugin.toml"])
        self.assertEqual(old["dependencies"], {"motion": "*"})
        self.assertEqual(old["h7"], {"api": "^1", "min": "0.2.0"})
        self.assertEqual(old["notes"], "First.")
        self.assertEqual(old["yanked"], "Broken on Windows")
        self.assertEqual(new["builds"], [{"commit": None, "hash": core.hash_dir(folder), "files": new["files"]}])
        self.assertEqual(new["notes"], "Second.")
        self.assertIsNone(new["yanked"])
        motion = data["plugins"]["motion"]["versions"]["0.2.0"]
        self.assertEqual(motion["notes"], "See H7's changelog.")
        self.assertEqual(
            motion["builds"],
            [{"commit": None, "hash": core.hash_dir(self.w.registry / "motion"), "files": motion["files"]}],
        )
        self.w.commit()
        self.assertEqual(self.check("--verify-history"), (0, ""))
        (self.w.registry / "yanked.toml").write_text("")
        code, error = self.check()
        self.assertEqual(code, 1)
        self.assertIn("index.v2.json is out of date", error)
        self.assertNotIn("index.json is out of date", error)

    def test_notes_come_from_the_version_section_capped_in_bytes(self):
        self.w.plugin("sparkle")
        self.w.commit()
        self.w.git("tag", "v1.0.0")
        self.w.plugin("sparkle", version="0.2.0")
        log = self.w.registry / "sparkle/CHANGELOG.md"
        log.write_text("## 0.2.01\nOther.\n")
        # A schema-1 plugin may have no section: its notes are empty.
        self.w.build()
        self.assertEqual(self.w.index_v2()["plugins"]["sparkle"]["versions"]["0.2.0"]["notes"], "")
        heading = "# Changes\n## Unreleased\nLater.\n## [v0.2.0] - 2026-12-18\n\n"
        for body, expected in [
            ("### Added\n\n- This.", "### Added\n\n- This."),
            ("x" * 4100, "x" * 4096),
            ("a" + "é" * 2050, "a" + "é" * 2047),
        ]:
            log.write_text(heading + body + "\n\n## 0.1.0\nEarlier.\n", encoding="utf-8")
            self.w.build()
            self.assertEqual(self.w.index_v2()["plugins"]["sparkle"]["versions"]["0.2.0"]["notes"], expected)

    def test_a_reverted_hash_is_only_listed_once_and_head_is_last(self):
        plugin = self.w.registry / "motion"
        first = core.hash_dir(plugin)
        self.w.commit()
        self.w.git("tag", "v1.0.0")
        (plugin / "init.luau").write_text("-- changed\n")
        second = core.hash_dir(plugin)
        commit = self.w.commit()
        self.w.git("tag", "v1.0.1")
        (plugin / "init.luau").write_text("return {}\n")
        self.w.build()
        builds = self.w.index_v2()["plugins"]["motion"]["versions"]["0.2.0"]["builds"]
        self.assertEqual([(b["commit"], b["hash"]) for b in builds], [(commit, second), (None, first)])
        path = self.w.registry / "index.v2.json"
        path.write_text(path.read_text().replace(second, first))
        self.assertIn("index.v2.json is out of date", self.check("--verify-history")[1])

    def test_a_shallow_clone_cannot_write_or_verify_an_index(self):
        self.w.commit()
        self.w.git("tag", "v1.0.0")
        self.w.build()
        self.w.commit()
        shallow = self.w.root.parent / "shallow"
        self.w.git("clone", "--depth=1", "--no-local", str(self.w.root), str(shallow))
        paths = [shallow / "plugins" / name for name in ("index.json", "index.v2.json")]
        before = [path.read_bytes() for path in paths]
        (shallow / "plugins/motion/init.luau").write_text("-- changed\n")
        for args in (["build"], ["check"], ["check", "--verify-history"]):
            err = io.StringIO()
            with redirect_stderr(err):
                self.assertEqual(registry_script.main(args, shallow), 1)
            self.assertIn("shallow", err.getvalue())
        self.assertEqual([path.read_bytes() for path in paths], before)

    def test_a_clone_without_its_tags_cannot_drop_released_builds(self):
        self.w.commit()
        self.w.git("tag", "v1.0.0")
        (self.w.registry / "motion" / "init.luau").write_text("-- later\n")
        self.w.build()
        self.w.commit()
        self.w.git("tag", "-d", "v1.0.0")
        code, error = self.check()
        self.assertEqual(code, 1)
        self.assertIn("git fetch --tags", error)

    def test_a_schema_that_only_looks_like_1_is_refused(self):
        self.w.plugin("sparkle")
        toml = self.w.registry / "sparkle" / "plugin.toml"
        toml.write_text("schema = true\n" + toml.read_text())
        code, error = self.check()
        self.assertEqual(code, 1)
        self.assertIn("schema must be 1 or 2", error)

    def test_check_passes_on_a_built_registry_and_fails_when_stale(self):
        self.w.plugin("sparkle", requires=["motion"])
        self.w.build()
        self.assertEqual(self.check(), (0, ""))
        (self.w.root / "plugins/sparkle/init.luau").write_text("-- changed\n")
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("index.json is out of date", err)

    def test_scaffold_settings_and_types_are_allowed_but_do_not_change_the_index(self):
        self.w.plugin("sparkle")
        self.w.build()
        plugin = self.w.registry / "sparkle"
        for rel in (".luaurc", ".gitignore", ".h7-types/h7.d.luau", ".vscode/settings.json"):
            (plugin / rel).parent.mkdir(exist_ok=True)
            (plugin / rel).write_text("{}\n")
        self.assertEqual(self.check(), (0, ""))

    def test_check_still_rejects_other_hidden_and_backup_files(self):
        self.w.plugin("sparkle", extra={".env": "private", "init.luau~": "backup"})
        code, err = self.check()
        self.assertEqual(code, 1)
        for rel in (".env", "init.luau~"):
            self.assertIn(f"plugins/sparkle/{rel}: hidden, generated or backup", err)

    def test_check_finds_bad_names_dependencies_and_cycles(self):
        self.w.plugin("a", requires=["b"])
        self.w.plugin("b", requires=["a"])
        self.w.plugin("c", requires=["ghost"])
        self.w.plugin("needy", requires=["sparkle"], default=True)
        self.w.plugin("sparkle")
        (self.w.root / "plugins/Bad").mkdir()
        (self.w.root / "plugins/Bad/plugin.toml").write_text(manifest("Bad"))
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("plugins: a dependency cycle: a -> b -> a", err)
        self.assertIn("plugins/c: requires ghost, which is not in the registry", err)
        self.assertIn("plugins/needy: a default, requires sparkle, which is not a default", err)
        self.assertIn("plugins/Bad: no init.luau", err)
        self.assertIn("plugins/Bad: a name is lowercase", err)

    def test_check_finds_bad_manifests(self):
        self.w.plugin("x")
        p = self.w.root / "plugins/x/plugin.toml"
        p.write_text('name = "y"\nversion = "1"\nextra = 1\n')
        code, err = self.check()
        self.assertIn("missing description", err)
        self.assertIn("unknown key extra", err)
        self.assertIn("name 'y' is not the folder's name", err)
        self.assertIn("version is not MAJOR.MINOR.PATCH", err)

    def test_check_wants_permissions_known_and_matching_init_luau(self):
        self.w.plugin("namer")
        self.w.plugin("odd")
        (self.w.root / "plugins/namer/plugin.toml").write_text(
            manifest("namer") + 'permissions = ["model"]\n'
        )
        (self.w.root / "plugins/odd/plugin.toml").write_text(manifest("odd") + 'permissions = ["root"]\n')
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn(
            "plugins/namer: plugin.toml's permissions ['model'] do not match the .luau files' --! permissions lines []",
            err,
        )
        self.assertIn("plugins/odd/plugin.toml: unknown permission root", err)
        (self.w.root / "plugins/namer/init.luau").write_text("--! permissions: model\nreturn nil\n")
        (self.w.root / "plugins/odd/init.luau").write_text("--! permissions: presence\nreturn nil\n")
        (self.w.root / "plugins/odd/plugin.toml").write_text(
            manifest("odd") + 'permissions = ["presence"]\n'
        )
        self.w.build()
        self.assertEqual(self.check(), (0, ""))

    def test_check_accepts_the_notify_history_and_guard_permissions(self):
        self.w.plugin("finder", code="--! permissions: notify, history, guard\nreturn nil\n")
        (self.w.root / "plugins/finder/plugin.toml").write_text(
            manifest("finder") + 'permissions = ["notify", "history", "guard"]\n'
        )
        self.w.build()
        self.assertEqual(self.check(), (0, ""))

    def test_schema_1_permissions_are_the_service_registry_less_network(self):
        self.assertEqual(
            registry_script.PERMISSIONS,
            {"model", "presence", "run", "agents", "bypass", "sessions", "notify", "history", "manage", "guard"},
        )

    def test_header_words_match_h7_manifest(self):
        # Read back from a file, as the check reads a plugin: a lone
        # carriage return must stay inside its line, as in Rust.
        cases = json.loads((REPO / "devtools/qa/fixtures/header-words.json").read_text(encoding="utf-8"))
        folder = self.w.root / "probe"
        folder.mkdir()
        for rest, words in cases["cases"]:
            with self.subTest(rest=rest):
                self.assertEqual(registry_script.header_words(rest), words)
                code = f"--! permissions:{rest}\n--! run:{rest}\nreturn nil\n"
                (folder / "init.luau").write_bytes(code.encode("utf-8"))
                self.assertEqual(registry_script.folder_headers(folder), (set(words), set(words)))

    def test_check_reads_a_lone_carriage_return_as_rust_does(self):
        # Luau ends the comment at the CR, so `notify` is declared too.
        self.w.plugin("namer")
        (self.w.registry / "namer/init.luau").write_bytes(b"--! permissions: model\r-- notify\nreturn nil\n")
        (self.w.registry / "namer/plugin.toml").write_text(manifest("namer") + 'permissions = ["model"]\n')
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("plugin.toml's permissions ['model'] do not match the .luau files' --! permissions lines", err)
        self.assertIn("['--', 'model', 'notify']", err)

    def test_check_reads_the_headers_of_every_module(self):
        # H7 adds each required module's `--!` names, as h7-manifest reads
        # every .luau file of a schema-1 folder.
        sub = "--! permissions: notify\n--! run: git\nreturn {}\n"
        self.w.plugin("runner", code="--! permissions: run\n--! run: gh\nreturn nil\n", extra={"words.luau": sub})
        toml = self.w.registry / "runner/plugin.toml"
        toml.write_text(manifest("runner") + 'permissions = ["run"]\nrun = ["gh"]\n')
        err = self.check()[1]
        self.assertIn("plugin.toml's permissions ['run'] do not match the .luau files' --! permissions lines", err)
        self.assertIn("plugin.toml's run ['gh'] does not match the .luau files' --! run lines ['gh', 'git']", err)
        toml.write_text(manifest("runner") + 'permissions = ["notify", "run"]\nrun = ["gh", "git"]\n')
        self.w.build()
        self.assertEqual(self.check(), (0, ""))

    def test_schema_1_permissions_fail_rather_than_drop_a_key(self):
        table = (
            "// reason(\"commented\"),\n"
            "pub const SERVICES: &[Service] = &[\n"
            "    reason(\"model\"), // reason(\"note\")\n"
            "    reason(\"v2\"),\n"
            "    Service {\n        key: \"web\",\n        form: Form::Hosts,\n        hook: false,\n    },\n"
            "];\n"
        )
        self.assertEqual(registry_script.schema_1_permissions(table), {"model", "v2"})
        for broken in (
            "",
            table.replace("SERVICES", "LIST"),
            table.replace('reason("v2")', "reason(V2)"),
            table.replace('reason("v2")', 'reason("Bad-Key")'),
            table.replace("key: \"web\",", "name: \"web\","),
        ):
            with self.assertRaises(ValueError):
                registry_script.schema_1_permissions(broken)

    def test_check_fails_when_h7_manifest_lists_other_permissions(self):
        fake = mock.Mock(returncode=0, stdout="model\nextra\n", stderr="")
        with mock.patch.object(registry_script.subprocess, "run", return_value=fake):
            problems = registry_script.registry_problems(Path("h7-manifest"))
        self.assertEqual(len(problems), 1)
        self.assertIn("h7-manifest has ['extra', 'model']", problems[0])
        self.assertEqual(registry_script.registry_problems(None), [])

    @unittest.skipUnless(registry_script.manifest_tool(REPO), "needs the h7-manifest binary (H7_MANIFEST)")
    def test_schema_1_permissions_are_what_h7_manifest_says(self):
        self.assertEqual(registry_script.registry_problems(registry_script.manifest_tool(REPO)), [])

    def test_check_refuses_the_index_permission(self):
        self.w.plugin("finder", code="--! permissions: index\nreturn nil\n")
        (self.w.root / "plugins/finder/plugin.toml").write_text(
            manifest("finder") + 'permissions = ["index"]\n'
        )
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("unknown permission index", err)

    def test_check_wants_run_programs_declared_both_ways(self):
        self.w.plugin("runner", code="--! permissions: run\n--! run: gh, git\nreturn nil\n")
        toml = self.w.root / "plugins/runner/plugin.toml"
        toml.write_text(manifest("runner") + 'permissions = ["run"]\nrun = ["gh"]\n')
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn(
            "plugins/runner: plugin.toml's run ['gh'] does not match the .luau files' --! run lines ['gh', 'git']",
            err,
        )
        toml.write_text(manifest("runner") + 'permissions = ["run"]\n')
        self.assertIn("the run permission needs run = [the programs]", self.check()[1])
        toml.write_text(manifest("runner") + 'run = ["gh", "../x"]\n')
        err = self.check()[1]
        self.assertIn("run needs the run permission", err)
        self.assertIn("run: '../x' is not a bare program name", err)
        toml.write_text(manifest("runner") + 'permissions = ["run"]\nrun = ["gh", "git"]\n')
        self.w.build()
        self.assertEqual(self.check(), (0, ""))
        version = self.w.index_v2()["plugins"]["runner"]["versions"]["0.1.0"]
        self.assertEqual(version["permissions"], {"run": {"programs": ["gh", "git"]}})

    def test_the_index_marks_the_defaults(self):
        self.w.plugin("sparkle", requires=["motion"])
        self.w.build()
        index = json.loads((self.w.root / "plugins/index.json").read_text())
        marked = sorted(n for n, e in index["plugins"].items() if e.get("default"))
        self.assertEqual(marked, sorted(DEFAULTS))
        self.assertNotIn("default", index["plugins"]["sparkle"])

    def test_check_wants_the_defaults_at_h7s_version_and_bump_sets_it(self):
        self.w.plugin("sparkle", version="0.1.0", requires=["motion"])
        self.w.build()
        self.assertEqual(self.check(), (0, ""))
        (self.w.root / "Cargo.toml").write_text('[workspace]\n[workspace.package]\nversion = "0.3.1"\n')
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn(
            "plugins/motion/plugin.toml: a default, version 0.2.0 is not H7's 0.3.1 (Cargo.toml):"
            " run python devtools/scripts/registry.py bump",
            err,
        )
        self.assertNotIn("sparkle", err)
        out = io.StringIO()
        with redirect_stdout(out):
            self.assertEqual(registry_script.main(["bump"], self.w.root), 0)
        self.assertIn("bumped motion 0.2.0 -> 0.3.1", out.getvalue())
        self.assertEqual(self.check(), (0, ""))
        index = json.loads((self.w.root / "plugins/index.json").read_text())
        for name, entry in index["plugins"].items():
            wanted = ("0.1.0", "0.2.0") if name == "sparkle" else ("0.3.1", "0.3.1")
            self.assertEqual((entry["version"], entry["min_h7"]), wanted, name)
        # Bumping again changes nothing.
        with redirect_stdout(io.StringIO()) as again:
            registry_script.main(["bump"], self.w.root)
        self.assertNotIn("bumped", again.getvalue())

    def test_the_repos_registry_is_up_to_date(self):
        if registry_script.is_shallow(REPO):
            self.skipTest("the index job checks the repository with full history")
        err, out = io.StringIO(), io.StringIO()
        with mock.patch.object(registry_script, "V1_RETIRED", True):
            with redirect_stdout(out), redirect_stderr(err):
                code = registry_script.main(["check"], REPO)
        self.assertEqual(code, 0, err.getvalue())
        self.assertIn("the v1 indexes are retired", out.getvalue())

    def test_verify_history_says_there_is_none_once_the_v1_indexes_are_retired(self):
        self.w.build()
        out = io.StringIO()
        with mock.patch.object(registry_script, "V1_RETIRED", True):
            with redirect_stdout(out), redirect_stderr(io.StringIO()):
                self.assertEqual(registry_script.main(["check", "--verify-history"], self.w.root), 0)
        self.assertIn("no history to verify: the v1 indexes are retired", out.getvalue())

    def test_a_retired_registry_neither_writes_nor_compares_a_v1_index(self):
        with mock.patch.object(registry_script, "V1_RETIRED", True):
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                self.assertEqual(registry_script.main(["build"], self.w.root), 0)
            self.assertFalse((self.w.registry / "index.json").exists())
            self.assertFalse((self.w.registry / "index.v2.json").exists())


def manifest_v2(name, version="0.1.0", extra="", default=False):
    return (
        f'schema = 2\nname = "{name}"\nversion = "{version}"\ndescription = "{name} plugin"\nauthors = ["test"]\n'
        + ("default = true\n" if default else "")
        + '\n[h7]\napi = "^1.0"\n'
        + extra
    )


TOOL = registry_script.manifest_tool(REPO)


@unittest.skipIf(TOOL is None, "needs the h7-manifest binary (cargo build -p h7-manifest, or H7_MANIFEST)")
class RegistrySchema2Test(Base):
    """Schema-2 manifests, checked by the h7-manifest binary (CI's index
    job builds it)."""

    def setUp(self):
        super().setUp()
        patcher = mock.patch.dict("os.environ", {"H7_MANIFEST": str(TOOL)})
        patcher.start()
        self.addCleanup(patcher.stop)

    def newer(self, name, text, changelog="## 0.1.0\n\n- First.\n", code="return {}\n"):
        d = self.w.registry / name
        d.mkdir(exist_ok=True)
        (d / "plugin.toml").write_text(text, encoding="utf-8")
        (d / "init.luau").write_text(code, encoding="utf-8")
        if changelog is not None:
            (d / "CHANGELOG.md").write_text(changelog, encoding="utf-8")

    def check(self):
        err = io.StringIO()
        with redirect_stdout(io.StringIO()), redirect_stderr(err):
            code = registry_script.main(["check"], self.w.root)
        return code, err.getvalue()

    def test_a_mixed_tree_builds_and_index_json_is_unchanged(self):
        self.w.plugin("sparkle", requires=["motion"])
        self.w.build()
        before = (self.w.registry / "index.json").read_bytes()
        self.newer("shiny", manifest_v2("shiny", extra='[dependencies]\nsparkle = "*"\nmotion = "^0.2"\n'))
        self.assertIn("index.v2.json is out of date", self.check()[1])
        self.w.build()
        self.assertEqual((self.w.registry / "index.json").read_bytes(), before)
        shiny = self.w.index_v2()["plugins"]["shiny"]["versions"]["0.1.0"]
        self.assertEqual(shiny["dependencies"], {"sparkle": "*", "motion": "^0.2"})
        self.assertEqual(shiny["notes"], "- First.")
        self.assertEqual(self.check(), (0, ""))

    def test_a_tagged_schema_2_version_keeps_its_manifest_fields(self):
        extra = """
[dependencies]
motion = { version = "^0.2", optional = true }
[conflicts.other]
version = "*"
reason = "Same command"
[permissions]
presence = "Shares status"
[load]
lazy = true
events = ["thinking"]
[settings.enabled]
type = "bool"
default = true
[errors.broken]
level = "warn"
message = "Broken"
help = "Retry"
"""
        text = manifest_v2("shiny", extra=extra).replace("[h7]", 'changelog = "./NEWS.md"\n[h7]')
        self.newer("shiny", text, changelog=None)
        (self.w.registry / "shiny/NEWS.md").write_text("## 0.1.0\nNews.\n")
        commit = self.w.commit()
        self.w.git("tag", "v0.2.0")
        self.newer("shiny", manifest_v2("shiny", version="0.2.0"), changelog="## 0.2.0\nNext.\n")
        self.w.build()
        versions = self.w.index_v2()["plugins"]["shiny"]["versions"]
        old = versions["0.1.0"]
        self.assertEqual(old["builds"][0]["commit"], commit)
        self.assertEqual(old["optional"], {"motion": "^0.2"})
        self.assertEqual(old["dependencies"], {})
        self.assertEqual(old["conflicts"]["other"], {"version": "*", "reason": "Same command"})
        self.assertEqual(old["permissions"], {"presence": "Shares status"})
        self.assertEqual(old["lazy"], {"events": ["thinking"], "commands": [], "keys": [], "files": []})
        self.assertEqual((old["settings"], old["errors"], old["notes"]), (1, 1, "News."))
        self.assertEqual(versions["0.2.0"]["notes"], "Next.")

    def test_an_invalid_schema_2_manifest_fails_with_its_code(self):
        self.newer("shiny", manifest_v2("shiny", extra='colour = "red"\n'))
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("plugins/shiny: ", err)
        self.assertIn("h7/manifest_invalid", err)
        self.assertIn("colour", err)

    def test_a_schema_3_plugin_gets_no_index_entry(self):
        # The registry takes schema 3 (RegistrySchema3Test), but never in
        # the v1 indexes: index-entry refuses it.
        text = 'schema = 3\nname = "shiny"\nversion = "0.1.0"\ndescription = "shiny plugin"\n'
        self.newer("shiny", text)
        with self.assertRaises(registry_script.core.Failure) as raised:
            registry_script.v2_entry(self.w.registry / "shiny", TOOL, "shiny")
        self.assertIn("schema 3 plugins cannot go in the registry's index", str(raised.exception))

    def test_reserved_names_are_refused(self):
        self.newer("builtin", manifest_v2("builtin"))
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("plugins/builtin: ", err)

    def test_a_schema_2_dependency_must_exist(self):
        self.newer("shiny", manifest_v2("shiny", extra='[dependencies]\nghost = "*"\n'))
        code, err = self.check()
        self.assertIn("plugins/shiny: requires ghost, which is not in the registry", err)

    def test_a_schema_1_plugin_cannot_need_a_schema_2_one(self):
        self.newer("shiny", manifest_v2("shiny"))
        self.w.plugin("old", requires=["shiny"])
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("plugins/old: requires shiny, which uses schema 2", err)

    def test_a_schema_1_plugin_may_need_one_the_server_bridges(self):
        self.newer("motion", manifest_v2("motion"))
        self.w.plugin("old", requires=["motion"])
        code, err = self.check()
        self.assertNotIn("plugins/old: requires motion", err)

    def test_the_changelog_needs_a_section_for_the_version(self):
        self.newer("shiny", manifest_v2("shiny", version="0.2.0"))
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("CHANGELOG.md: no section for version 0.2.0", err)
        self.newer("shiny", manifest_v2("shiny", version="0.2.0"), changelog="# Changelog\n\n## [0.2.0] - 2026-12-18\n")
        self.w.build()
        self.assertEqual(self.check(), (0, ""))

    def test_the_changelog_rule_holds_once_the_v1_indexes_are_retired(self):
        self.newer("shiny", manifest_v2("shiny", version="0.2.0"))
        with mock.patch.object(registry_script, "V1_RETIRED", True):
            code, err = self.check()
            self.assertEqual(code, 1)
            self.assertIn("plugins/shiny/CHANGELOG.md: no section for version 0.2.0", err)
            self.newer("shiny", manifest_v2("shiny", version="0.2.0"), changelog="## 0.2.0\nNext.\n")
            self.assertEqual(self.check(), (0, ""))

    def test_a_lazy_plugin_may_not_set_lasting_things_when_it_loads(self):
        text = manifest_v2("shiny", extra='[load]\nlazy = true\nevents = ["thinking"]\n')
        self.newer("shiny", text, code="h7.theme({})\nreturn {}\n")
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("h7/plugin_lazy_lasting", err)

    def test_a_schema_2_default_follows_h7s_version_and_bump_sets_it(self):
        self.newer("shiny", manifest_v2("shiny", version="0.1.0", default=True, extra='[conflicts.x]\nversion = "*"\n'), changelog=None)
        code, err = self.check()
        self.assertIn("plugins/shiny/plugin.toml: a default, version 0.1.0 is not H7's 0.2.0", err)
        with redirect_stdout(io.StringIO()):
            registry_script.main(["bump"], self.w.root)
        text = (self.w.registry / "shiny/plugin.toml").read_text(encoding="utf-8")
        self.assertIn('version = "0.2.0"', text)
        self.assertIn('[conflicts.x]\nversion = "*"', text)
        self.assertEqual(self.check(), (0, ""))

    def test_without_the_binary_schema_2_is_a_clear_problem(self):
        self.newer("shiny", manifest_v2("shiny"))
        with mock.patch.dict("os.environ", {"H7_MANIFEST": str(self.w.root / "missing")}):
            with mock.patch.object(registry_script, "manifest_tool", return_value=None):
                code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("schema 2 needs the h7-manifest binary", err)



class CodedFailureTest(unittest.TestCase):
    """Each failure says its code and exits with its class's status (error
    codes spec 16)."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.env = {"H7_HOME": str(Path(temp.name) / "home")}

    def test_each_code_exits_with_its_class(self):
        self.assertEqual(codes.exit_status(core.Codes.USAGE), 2)
        self.assertEqual(codes.exit_status(core.Codes.NOT_IN_06), 2)
        self.assertEqual(codes.exit_status(core.Codes.FAILED), 5)
        self.assertEqual(codes.exit_status(core.Codes.TXN_RECOVERED), 5)
        for code in vars(core.Codes).values():
            if isinstance(code, str) and "/" in code:
                self.assertEqual(codes.CODES[code]["area"], "pkg", code)

    def test_a_usage_error_still_exits_2_with_its_code(self):
        for argv in (["install"], ["list", "--purge"], ["remove", "x", "--pur"], ["info", "--registry"]):
            with self.subTest(argv=argv):
                code, lines = cli.run(argv, self.env)
                self.assertEqual(code, 2, lines)
                said = [line for line in lines if line.endswith(f": {core.Codes.USAGE}")]
                self.assertEqual(len(said), 1, lines)
                self.assertEqual(lines[-1], "  next:   run h7 plugin --help to see what it takes")

    def test_a_failure_says_its_code_then_the_next_step(self):
        code, lines = cli.run(["info", "a b", "--registry", str(Path(self.env["H7_HOME"]) / "none")], self.env)
        self.assertEqual(code, 5, lines)
        self.assertTrue(lines[0].startswith("error: "), lines)
        self.assertTrue(lines[0].endswith(f": {core.Codes.FAILED}"), lines)
        self.assertEqual(lines[1], "  next:   read the message, fix what it names, then run it again")

    def test_bad_json_arguments_are_a_usage_error(self):
        out = io.StringIO()
        self.assertEqual(cli.run_json(io.StringIO("not json"), out, self.env), 2)
        result = json.loads(out.getvalue())
        self.assertTrue(result["lines"][0].endswith(f": {core.Codes.USAGE}"), result)

    def test_ctrl_c_exits_130(self):
        with mock.patch.object(cli, "run", side_effect=KeyboardInterrupt), \
                mock.patch.object(sys, "argv", ["h7pkg", "list"]):
            self.assertEqual(cli.main(["list"]), 130)
        self.assertEqual(codes.INTERRUPTED, 130)

if __name__ == "__main__":
    unittest.main()


class RegistrySchema3Test(Base):
    """Schema-3 manifests (the plugin API v2, plan M8): checked here without
    the h7-manifest binary, with their own version, and left out of the v1
    indexes."""

    def v3(self, name, version="0.5.0", entry=True):
        d = self.w.registry / name
        (d / "src").mkdir(parents=True, exist_ok=True)
        (d / "plugin.toml").write_text(
            f'schema = 3\nname = "{name}"\nversion = "{version}"\ndefault = true\n'
            '\n[dependencies]\ngroups = { version = "^1.2", optional = true }\n',
            encoding="utf-8",
        )
        if entry:
            (d / "src" / "init.luau").write_text("--!strict\n", encoding="utf-8")

    def check(self):
        err = io.StringIO()
        with redirect_stdout(io.StringIO()), redirect_stderr(err):
            code = registry_script.main(["check"], self.w.root)
        return code, err.getvalue()

    def test_a_schema_3_default_keeps_its_own_version_and_needs_no_binary(self):
        self.v3("cards")
        with mock.patch.object(registry_script, "manifest_tool", return_value=None):
            self.w.build()
            self.assertEqual(self.check(), (0, ""))
        self.assertNotIn("cards", self.w.index_v2()["plugins"])

    def test_a_schema_3_plugin_needs_src_init(self):
        self.v3("cards", entry=False)
        code, err = self.check()
        self.assertEqual(code, 1)
        self.assertIn("plugins/cards: no src/init.luau", err)

    def test_bump_leaves_a_schema_3_default_alone(self):
        self.v3("cards")
        with redirect_stdout(io.StringIO()):
            registry_script.main(["bump"], self.w.root)
        text = (self.w.registry / "cards" / "plugin.toml").read_text(encoding="utf-8")
        self.assertIn('version = "0.5.0"', text)


@unittest.skipIf(TOOL is None, "needs the h7-manifest binary (cargo build -p h7-manifest, or H7_MANIFEST)")
class InstallFromIndexV2Test(Base):
    """The handler reads index.v2.json when the registry has one: schema-2
    plugins install too; without one, index.json as before."""

    def setUp(self):
        super().setUp()
        patcher = mock.patch.dict("os.environ", {"H7_MANIFEST": str(TOOL)})
        patcher.start()
        self.addCleanup(patcher.stop)
        d = self.w.registry / "shiny"
        d.mkdir()
        extra = '[dependencies]\nmotion = "^0.2"\n'
        (d / "plugin.toml").write_text(manifest_v2("shiny", extra=extra), encoding="utf-8")
        (d / "init.luau").write_text("return {}\n", encoding="utf-8")
        (d / "CHANGELOG.md").write_text("## 0.1.0\n\n- First.\n", encoding="utf-8")
        self.w.plugin("sparkle", requires=["motion"])
        self.w.build()
        self.w.seed_defaults()

    def test_a_schema_2_plugin_installs_with_its_dependencies_from_index_v2(self):
        index = json.loads((self.w.registry / "index.json").read_text())
        self.assertNotIn("shiny", index["plugins"])
        self.assertEqual(self.ok("install", "shiny"), ["installed shiny 0.1.0"])
        lock = self.w.lock()
        build = self.w.index_v2()["plugins"]["shiny"]["versions"]["0.1.0"]["builds"][-1]
        self.assertEqual(lock["plugins"]["shiny"]["hash"], build["hash"])
        self.assertEqual(lock["plugins"]["shiny"]["requires"], ["motion"])
        self.assertTrue((core.plugins_dir(self.w.home) / "shiny" / "CHANGELOG.md").is_file())
        # A schema-1 plugin reads the same from either index.
        self.assertEqual(self.ok("install", "sparkle"), ["installed sparkle 0.1.0"])

    def test_without_index_v2_it_reads_index_json(self):
        (self.w.registry / "index.v2.json").unlink()
        self.assertIn("no plugin shiny in the registry", self.fails("install", "shiny"))
        self.assertEqual(self.ok("install", "sparkle"), ["installed sparkle 0.1.0"])

    def test_an_index_v2_of_another_format_is_refused(self):
        (self.w.registry / "index.v2.json").write_text('{"format": 3, "plugins": {}}')
        self.assertIn("this handler reads format 2: update H7", self.fails("install", "sparkle"))

    def test_a_yanked_latest_version_is_not_offered(self):
        path = self.w.registry / "index.v2.json"
        index = json.loads(path.read_text())
        index["plugins"]["shiny"]["versions"]["0.1.0"]["yanked"] = "broken"
        path.write_text(json.dumps(index))
        self.assertIn("no plugin shiny in the registry", self.fails("install", "shiny"))

    def test_available_lists_every_plugin_as_json_with_its_notes(self):
        self.ok("install", "shiny")
        lines = [l for l in self.ok("available") if l.startswith("{")]
        items = {i["name"]: i for i in map(json.loads, lines)}
        self.assertEqual(items["shiny"]["version"], "0.1.0")
        self.assertEqual(items["shiny"]["installed"], "0.1.0")
        self.assertFalse(items["shiny"]["edited"])
        # Installed as the registry has it: nothing to update.
        self.assertEqual(items["shiny"]["source"], "registry")
        self.assertFalse(items["shiny"]["update"])
        # A default updates with H7, never through update.
        self.assertEqual(items["motion"]["source"], "default")
        self.assertFalse(items["motion"]["update"])
        self.assertEqual(items["shiny"]["requires"], ["motion"])
        self.assertIn("First.", items["shiny"]["notes"])
        self.assertNotIn("installed", items["sparkle"])
        self.assertTrue(items["motion"]["default"])

    def test_available_says_update_when_the_registry_has_other_files(self):
        self.ok("install", "shiny")
        lock = self.w.lock()
        lock["plugins"]["shiny"]["hash"] = "0" * 64
        (core.plugins_dir(self.w.home) / "lock.json").write_text(json.dumps(lock))
        lines = [l for l in self.ok("available") if l.startswith("{")]
        items = {i["name"]: i for i in map(json.loads, lines)}
        self.assertTrue(items["shiny"]["update"])

    def test_the_flattened_entries_match_index_json_for_schema_1(self):
        v1 = json.loads((self.w.registry / "index.json").read_text())["plugins"]
        v2 = core.flatten_v2(self.w.index_v2())
        for name, entry in v1.items():
            self.assertEqual({k: v2[name].get(k) for k in entry}, entry, name)


class ConsentTest(Base):
    """A schema 3 plugin's install prompt and consent record go through
    ``h7-server plugin consent``: asked before anything is written when
    there is a terminal, recorded once installed; otherwise the report
    says what it runs without. The registry fixture is v1, so which
    downloads count as schema 3 is patched."""

    def setUp(self):
        super().setUp()
        self.w.plugin("sparkle", requires=["motion"])
        self.w.build()
        self.w.seed_defaults()
        self.server = self.w.home / "h7-server.exe"
        self.server.write_text("")
        self.calls = []
        self.ask_code = 0

    def fake(self, cmd, **kw):
        verb = cmd[3]
        if verb == "--ask":
            # The folder holds the download, before it is installed.
            folder = Path(cmd[-1])
            self.calls.append([*cmd[:-1], folder.name])
            self.assertTrue((folder / "plugin.toml").is_file())
            self.assertNotIn("sparkle", core.read_lock(self.w.home)["plugins"])
            self.assertEqual(kw.get("stdout"), 2)
            self.assertEqual(kw["env"]["H7_HOME"], str(self.w.home))
            said = "" if self.ask_code == 0 else "h7-server: nothing was installed: you did not allow it\n"
            return mock.Mock(returncode=self.ask_code, stdout="", stderr=said)
        self.calls.append(cmd)
        self.assertIn("sparkle", core.read_lock(self.w.home)["plugins"])
        out = {
            "--record": "recorded your consent for sparkle 0.1.0\n",
            "--check": "note: sparkle runs without notify until you allow it: run `h7 plugin consent sparkle` in a terminal\n",
        }[verb]
        return mock.Mock(returncode=0, stdout=out, stderr="")

    def install(self, *argv, interactive=False):
        env = {"H7_HOME": str(self.w.home), "H7_VERSION": "0.2.0", "H7_SERVER": str(self.server)}
        with mock.patch.object(core, "v2_downloads", lambda d: sorted(n for n in d if n == "sparkle")), \
                mock.patch.object(core.subprocess, "run", self.fake):
            return cli.run(["install", "sparkle", *argv, "--registry", str(self.w.registry)], env, interactive)

    def test_with_a_terminal_it_asks_first_then_records_the_yes(self):
        code, lines = self.install(interactive=True)
        self.assertEqual(code, 0, lines)
        s = str(self.server)
        self.assertEqual(
            self.calls,
            [[s, "plugin", "consent", "--ask", "sparkle"], [s, "plugin", "consent", "--record", "sparkle"]],
        )
        self.assertEqual(lines, ["installed sparkle 0.1.0", "recorded your consent for sparkle 0.1.0"])

    def test_a_no_installs_nothing(self):
        self.ask_code = 1
        code, lines = self.install(interactive=True)
        self.assertEqual(code, FAILED, lines)
        self.assertEqual(lines, core.coded("error: nothing was installed: you did not allow it", core.Codes.FAILED))
        self.assertNotIn("sparkle", core.read_lock(self.w.home)["plugins"])
        self.assertFalse((core.plugins_dir(self.w.home) / "sparkle").exists())

    def test_yes_answers_without_a_terminal(self):
        code, lines = self.install("--yes")
        self.assertEqual(code, 0, lines)
        s = str(self.server)
        self.assertEqual(
            self.calls,
            [[s, "plugin", "consent", "--ask", "--yes", "sparkle"], [s, "plugin", "consent", "--record", "sparkle"]],
        )

    def test_without_a_terminal_it_installs_and_says_what_is_left_out(self):
        code, lines = self.install()
        self.assertEqual(code, 0, lines)
        self.assertEqual(self.calls, [[str(self.server), "plugin", "consent", "--check", "sparkle"]])
        self.assertEqual(lines[0], "installed sparkle 0.1.0")
        self.assertIn("h7 plugin consent sparkle", lines[1])

    def test_v1_downloads_are_not_asked_about(self):
        self.assertEqual(
            core.v2_downloads({
                "old": {"plugin.toml": b'name = "old"\n'},
                "new": {"plugin.toml": b'schema = 3\nname = "new"\n'},
                "none": {"init.luau": b""},
            }),
            ["new"],
        )

    def test_yes_is_only_for_install_update_and_consent(self):
        code, lines = self.w.run("list", "--yes")
        self.assertEqual(code, 2, lines)
