"""Plugin data on removal, in a temporary H7 home."""

import stat
import tempfile
import unittest
from pathlib import Path

from h7pkg import cli, core


class DirectoryNameTest(unittest.TestCase):
    def test_store_directory_names(self):
        for name, directory in [
            ("sparkle", "sparkle"),
            ("2_fast-2", "2_fast-2"),
            ("Sparkle", "~537061726b6c65"),
            ("con", "~636f6e"),
            ("com1", "~636f6d31"),
            ("lpt9", "~6c707439"),
            ("com10", "com10"),
            ("a.b", "~612e62"),
            ("café", "~636166c3a9"),
            ("a" * 64, "a" * 64),
            ("a" * 65, "~" + "61" * 65),
            ("a" * 127, "~" + "61" * 127),
            ("a" * 128, "~hf1b498a676dd2d2bcba20b4a05a14e0d"),
            ("é" * 64, "~h465190c9500780fb8e8be9d95ecdc48d"),
        ]:
            with self.subTest(name=name):
                self.assertEqual(core.directory_name(name), directory)


class RemoveDataTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.env = {"H7_HOME": str(self.home)}
        self.data = self.home / "plugin-data" / "sparkle"
        home = core.Home.open(self.home)
        files = {"init.luau": b"return {}\n"}
        core.place(home, "sparkle", files)
        home.lock["plugins"]["sparkle"] = {"hash": core.hash_files(files)}
        home.save()

    def remove(self, *args):
        code, lines = cli.run(["remove", "sparkle", *args], self.env)
        self.assertEqual(code, 0, lines)
        return lines

    def test_keeps_data_and_reports_the_total_size_and_how_to_purge(self):
        (self.data / "nested").mkdir(parents=True)
        (self.data / "store").write_bytes(b"x" * 1024)
        (self.data / "nested" / "more").write_bytes(b"y" * 512)
        lines = self.remove()
        self.assertEqual(lines[0], "removed sparkle")
        self.assertIn(f"kept sparkle's data (1.5 KiB) in {self.data}", lines[1])
        self.assertIn("h7 plugin remove sparkle --purge", lines[1])
        self.assertFalse((self.home / "scripts" / "sparkle").exists())
        self.assertEqual((self.data / "store").read_bytes(), b"x" * 1024)
        self.assertFalse((self.data / ".purge").exists())

    def test_purge_deletes_data_with_an_unlocked_server_lock_file(self):
        (self.home / "server.lock").touch()
        self.data.mkdir(parents=True)
        store = self.data / "store"
        store.write_bytes(b"data")
        store.chmod(stat.S_IREAD)
        lines = self.remove("--purge")
        self.assertIn("deleted sparkle's data", lines[1])
        self.assertFalse(self.data.exists())

    def test_running_server_gets_a_marker_and_keeps_the_store(self):
        self.data.mkdir(parents=True)
        (self.data / "store").write_bytes(b"data")
        with (self.home / "server.lock").open("a+b") as held:
            self.assertTrue(core._try_lock(held))
            lines = self.remove("--purge")
        self.assertIn("the data is deleted when H7 next writes it", lines[1])
        self.assertTrue((self.data / ".purge").is_file())
        self.assertEqual((self.data / "store").read_bytes(), b"data")

    def test_purge_after_removal_does_not_change_the_plugin_lockfile(self):
        self.data.mkdir(parents=True)
        (self.data / "store").touch()
        self.assertIn("0 B", self.remove()[1])
        before = core.lock_path(self.home).read_bytes()
        lines = self.remove("--purge")
        self.assertIn("deleted sparkle's data", lines[0])
        self.assertFalse(self.data.exists())
        self.assertEqual(core.lock_path(self.home).read_bytes(), before)

    def test_purge_can_include_an_uninstalled_plugin_with_an_encoded_name(self):
        other = self.data.parent / "~612e62"
        other.mkdir(parents=True)
        (other / "store").touch()
        lines = self.remove("a.b", "--purge")
        self.assertIn("deleted a.b's data", lines[1])
        self.assertFalse(other.exists())
        self.assertFalse((self.home / "scripts" / "sparkle").exists())

    def test_purge_requires_the_full_option(self):
        self.data.mkdir(parents=True)
        code, lines = cli.run(["remove", "sparkle", "--p"], self.env)
        self.assertEqual(code, 2)
        self.assertIn("--purge", lines[0])
        self.assertTrue(self.data.is_dir())
        self.assertTrue((self.home / "scripts" / "sparkle").is_dir())

    def test_no_data_no_extra_line(self):
        self.assertEqual(self.remove(), ["removed sparkle"])
        self.assertFalse(self.data.exists())

    def test_empty_folder_no_extra_line(self):
        self.data.mkdir(parents=True)
        self.assertEqual(self.remove(), ["removed sparkle"])

    def test_purge_does_not_create_a_data_folder_for_a_running_server(self):
        with (self.home / "server.lock").open("a+b") as held:
            self.assertTrue(core._try_lock(held))
            self.assertEqual(self.remove("--purge"), ["removed sparkle"])
        self.assertFalse(self.data.exists())

    def test_purge_does_not_bypass_edit_checks(self):
        self.data.mkdir(parents=True)
        (self.home / "scripts" / "sparkle" / "init.luau").write_bytes(b"-- edited")
        code, lines = cli.run(["remove", "sparkle", "--purge"], self.env)
        self.assertEqual(code, 1)
        self.assertIn("--force", lines[0])
        self.assertTrue(self.data.is_dir())


class OptionOrderTest(RemoveDataTest):
    def test_purge_before_the_name(self):
        self.data.mkdir(parents=True)
        (self.data / "store").write_bytes(b"data")
        code, lines = cli.run(["remove", "--purge", "sparkle"], self.env)
        self.assertEqual(code, 0, lines)
        self.assertFalse(self.data.exists())
        # Nothing is left beside it either.
        self.assertEqual(list((self.home / "plugin-data").iterdir()), [])
