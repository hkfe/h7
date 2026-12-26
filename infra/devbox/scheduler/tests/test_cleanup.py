"""Disk cleanup: the watermarks, the size cap, the temp sweep, emergency
mode and job dir pruning."""

import json
import os
import time
import unittest
from unittest import mock

from _support import POSIX, TempBox, config

from devbox_scheduler.cleanup import (
    GB,
    clean_tmp,
    dir_size_bytes,
    drop_job_inputs,
    ensure_disk,
    measure_targets,
    move_target_aside,
    oversized_targets,
    prune_jobs,
    remove_tree,
    run_cleanup,
)


class CleanupTest(TempBox):
    def make_targets(self, ages):
        for slot, age in ages.items():
            target = self.paths.slot_target(slot)
            target.mkdir(parents=True)
            (target / "debug").write_text("x")
            os.utime(target, (age, age))

    def disk(self, per_target_gb, base_gb):
        """Free disk grows by per_target_gb for each removed target."""

        def reader(_path):
            present = sum(1 for n in range(4) if self.paths.slot_target(n).exists())
            return base_gb + (4 - present) * per_target_gb

        return reader

    def test_nothing_is_removed_with_enough_disk(self):
        self.make_targets({0: 100, 1: 200})
        removed = ensure_disk(self.paths, 4, 80, 120, set(), lambda _p: 200.0)
        self.assertEqual(removed, [])
        self.assertTrue(self.paths.slot_target(0).exists())

    def test_nothing_is_removed_between_the_floor_and_the_target(self):
        self.make_targets({0: 100, 1: 200})
        removed = ensure_disk(self.paths, 4, 80, 120, set(), lambda _p: 90.0)
        self.assertEqual(removed, [])

    def test_all_idle_targets_go_when_the_target_is_out_of_reach(self):
        self.make_targets({0: 300, 1: 100, 2: 200, 3: 400})
        # Free is 0 with all four; each removal frees 10; never reaches 120.
        removed = ensure_disk(self.paths, 4, 80, 120, set(), self.disk(10, 0))
        self.assertEqual(removed, [1, 2, 0, 3])

    def test_stops_at_the_target_not_the_floor(self):
        self.make_targets({0: 300, 1: 100, 2: 200, 3: 400})
        # Free is 40 with all four; each removal frees 25. Two removals
        # pass the floor (90), the third reaches the target (115 >= 110).
        removed = ensure_disk(self.paths, 4, 80, 110, set(), self.disk(25, 40))
        self.assertEqual(removed, [1, 2, 0])
        self.assertFalse(self.paths.slot_target(0).exists())
        self.assertTrue(self.paths.slot_target(3).exists())

    def test_busy_slots_are_kept(self):
        self.make_targets({0: 300, 1: 100, 2: 200, 3: 400})
        removed = ensure_disk(self.paths, 4, 80, 120, {1, 3}, self.disk(25, 0))
        self.assertEqual(removed, [2, 0])
        self.assertTrue(self.paths.slot_target(1).exists())
        self.assertTrue(self.paths.slot_target(3).exists())

    def test_an_emergency_removes_every_idle_target(self):
        self.make_targets({0: 300, 1: 100, 2: 200, 3: 400})
        # Even with the target reached after the first, all idle ones go.
        removed = ensure_disk(self.paths, 4, 80, 120, {3}, self.disk(200, 0), emergency=True)
        self.assertEqual(removed, [1, 2, 0])
        self.assertTrue(self.paths.slot_target(3).exists())

    def test_dir_size_counts_nested_files(self):
        root = self.tmp / "tree"
        (root / "a" / "b").mkdir(parents=True)
        (root / "a" / "b" / "f").write_bytes(b"x" * 100_000)
        (root / "g").write_bytes(b"y" * 50_000)
        self.assertGreaterEqual(dir_size_bytes(root), 150_000)
        self.assertEqual(dir_size_bytes(self.tmp / "absent"), 0)

    @unittest.skipUnless(POSIX, "symlinks")
    def test_dir_size_does_not_follow_symlinks(self):
        outside = self.tmp / "outside"
        outside.mkdir()
        (outside / "big").write_bytes(b"x" * 1_000_000)
        root = self.tmp / "tree"
        root.mkdir()
        (root / "link").symlink_to(outside)
        self.assertLess(dir_size_bytes(root), 100_000)

    def test_only_idle_targets_over_the_cap_are_oversized(self):
        self.make_targets({0: 300, 1: 100, 2: 200})
        sizes = {0: 30 * GB, 1: 10 * GB, 2: 40 * GB}

        def sizer(path):
            return sizes[int(path.parent.name)]

        self.assertEqual(oversized_targets(self.paths, 4, {2}, 25, sizer), [(0, 30 * GB)])
        self.assertEqual(oversized_targets(self.paths, 4, set(), 0, sizer), [], "a cap of 0 is off")

    def test_measure_targets_sizes_busy_slots_too_but_skips_cleaning_ones(self):
        self.make_targets({0: 300, 1: 100, 2: 200})
        sizes = {0: 30 * GB, 1: 10 * GB, 2: 40 * GB}

        def sizer(path):
            return sizes[int(path.parent.name)]

        self.assertEqual(measure_targets(self.paths, 4, skip={1}, sizer=sizer), {0: 30 * GB, 2: 40 * GB})


