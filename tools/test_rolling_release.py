"""The rolling release script, .github/scripts/rolling-release.sh, against a
fake gh that logs its calls (no network)."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "rolling-release.sh"

# Logs each call; `release edit` fails when FAIL_EDIT is set, and
# `release view` finds the old release.
FAKE_GH = """#!/usr/bin/env bash
echo "$*" >> "$GH_LOG"
if [ "$1 $2" = "release edit" ] && [ -n "${FAIL_EDIT:-}" ]; then
    exit 1
fi
exit 0
"""


@unittest.skipIf(os.name == "nt" or shutil.which("bash") is None, "needs bash and a POSIX PATH")
class RollingReleaseTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        bin_dir = self.dir / "bin"
        bin_dir.mkdir()
        gh = bin_dir / "gh"
        gh.write_text(FAKE_GH, encoding="utf-8")
        gh.chmod(0o755)
        (self.dir / "dist").mkdir()
        (self.dir / "dist" / "SHA256SUMS").write_text("", encoding="utf-8")
        (self.dir / "notes.md").write_text("notes\n", encoding="utf-8")
        self.log = self.dir / "gh.log"
        self.env = dict(
            os.environ,
            PATH=f"{bin_dir}{os.pathsep}{os.environ.get('PATH', '')}",
            GH_LOG=str(self.log),
            GH_REPO="o/r",
            GITHUB_RUN_ID="7",
            GITHUB_RUN_ATTEMPT="1",
        )
        self.env.pop("FALLBACK_TARGET", None)

    def run_script(self, **env):
        return subprocess.run(
            ["bash", str(SCRIPT), "nightly", "h7 nightly", "abc", str(self.dir / "notes.md"), str(self.dir / "dist")],
            env=dict(self.env, **env),
            capture_output=True,
            text=True,
        )

    def calls(self):
        return self.log.read_text(encoding="utf-8").splitlines()

    def test_a_published_draft_replaces_the_old_release(self):
        done = self.run_script()
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        calls = self.calls()
        self.assertTrue(calls[0].startswith("release create nightly-next-7-1 "))
        self.assertIn("release delete nightly --yes", calls)
        self.assertFalse(any(c.startswith("release delete nightly-next") for c in calls))

    def test_a_failed_publish_keeps_the_draft_once_the_old_release_is_gone(self):
        done = self.run_script(FAIL_EDIT="1")
        self.assertNotEqual(done.returncode, 0)
        calls = self.calls()
        self.assertIn("release delete nightly --yes", calls)
        # The draft is the only copy of the build left: never deleted.
        self.assertFalse(any(c.startswith("release delete nightly-next") for c in calls), calls)
        self.assertIn("nightly-next-7-1", done.stdout + done.stderr)


if __name__ == "__main__":
    unittest.main()
