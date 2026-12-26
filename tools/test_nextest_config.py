"""Lint of .config/nextest.toml: no profile or override stops a test for
time. Run time is reported, never limited (the testing rules), so nothing in
the file may set `terminate-after`, the key that kills a slow test."""

import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONFIG = ROOT / ".config" / "nextest.toml"


def time_limits(config, path=""):
    """The dotted paths of every `terminate-after` in a parsed nextest
    config, in profiles, their overrides and any other table."""
    found = []
    if isinstance(config, dict):
        for key, value in config.items():
            where = f"{path}.{key}" if path else key
            if key == "terminate-after":
                found.append(where)
            found += time_limits(value, where)
    elif isinstance(config, list):
        for i, item in enumerate(config):
            found += time_limits(item, f"{path}[{i}]")
    return found


class NextestConfigTest(unittest.TestCase):
    def test_no_profile_or_override_stops_a_test_for_time(self):
        config = tomllib.loads(CONFIG.read_text(encoding="utf-8"))
        self.assertEqual(time_limits(config), [])

    def test_the_lint_finds_a_time_limit_wherever_it_is_set(self):
        cases = [
            ("a profile", '[profile.ci-unit]\nslow-timeout = { period = "60s", terminate-after = 5 }\n',
             ["profile.ci-unit.slow-timeout.terminate-after"]),
            ("an override", '[[profile.nightly.overrides]]\nfilter = "all()"\n'
             'slow-timeout = { period = "1s", terminate-after = 2 }\n',
             ["profile.nightly.overrides[0].slow-timeout.terminate-after"]),
            ("a period alone", '[profile.ci-unit]\nslow-timeout = { period = "60s" }\n', []),
            ("the string form", '[profile.ci-unit]\nslow-timeout = "60s"\n', []),
        ]
        for name, text, expected in cases:
            with self.subTest(name):
                self.assertEqual(time_limits(tomllib.loads(text)), expected)


if __name__ == "__main__":
    unittest.main()