class SlotTrashTest(TempBox):
    def test_move_target_aside_is_a_rename_into_the_trash(self):
        target = self.paths.slot_target(2)
        (target / "debug").mkdir(parents=True)
        (target / "debug" / "f").write_bytes(b"x" * 100)
        aside = move_target_aside(self.paths, 2, 1234.0)
        self.assertFalse(target.exists())
        self.assertEqual(aside.parent, self.paths.trash)
        self.assertTrue(aside.name.startswith("slot2-1234-"))
        self.assertEqual((aside / "debug" / "f").read_bytes(), b"x" * 100)
        self.assertIsNone(move_target_aside(self.paths, 2, 1235.0), "no target, nothing to move")

    def test_remove_tree_counts_what_it_deletes(self):
        root = self.tmp / "gone"
        (root / "a" / "b").mkdir(parents=True)
        (root / "a" / "f").write_bytes(b"x" * 5000)
        (root / "a" / "b" / "g").write_bytes(b"y" * 7000)
        expected = dir_size_bytes(root)
        progress = [0]
        freed = remove_tree(root, progress)
        self.assertFalse(root.exists())
        self.assertGreaterEqual(freed, expected)
        self.assertEqual(progress[0], freed)
        self.assertEqual(remove_tree(root), 0, "a missing tree frees nothing")


def old(path, age, now=None):
    t = (now or time.time()) - age
    os.utime(path, (t, t), follow_symlinks=not os.path.islink(path))


