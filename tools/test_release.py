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



class RollingAssetsTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)

    def archive(self, name: str, data: bytes, listed: bool = True, lie: bool = False) -> str:
        import hashlib

        (self.dir / name).write_bytes(data)
        digest = hashlib.sha256(data + (b"x" if lie else b"")).hexdigest()
        if listed:
            (self.dir / (name + ".sha256")).write_text(f"{digest}  {name}\n")
        return hashlib.sha256(data).hexdigest()

    def test_sums_and_manifest(self):
        import datetime

        v = "0.4.0-nightly.202612190341"
        a = self.archive(f"h7-{v}-x86_64-pc-windows-msvc.zip", b"win")
        b = self.archive(f"h7-{v}-aarch64-unknown-linux-gnu.tar.gz", b"linux")
        c = self.archive(f"h7-server-{v}-aarch64-unknown-linux-gnu.tar.gz", b"server")
        now = datetime.datetime(2026, 12, 19, 3, 41, tzinfo=datetime.timezone.utc)
        manifest = release.rolling_assets(self.dir, v, "nightly", "abc123", now)
        self.assertEqual(
            (self.dir / "SHA256SUMS").read_text(),
            f"{b}  h7-{v}-aarch64-unknown-linux-gnu.tar.gz\n{a}  h7-{v}-x86_64-pc-windows-msvc.zip\n"
            f"{c}  h7-server-{v}-aarch64-unknown-linux-gnu.tar.gz\n",
        )
        self.assertEqual(manifest["server"]["aarch64-unknown-linux-gnu"]["sha256"], c)
        self.assertEqual(len(manifest["assets"]), 2)
        self.assertEqual(list(self.dir.glob("*.sha256")), [])
        on_disk = json.loads((self.dir / "manifest.json").read_text())
        self.assertEqual(on_disk, manifest)
        self.assertEqual((manifest["version"], manifest["channel"], manifest["commit"]), (v, "nightly", "abc123"))
        self.assertEqual(manifest["date"], "2026-12-19T03:41:00Z")
        self.assertEqual(
            manifest["assets"]["x86_64-pc-windows-msvc"],
            {"name": f"h7-{v}-x86_64-pc-windows-msvc.zip", "sha256": a, "size": 3},
        )

    def test_refuses_what_does_not_add_up(self):
        v = "0.4.0-pr.7.202612190341"
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, v, "pr:7", "abc")  # no archive
        self.archive(f"h7-{v}-aarch64-apple-darwin.tar.gz", b"mac", lie=True)
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, v, "pr:7", "abc")  # wrong .sha256
        (self.dir / f"h7-{v}-aarch64-apple-darwin.tar.gz.sha256").unlink()
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, v, "pr:7", "abc")  # no .sha256
        self.archive(f"h7-{v}-aarch64-apple-darwin.tar.gz", b"mac")
        self.archive(f"h7-{v}-aarch64-apple-darwin.zip", b"mac2")
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, v, "pr:7", "abc")  # two for one target
        (self.dir / f"h7-{v}-aarch64-apple-darwin.zip").unlink()
        (self.dir / f"h7-{v}-aarch64-apple-darwin.zip.sha256").unlink()
        self.archive("h7-0.3.0-x86_64-apple-darwin.tar.gz", b"old")
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, v, "pr:7", "abc")  # another version
        with self.assertRaises(SystemExit):
            release.rolling_assets(self.dir, "not-a-version", "pr:7", "abc")

if __name__ == "__main__":
    unittest.main()
