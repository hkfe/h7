"""Disk cleanup: the oldest slot target dirs go first; old job dirs are
pruned."""

import json
import os

from _support import TempBox

from devbox_scheduler.cleanup import drop_job_inputs, ensure_disk, prune_jobs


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
        removed = ensure_disk(self.paths, 4, 80, set(), lambda _p: 200.0)
        self.assertEqual(removed, [])
        self.assertTrue(self.paths.slot_target(0).exists())

    def test_all_idle_targets_go_when_the_floor_is_out_of_reach(self):
        self.make_targets({0: 300, 1: 100, 2: 200, 3: 400})
        # Free is 0 with all four; each removal frees 10; never reaches 80.
        removed = ensure_disk(self.paths, 4, 80, set(), self.disk(10, 0))
        self.assertEqual(removed, [1, 2, 0, 3])

    def test_stops_once_above_the_floor(self):
        self.make_targets({0: 300, 1: 100, 2: 200, 3: 400})
        # Free is 40 with all four; each removal frees 25; two removals reach 90.
        removed = ensure_disk(self.paths, 4, 80, set(), self.disk(25, 40))
        self.assertEqual(removed, [1, 2])
        self.assertFalse(self.paths.slot_target(1).exists())
        self.assertTrue(self.paths.slot_target(0).exists())

    def test_busy_slots_are_kept(self):
        self.make_targets({0: 300, 1: 100, 2: 200, 3: 400})
        removed = ensure_disk(self.paths, 4, 80, {1}, self.disk(25, 40))
        self.assertEqual(removed, [2, 0])
        self.assertTrue(self.paths.slot_target(1).exists())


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
