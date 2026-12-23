"""Disk cleanup: the oldest slot target dirs go first."""

import os

from _support import TempBox

from devbox_scheduler.cleanup import ensure_disk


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
