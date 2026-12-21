"""The v2 branch's workflows (decision D8): nightly.yml builds nightly-v2
from v2 next to nightly from staging, and v2-sync.yml opens the weekly
"Merge staging into v2" pull request. Read as text: no YAML parser in CI's
Python job, and actionlint checks the syntax."""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"


def read(name: str) -> str:
    return (WORKFLOWS / name).read_text(encoding="utf-8")


class NightlyTest(unittest.TestCase):
    def test_both_branches_are_built(self):
        nightly = read("nightly.yml")
        self.assertIn("uses: ./.github/workflows/nightly-branch.yml", nightly)
        pairs = re.findall(r"- branch: (\S+)\n\s+tag: (\S+)", nightly)
        self.assertEqual(pairs, [("staging", "nightly"), ("v2", "nightly-v2")])
        self.assertIn("fail-fast: false", nightly)

    def test_each_branch_has_its_own_issue(self):
        titles = re.findall(r"issue: (\".+\")", read("nightly.yml"))
        self.assertEqual(titles, ['"Nightly build broken"', '"Nightly v2 build broken"'])

    def test_the_branch_build_is_generic(self):
        branch = read("nightly-branch.yml")
        self.assertIn("workflow_call:", branch)
        # No branch or tag name is written into it.
        body = branch[branch.index("\njobs:"):]
        self.assertNotRegex(body, r"\bref: staging\b")
        self.assertNotIn("refs/tags/nightly", body)
        self.assertIn('--channel "$TAG"', body)
        self.assertIn('rolling-release.sh "$TAG"', body)

    def test_a_missing_branch_is_skipped(self):
        # Until v2 is cut, its night is skipped, not red.
        branch = read("nightly-branch.yml")
        self.assertIn("repos/$REPO/branches/$BRANCH", branch)
        self.assertIn("skip=true", branch)

    def test_the_version_names_the_channel(self):
        branch = read("nightly-branch.yml")
        self.assertIn('version="$major.$((minor + 1)).0-$TAG.$(date -u +%Y%m%d%H%M)"', branch)


class SyncTest(unittest.TestCase):
    def test_weekly_merge_pull_request(self):
        sync = read("v2-sync.yml")
        self.assertRegex(sync, r'cron: "\d+ \d+ \* \* \d"')
        self.assertIn("workflow_dispatch:", sync)
        self.assertIn('--base v2 --head staging --title "Merge staging into v2"', sync)

    def test_it_never_merges_or_pushes(self):
        sync = read("v2-sync.yml")
        self.assertNotIn("gh pr merge", sync)
        self.assertNotIn("git push", sync)
        self.assertNotIn("contents: write", sync)


if __name__ == "__main__":
    unittest.main()