class TmpCleanupTest(TempBox):
    HOURS = 3600

    def setUp(self):
        super().setUp()
        self.t = self.tmp / "t"
        self.t.mkdir()
        self.now = time.time()
        self.cutoff = self.now - 6 * self.HOURS

    def uid(self):
        return os.lstat(self.t).st_uid

    def make_tree(self, name, age, inner_age=None):
        d = self.t / name
        (d / "sub").mkdir(parents=True)
        f = d / "sub" / "f"
        f.write_bytes(b"x" * 1000)
        old(f, age if inner_age is None else inner_age)
        old(d / "sub", age)
        old(d, age)
        return d

    def names(self):
        return sorted(p.name for p in self.t.iterdir())

    def test_old_entries_go_and_recent_ones_stay(self):
        self.make_tree("um", 7 * self.HOURS)
        self.make_tree("flake-1", 1 * self.HOURS)
        stale = self.t / "rb-log"
        stale.write_text("x")
        old(stale, 10 * self.HOURS)
        removed = clean_tmp(self.t, self.cutoff, self.uid())
        self.assertEqual(sorted(name for name, _ in removed), ["rb-log", "um"])
        self.assertTrue(all(size > 0 for _, size in removed))
        self.assertEqual(self.names(), ["flake-1"])

    def test_an_old_dir_with_a_recent_file_deep_inside_stays(self):
        self.make_tree("h7perf-1", 9 * self.HOURS, inner_age=60)
        self.assertEqual(clean_tmp(self.t, self.cutoff, self.uid()), [])
        self.assertEqual(self.names(), ["h7perf-1"])

    def test_other_users_entries_stay(self):
        self.make_tree("um", 7 * self.HOURS)
        self.assertEqual(clean_tmp(self.t, self.cutoff, self.uid() + 1), [])
        self.assertEqual(clean_tmp(self.t, self.cutoff, None), [], "no uid, no sweep")
        self.assertEqual(self.names(), ["um"])

    def test_other_users_entries_stay_by_st_uid(self):
        self.make_tree("theirs", 7 * self.HOURS)
        self.make_tree("mine", 7 * self.HOURS)
        real = os.lstat
        me = self.uid()

        def lstat(path, *a, **kw):
            st = real(path, *a, **kw)
            if os.path.basename(path) == "theirs":
                return mock.Mock(st_uid=me + 1, st_mode=st.st_mode, st_mtime=st.st_mtime)
            return st

        with mock.patch("devbox_scheduler.cleanup.os.lstat", lstat):
            removed = clean_tmp(self.t, self.cutoff, me)
        self.assertEqual([name for name, _ in removed], ["mine"])
        self.assertEqual(self.names(), ["theirs"])

    def test_kept_paths_and_their_parents_stay(self):
        run = self.make_tree("run", 7 * self.HOURS)
        self.make_tree("srv", 7 * self.HOURS)
        removed = clean_tmp(self.t, self.cutoff, self.uid(), keep=[run, self.t / "srv" / "slots" / "3"])
        self.assertEqual(removed, [])
        self.assertEqual(self.names(), ["run", "srv"])

    def test_the_cutoff_can_be_older_than_the_max_age(self):
        # A job that started 8 hours ago may own an entry touched 7 hours ago.
        self.make_tree("job-tmp", 7 * self.HOURS)
        self.assertEqual(clean_tmp(self.t, self.now - 8 * self.HOURS, self.uid()), [])

    @unittest.skipUnless(POSIX, "symlinks and sockets")
    def test_symlinks_are_not_followed(self):
        outside = self.tmp / "outside"
        outside.mkdir()
        keep_me = outside / "keep"
        keep_me.write_text("recent")  # recent: following the link would keep the dir
        d = self.make_tree("um", 7 * self.HOURS)
        link = d / "out"
        link.symlink_to(outside)
        old(link, 7 * self.HOURS)
        old(d, 7 * self.HOURS)
        top = self.t / "toplink"
        top.symlink_to(outside)
        old(top, 7 * self.HOURS)
        removed = clean_tmp(self.t, self.cutoff, self.uid())
        self.assertEqual(sorted(name for name, _ in removed), ["toplink", "um"])
        self.assertEqual(self.names(), [])
        self.assertTrue(keep_me.exists(), "the link's target is untouched")

    @unittest.skipUnless(POSIX, "unix sockets")
    def test_a_tree_holding_a_socket_stays(self):
        import socket

        d = self.make_tree("tmux-1000", 7 * self.HOURS)
        sock = socket.socket(socket.AF_UNIX)
        try:
            sock.bind(str(d / "default"))
            old(d / "default", 7 * self.HOURS)
            old(d, 7 * self.HOURS)
            self.assertEqual(clean_tmp(self.t, self.cutoff, self.uid()), [])
        finally:
            sock.close()

    @unittest.skipUnless(POSIX and hasattr(os, "geteuid") and os.geteuid() != 0, "permissions")
    def test_unreadable_entries_are_skipped(self):
        d = self.make_tree("locked", 7 * self.HOURS)
        os.chmod(d / "sub", 0)
        try:
            self.assertEqual(clean_tmp(self.t, self.cutoff, self.uid()), [])
        finally:
            os.chmod(d / "sub", 0o755)


