"""Plugin data on removal, in a temporary H7 home."""

import os
import stat
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from h7pkg import cli, codes, core

#: The status of a failed h7 plugin command.
FAILED = codes.exit_status(core.Codes.FAILED)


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
        self.retired = self.data.parent / ".purging-2251dfd32d4ff78df7860ee7140562a5"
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
        self.assertIn("the data is deleted when H7 next reads or writes it", lines[1])
        self.assertTrue((self.data / ".purge").is_file())
        self.assertEqual((self.data / "store").read_bytes(), b"data")

    def test_running_server_gets_a_fresh_id_for_each_purge(self):
        self.data.mkdir(parents=True)
        marker = self.data / ".purge"
        marker.touch()  # A marker from an older h7pkg.
        with (self.home / "server.lock").open("a+b") as held:
            self.assertTrue(core._try_lock(held))
            self.remove("--purge")
            first = marker.read_bytes()
            self.assertTrue(first)
            self.remove("--purge")
            second = marker.read_bytes()
            self.assertTrue(second)
            self.assertNotEqual(second, first)

    def test_server_can_retire_the_old_marker_while_a_new_one_is_published(self):
        self.data.mkdir(parents=True)
        marker = self.data / ".purge"
        marker.write_bytes(b"old")
        rename = core.rename

        def retire_first(source, target):
            if not self.retired.exists():
                self.data.rename(self.retired)
            rename(source, target)

        with (self.home / "server.lock").open("a+b") as held:
            self.assertTrue(core._try_lock(held))
            with mock.patch.object(core, "rename", retire_first):
                self.remove("--purge")
        self.assertEqual((self.retired / ".purge").read_bytes(), b"old")
        self.assertNotEqual(marker.read_bytes(), b"old")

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

    def test_purge_finishes_an_interrupted_deletion_for_one_encoded_name(self):
        # The server renamed a.b's store and deleted its marker before it stopped.
        # It hashes the escaped directory name (~612e62).
        retired = self.data.parent / ".purging-f9f65760e74ff78dc7c157da44867b39"
        retired.mkdir(parents=True)
        (retired / "store.json").write_bytes(b"old")
        self.retired.mkdir()
        code, lines = cli.run(["remove", "a.b", "--purge"], self.env)
        self.assertEqual(code, 0, lines)
        self.assertIn("deleted a.b's data", lines[0])
        self.assertFalse(retired.exists())
        self.assertTrue(self.retired.is_dir())

    def test_purge_removes_both_live_and_retired_data(self):
        for folder in (self.retired, self.data):
            folder.mkdir(parents=True)
            (folder / "store.json").write_bytes(b"data")
        self.remove("--purge")
        self.assertEqual(list(self.data.parent.iterdir()), [])

    def test_purge_leaves_retired_data_to_the_running_server(self):
        self.retired.mkdir(parents=True)
        with (self.home / "server.lock").open("a+b") as held:
            self.assertTrue(core._try_lock(held))
            self.remove("--purge")
        self.assertTrue(self.retired.is_dir())
        self.assertTrue((self.data / ".purge").read_bytes())

    @unittest.skipUnless(os.name == "posix", "directory fsync is Unix-only")
    def test_purge_syncs_the_parent_before_deleting_on_rename_and_recovery(self):
        self.data.mkdir(parents=True)
        (self.data / ".purge").write_bytes(b"pending")
        self.remove()

        def fail_sync(fd):
            self.assertTrue(os.path.samestat(os.fstat(fd), self.data.parent.stat()))
            raise OSError("sync failed")

        for attempt in ("rename", "recovery"):
            with self.subTest(attempt=attempt), mock.patch.object(os, "fsync", fail_sync):
                code, lines = cli.run(["remove", "sparkle", "--purge"], self.env)
                self.assertEqual(code, FAILED)
                self.assertIn("sync failed", lines[0])
                self.assertFalse(self.data.exists())
                self.assertEqual((self.retired / ".purge").read_bytes(), b"pending")
        self.remove("--purge")
        self.assertFalse(self.retired.exists())

    def test_offline_purge_can_be_retried_after_the_rename(self):
        self.data.mkdir(parents=True)
        (self.data / "store.json").write_bytes(b"data")
        self.remove()
        with mock.patch.object(core.shutil, "rmtree", side_effect=OSError("interrupted")):
            code, lines = cli.run(["remove", "sparkle", "--purge"], self.env)
        self.assertEqual(code, FAILED)
        self.assertIn("interrupted", lines[0])
        self.assertFalse(self.data.exists())
        self.assertTrue(self.retired.is_dir())
        self.remove("--purge")
        self.assertEqual(list(self.data.parent.iterdir()), [])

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

    def test_purge_marks_a_first_write_still_waiting_for_debounce(self):
        with (self.home / "server.lock").open("a+b") as held:
            self.assertTrue(core._try_lock(held))
            self.remove("--purge")
        self.assertTrue((self.data / ".purge").read_bytes())

    def test_purge_after_plain_removal_marks_a_pending_first_write(self):
        plugin = self.home / "scripts" / "a.b"
        plugin.mkdir()
        (plugin / "init.luau").write_bytes(b"return {}")
        with (self.home / "server.lock").open("a+b") as held:
            self.assertTrue(core._try_lock(held))
            self.remove("a.b", "--force")
            self.remove("a.b", "--purge")
        self.assertTrue((self.data / ".purge").read_bytes())
        self.assertTrue((self.data.parent / "~612e62" / ".purge").read_bytes())

    def test_live_purge_refuses_a_loose_script_that_would_keep_running(self):
        self.remove()
        loose = self.home / "scripts" / "sparkle.luau"
        loose.write_bytes(b"return {}")
        with (self.home / "server.lock").open("a+b") as held:
            self.assertTrue(core._try_lock(held))
            code, lines = cli.run(["remove", "sparkle", "--purge"], self.env)
        self.assertEqual(code, FAILED)
        self.assertIn("sparkle.luau", lines[0])
        self.assertFalse(self.data.exists())
        self.assertTrue(loose.is_file())

    def test_purge_rechecks_for_a_first_write_drained_at_shutdown(self):
        self.remove()
        try_lock = core._try_lock

        def finish_shutdown(handle):
            if Path(handle.name).name == "server.lock" and not self.data.exists():
                self.data.mkdir(parents=True)
                (self.data / "store.json").write_bytes(b"data")
            return try_lock(handle)

        with mock.patch.object(core, "_try_lock", finish_shutdown):
            lines = self.remove("--purge")
        self.assertIn("deleted sparkle's data", lines[0])
        self.assertFalse(self.data.exists())

    def test_offline_purge_without_data_needs_no_marker(self):
        self.assertEqual(self.remove("--purge"), ["removed sparkle"])
        self.assertFalse(self.data.exists())
        code, lines = cli.run(["remove", "sparkle", "--purge"], self.env)
        self.assertEqual(code, FAILED)
        self.assertIn("not installed", lines[0])

    def test_purge_does_not_bypass_edit_checks(self):
        self.data.mkdir(parents=True)
        (self.home / "scripts" / "sparkle" / "init.luau").write_bytes(b"-- edited")
        code, lines = cli.run(["remove", "sparkle", "--purge"], self.env)
        self.assertEqual(code, FAILED)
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
