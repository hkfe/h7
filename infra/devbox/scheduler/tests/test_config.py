"""Scheduler config and the box layout."""

import json
from pathlib import Path

from _support import TempBox

from devbox_scheduler.config import DEFAULTS, Config, Paths, load_config


class ConfigTest(TempBox):
    def test_defaults_match_the_shared_interface(self):
        self.assertEqual(
            DEFAULTS,
            {
                "slots": 8,
                "jobs_per_slot": 6,
                "mem_floor_gb": 16,
                "timeout_secs": 3600,
                "sccache_max_gb": 100,
                "disk_floor_gb": 80,
                "backend": "cargo",
            },
        )

    def test_a_missing_file_gives_the_defaults(self):
        cfg = load_config(self.tmp / "absent.json")
        self.assertEqual(cfg, Config(**DEFAULTS))

    def test_the_file_overrides_the_defaults(self):
        path = self.tmp / "scheduler.json"
        path.write_text(json.dumps({"slots": 3, "backend": "justrust"}))
        cfg = load_config(path)
        self.assertEqual(cfg.slots, 3)
        self.assertEqual(cfg.backend, "justrust")
        self.assertEqual(cfg.jobs_per_slot, 6)

    def test_bad_values_are_refused(self):
        path = self.tmp / "scheduler.json"
        for bad in ({"backend": "make"}, {"slots": 0}, {"slots": "8"}, {"timeout_secs": -1}):
            path.write_text(json.dumps(bad))
            with self.assertRaises(ValueError, msg=bad):
                load_config(path)


class PathsTest(TempBox):
    def test_layout(self):
        p = Paths(root=Path("/srv/devbox"), run=Path("/run/devbox"))
        self.assertEqual(p.mirror, Path("/srv/devbox/mirror.git"))
        self.assertEqual(p.slot_src(3), Path("/srv/devbox/slots/3/src"))
        self.assertEqual(p.slot_target(3), Path("/srv/devbox/slots/3/target"))
        self.assertEqual(p.sccache, Path("/srv/devbox/sccache"))
        self.assertEqual(p.job_dir("abc"), Path("/srv/devbox/jobs/abc"))
        self.assertEqual(p.socket, Path("/run/devbox/scheduler.sock"))
        self.assertEqual(p.idle_since, Path("/run/devbox/idle_since"))

    def test_env_overrides_the_roots(self):
        p = Paths.from_env({"DEVBOX_ROOT": "/x", "DEVBOX_RUN": "/y"})
        self.assertEqual(p.root, Path("/x"))
        self.assertEqual(p.run, Path("/y"))
        p = Paths.from_env({})
        self.assertEqual(p.root, Path("/srv/devbox"))
        self.assertEqual(p.run, Path("/run/devbox"))