class RunCleanupTest(TempBox):
    def setUp(self):
        super().setUp()
        self.cfg = config(slots=4, disk_floor_gb=80, disk_target_gb=120, slot_target_max_gb=25)
        for n in range(4):
            self.paths.slot_target(n).mkdir(parents=True)
            os.utime(self.paths.slot_target(n), (100 + n, 100 + n))

    def test_the_size_cap_runs_only_when_asked(self):
        big = {0}

        def sizer(path):
            return 30 * GB if int(path.parent.name) in big else GB

        with mock.patch("devbox_scheduler.cleanup.dir_size_bytes", sizer):
            r = run_cleanup(self.paths, self.cfg, set(), lambda _p: 500.0, time.time(), uid=None)
            self.assertEqual(r.removed, [])
            self.assertTrue(self.paths.slot_target(0).exists())
            r = run_cleanup(self.paths, self.cfg, set(), lambda _p: 500.0, time.time(), uid=None, size_check=True)
        self.assertEqual(r.removed, [("slot 0 target", "size cap")])
        self.assertEqual(r.reason, "size cap")
        self.assertFalse(self.paths.slot_target(0).exists())
        self.assertTrue(self.paths.slot_target(1).exists())

    def test_the_report_counts_disk_and_temp_space(self):
        stale = self.paths.tmp / "um"
        stale.write_bytes(b"x" * 4096)
        old(stale, 7 * 3600)
        free = iter([10.0, 10.0, 70.0, 130.0, 130.0])
        r = run_cleanup(
            self.paths,
            self.cfg,
            {2, 3},
            lambda _p: next(free),
            time.time(),
            uid=os.lstat(self.paths.tmp).st_uid,
            tmp=True,
        )
        self.assertEqual([w for w, _ in r.removed][:2], ["slot 0 target", "slot 1 target"])
        self.assertEqual(r.removed[2][1], "old temp")
        self.assertEqual((r.free_before, r.free_after), (10.0, 130.0))
        self.assertGreater(r.freed_gb, 120.0)
        self.assertEqual(r.reason, "low disk, old temp")
        self.assertTrue(self.paths.slot_target(2).exists())

    def test_the_report_counts_deleted_bytes_when_jobs_eat_the_space(self):
        # Running jobs wrote as much as cleanup deleted: free disk did not
        # move, but the report still says what went.
        for n in (0, 1):
            (self.paths.slot_target(n) / "blob").write_bytes(b"x" * 1_000_000)
        r = run_cleanup(self.paths, self.cfg, {2, 3}, lambda _p: 10.0, time.time(), uid=None)
        self.assertEqual([w for w, _ in r.removed], ["slot 0 target", "slot 1 target"])
        self.assertGreaterEqual(r.target_bytes, 2_000_000)
        self.assertGreater(r.freed_gb, 0.0)

    def test_the_size_check_reports_every_slot_size(self):
        def sizer(path):
            return {"0": 30 * GB, "1": GB, "2": 40 * GB, "3": GB}[path.parent.name]

        with mock.patch("devbox_scheduler.cleanup.dir_size_bytes", sizer):
            r = run_cleanup(
                self.paths, self.cfg, {2}, lambda _p: 500.0, time.time(), uid=None, size_check=True, cleaning={3}
            )
        self.assertEqual(r.sizes, {0: 0, 1: GB, 2: 40 * GB}, "a removed target counts as empty")
        self.assertEqual(r.removed, [("slot 0 target", "size cap")], "the busy slot 2 is only reported")
        self.assertEqual(r.oversized_busy, [2])


class PruneJobsTest(TempBox):
    NOW = 1_000_000.0

    def make_job(self, job_id, state, age):
        d = self.paths.job_dir(job_id)
        d.mkdir(parents=True)
        status = d / "status.json"
        status.write_text(json.dumps({"id": job_id, "state": state}))
        (d / "log").write_text("out\n")
        t = self.NOW - age
        os.utime(status, (t, t))
        return d

    def test_finished_jobs_lose_their_bundle_and_patch(self):
        d = self.make_job("j", "done", 0)
        (d / "bundle").write_bytes(b"b")
        (d / "patch").write_bytes(b"p")
        drop_job_inputs(d)
        drop_job_inputs(d)  # twice is fine
        self.assertEqual(sorted(p.name for p in d.iterdir()), ["log", "status.json"])

    def test_old_done_jobs_go_and_running_ones_stay(self):
        week = 7 * 24 * 3600
        self.make_job("old", "done", week + 10)
        self.make_job("new", "done", 10)
        self.make_job("run", "running", week + 10)
        removed = prune_jobs(self.paths, self.NOW)
        self.assertEqual(removed, ["old"])
        self.assertEqual(sorted(p.name for p in self.paths.jobs.iterdir()), ["new", "run"])

    def test_only_the_newest_are_kept(self):
        for i in range(5):
            self.make_job(f"j{i}", "done", 100 - i)  # j4 is the newest
        self.make_job("q", "queued", 1000)
        removed = prune_jobs(self.paths, self.NOW, keep=2)
        self.assertEqual(sorted(removed), ["j0", "j1", "j2"])
        self.assertEqual(sorted(p.name for p in self.paths.jobs.iterdir()), ["j3", "j4", "q"])
