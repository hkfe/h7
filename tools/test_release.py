"""The release helper, .github/scripts/release.py, on a scratch copy of
the version files (no git, no network)."""

import importlib.util
import json
import shutil
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "release.py"

spec = importlib.util.spec_from_file_location("release", SCRIPT)
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        (self.dir / "clients" / "tui").mkdir(parents=True)
        for name in ["Cargo.toml", "CHANGELOG.md", "clients/tui/package.json", "clients/tui/package-lock.json"]:
            shutil.copy(ROOT / name, self.dir / name)
        for attr, name in [
            ("ROOT", ""),
            ("CARGO_TOML", "Cargo.toml"),
            ("CHANGELOG", "CHANGELOG.md"),
            ("TUI_PACKAGE", "clients/tui/package.json"),
            ("TUI_LOCK", "clients/tui/package-lock.json"),
        ]:
            old = getattr(release, attr)
            setattr(release, attr, self.dir / name if name else self.dir)
            self.addCleanup(setattr, release, attr, old)

    def test_set_version_moves_cargo_and_the_tui_together(self):
        release.set_version("9.8.7-rc.1")
        self.assertEqual(release.current_version(), "9.8.7-rc.1")
        package = json.loads((self.dir / "clients/tui/package.json").read_text(encoding="utf-8"))
        lock = json.loads((self.dir / "clients/tui/package-lock.json").read_text(encoding="utf-8"))
        self.assertEqual(package["version"], "9.8.7-rc.1")
        self.assertEqual(lock["version"], "9.8.7-rc.1")
        self.assertEqual(lock["packages"][""]["version"], "9.8.7-rc.1")
        # Only the root's versions change, never a dependency's.
        before = json.loads((ROOT / "clients/tui/package-lock.json").read_text(encoding="utf-8"))
        for name, entry in before["packages"].items():
            if name:
                self.assertEqual(lock["packages"][name].get("version"), entry.get("version"), name)

    def test_the_first_release_lists_no_pull_requests(self):
        prs = self.dir / "prs.json"
        prs.write_text(json.dumps([{"number": 1, "title": "Old", "mergeCommit": {"oid": "HEAD"}}]), encoding="utf-8")
        # Its own notes: the repo's [Unreleased] is empty right after a release.
        (self.dir / "CHANGELOG.md").write_text(
            "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- A thing.\n", encoding="utf-8"
        )
        release.write_changelog("9.9.9", "2026-01-01", prs, None)
        section = release.changelog_section("9.9.9")
        self.assertIn("### Added", section)
        self.assertNotIn("Old", section)
        self.assertIn("## [Unreleased]\n\n## [9.9.9] - 2026-01-01", (self.dir / "CHANGELOG.md").read_text(encoding="utf-8"))

    def test_next_version(self):
        current = release.current_version()
        major, minor, patch, _ = release.parse(current)
        self.assertEqual(release.next_version("minor", None, False), f"{major}.{minor + 1}.0")
        self.assertEqual(release.next_version("patch", current, True), current)


if __name__ == "__main__":
    unittest.main()
