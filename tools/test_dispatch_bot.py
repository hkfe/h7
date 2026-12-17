"""The dispatch bot: .github/workflows/dispatch-bot.yml and its script,
.github/scripts/dispatch_bot.py.

The workflow runs with this repo's secrets, so it must never check out or
run a pull request's code, skip forks, and pass pull request text only
through env. The script runs here against a fake `gh` (no network).
"""

import importlib.util
import json
import os
import re
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "dispatch-bot.yml"
SCRIPT = ROOT / ".github" / "scripts" / "dispatch_bot.py"
MANIFEST = ROOT / ".github" / "dispatch-app.json"

spec = importlib.util.spec_from_file_location("dispatch_bot", SCRIPT)
bot = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bot)

ISSUE_V2 = "<!-- h7-dispatch v2 -->\nAutomated Internal Dispatch, filed from H7 by /dispatch\n\n## Report"
PR_BODY = """<!-- h7-dispatch v2 -->
Automated Internal Dispatch, filed from H7 by /dispatch

Fixes #12

## Debug

- H7: 0.2.0 (preview-iteration02), windows x86_64
- Agent: opus, mode bypassPermissions, effort high
- Thread: s4, chat 3f2a
- Time: 2026-12-17 10:00 to 10:21 UTC (21m 3s)

### Tests

- Tests: `cargo test -p h7-lua --test dispatch`: passed

<details><summary>Commands</summary>

- Agent: not this one, it is folded

</details>

## Other

- Cost: not in the Debug section
"""


class FakeGh:
    """Answers `gh` like GitHub would; logs every call."""

    def __init__(self, issue_body="", pr_body="", comments=(), checks=None):
        self.calls = []
        self.issue_body = issue_body
        self.pr_body = pr_body
        self.comments = list(comments)
        # None: no checks yet; a list of lists: one per call; else the same each time.
        self.checks = checks

    def __call__(self, *args):
        self.calls.append(list(args))
        out, err, code = "", "", 0
        joined = " ".join(args)
        if joined.startswith("api repos/hkfe/h7/issues/12 "):
            out = self.issue_body
        elif joined.startswith("api repos/hkfe/h7/issues/") and " --jq" in joined:
            out, err, code = "", "Not Found", 1
        elif joined.startswith("api repos/hkfe/h7/pulls/40 "):
            out = self.pr_body
        elif joined.startswith("api --paginate"):
            out = "".join(f"{c}\n" for c in self.comments)
        elif args[:2] == ("pr", "checks"):
            if self.checks is None:
                out, err, code = "", "no checks reported on the 'dispatch/12' branch", 1
            elif self.checks and isinstance(self.checks[0], list):
                out = json.dumps(self.checks.pop(0))
            else:
                out = json.dumps(self.checks)
        return SimpleNamespace(returncode=code, stdout=out, stderr=err)

    def writes(self, what):
        return [c for c in self.calls if c[:2] == ["api", "--method"] and what in c[3]]


class Patched(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.output = Path(self.temp.name) / "output"
        self.output.touch()
        self.result = Path(self.temp.name) / "ci.json"
        values = {
            "REPO": "hkfe/h7",
            "PR": "40",
            "BRANCH": "dispatch/12",
            "ISSUE": "12",
            "SELF": "Dispatch bot",
            "RESULT": str(self.result),
            "GITHUB_OUTPUT": str(self.output),
        }
        saved = {k: os.environ.get(k) for k in values}
        os.environ.update(values)
        self.addCleanup(self.restore, saved)

    @staticmethod
    def restore(saved):
        for k, v in saved.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v

    def use(self, fake):
        old = bot.gh
        bot.gh = fake
        self.addCleanup(setattr, bot, "gh", old)
        return fake


class Workflow(unittest.TestCase):
    def text(self):
        return WORKFLOW.read_text(encoding="utf-8")

    def test_it_runs_on_pull_request_and_skips_forks(self):
        workflow = self.text()
        code = re.sub(r"(?m)^\s*#.*$", "", workflow)
        self.assertNotIn("pull_request_target", code)
        self.assertNotIn("workflow_run", code)
        self.assertRegex(code, r"(?m)^  pull_request:\n    types: \[opened, reopened, synchronize, edited\]$")
        self.assertIn("startsWith(github.event.pull_request.head.ref, 'dispatch/')", code)
        self.assertIn("github.event.pull_request.head.repo.full_name == github.repository", code)
        self.assertRegex(code, r"(?m)^permissions: \{\}$")

    def test_it_never_checks_out_or_splices_pull_request_code(self):
        workflow = self.text()
        for use in re.findall(r"(?m)^\s*(?:- )?uses: (\S+)", workflow):
            self.assertRegex(use, r"@[0-9a-f]{40}$", f"{use} is not pinned to a commit")
        # Checkouts take the base commit's script only, without credentials.
        checkouts = re.findall(r"uses: actions/checkout@\S+.*\n        with:\n((?:          .*\n)+)", workflow)
        self.assertEqual(len(checkouts), 2, checkouts)
        for block in checkouts:
            self.assertIn("ref: ${{ github.event.pull_request.base.sha }}", block)
            self.assertIn("sparse-checkout: .github/scripts", block)
            self.assertIn("persist-credentials: false", block)
        # Expressions reach scripts only through env.
        for run in re.findall(r"run: \|\n((?:          .*\n)+)", workflow):
            self.assertNotIn("${{", run)
        for run in re.findall(r"run: (python3 .*)", workflow):
            self.assertNotIn("${{", run)

    def test_missing_secrets_fail_loudly(self):
        workflow = self.text()
        self.assertIn("secrets.DISPATCH_APP_ID", workflow)
        self.assertIn("secrets.DISPATCH_APP_PRIVATE_KEY", workflow)
        self.assertIn("::error title=Dispatch bot::", workflow)
        self.assertIn("exit 1", workflow)

    def test_the_ci_wait_asks_for_the_app_token_after_waiting(self):
        workflow = self.text()
        ci = workflow[workflow.index("\n  ci:") :]
        self.assertLess(ci.index("dispatch_bot.py wait"), ci.index("create-github-app-token"))
        self.assertLess(ci.index("create-github-app-token"), ci.index("dispatch_bot.py report"))
        self.assertIn("GH_TOKEN: ${{ github.token }}", ci)

    def test_the_manifest_asks_only_for_issues_and_pull_requests(self):
        manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
        self.assertEqual(
            manifest["default_permissions"],
            {"metadata": "read", "issues": "write", "pull_requests": "write"},
        )
        self.assertFalse(manifest["public"])
        self.assertFalse(manifest["hook_attributes"]["active"])
        self.assertEqual(manifest["default_events"], [])


class Texts(unittest.TestCase):
    def test_branches_are_dispatch_slash_the_issue_number(self):
        self.assertEqual(bot.issue_of("dispatch/12"), 12)
        for branch in ("dispatch/12-fix-resume", "dispatch/fix", "dispatch/12/x", "feature/12", "dispatch/12$(touch x)", "dispatch/12\n"):
            self.assertIsNone(bot.issue_of(branch), branch)

    def test_both_issue_markers_count(self):
        self.assertTrue(bot.ISSUE_MARKER.match("<!-- h7-dispatch v1 -->\n\n## Report"))
        self.assertTrue(bot.ISSUE_MARKER.match(ISSUE_V2))
        self.assertFalse(bot.ISSUE_MARKER.match("Hi <!-- h7-dispatch v2 -->"))
        self.assertFalse(bot.ISSUE_MARKER.match("<!-- h7-dispatch v3 -->"))

    def test_run_details_come_from_the_debug_section_only(self):
        self.assertEqual(
            bot.run_details(PR_BODY),
            [
                "- H7: 0.2.0 (preview-iteration02), windows x86_64",
                "- Agent: opus, mode bypassPermissions, effort high",
                "- Thread: s4, chat 3f2a",
                "- Time: 2026-12-17 10:00 to 10:21 UTC (21m 3s)",
                "- Tests: `cargo test -p h7-lua --test dispatch`: passed",
            ],
        )
        self.assertEqual(bot.run_details("Fixes #12"), [])

    def test_the_comment_says_what_it_is(self):
        text = bot.comment(12, "dispatch/12", PR_BODY, None)
        self.assertTrue(text.startswith(bot.COMMENT_MARKER))
        self.assertIn("Automated Internal Dispatch, filed from H7 by /dispatch", text)
        self.assertIn("| Issue | #12 |", text)
        self.assertIn("| Branch | `dispatch/12` |", text)
        self.assertIn("| CI | running", text)
        self.assertIn("- Agent: opus", text)
        self.assertIn("no run details yet", bot.comment(12, "dispatch/12", "", None))

    def test_ci_results_read_plainly(self):
        self.assertEqual(bot.ci_line({"state": "pass", "total": 4}), "passed (4 checks)")
        failed = {"state": "fail", "failed": [{"name": "rust (ubuntu-latest)", "link": "https://x/job/1"}, {"name": "tui", "link": ""}]}
        self.assertEqual(bot.ci_line(failed), "failed: [rust (ubuntu-latest)](https://x/job/1), tui")
        self.assertEqual(bot.ci_line({"state": "none"}), "no checks reported")
        self.assertIn("still running after 60 minutes: tui", bot.ci_line({"state": "timeout", "pending": [{"name": "tui"}]}))


class Link(Patched):
    def test_a_dispatch_pull_request_is_labelled_and_gets_one_comment(self):
        gh = self.use(FakeGh(issue_body=ISSUE_V2, pr_body=PR_BODY))
        self.assertEqual(bot.main(["x", "link"]), 0)
        self.assertEqual(gh.calls[0], ["api", "repos/hkfe/h7/issues/12", "--jq", '.body // ""'])
        self.assertIn(["api", "--method", "POST", "repos/hkfe/h7/issues/40/labels", "-f", "labels[]=dispatch"], gh.calls)
        posted = gh.writes("/issues/40/comments")
        self.assertEqual(len(posted), 1, gh.calls)
        self.assertEqual(posted[0][2], "POST")
        self.assertIn("| CI | running", posted[0][-1])
        self.assertEqual(self.output.read_text(), "issue=12\n")

    def test_the_comment_is_updated_not_repeated(self):
        gh = self.use(FakeGh(issue_body="<!-- h7-dispatch v1 -->", pr_body=PR_BODY, comments=[991]))
        bot.main(["x", "link"])
        self.assertFalse(gh.writes("/issues/40/comments"), gh.calls)
        updated = gh.writes("/issues/comments/991")
        self.assertEqual(len(updated), 1, gh.calls)
        self.assertEqual(updated[0][2], "PATCH")

    def test_other_branches_and_issues_are_left_alone(self):
        for branch, body in (("dispatch/12-old-slug", ISSUE_V2), ("dispatch/12", "an issue a person wrote"), ("dispatch/77", "")):
            os.environ["BRANCH"] = branch
            gh = self.use(FakeGh(issue_body=body))
            self.assertEqual(bot.main(["x", "link"]), 0)
            self.assertFalse([c for c in gh.calls if "--method" in c], (branch, gh.calls))
            self.assertEqual(self.output.read_text(), "")


class Wait(Patched):
    @staticmethod
    def clock():
        state = {"t": 0.0}
        return (lambda: state["t"]), (lambda s: state.__setitem__("t", state["t"] + s))

    def test_it_waits_for_pending_checks_and_leaves_its_own_out(self):
        rounds = [
            [
                {"name": "rust (ubuntu-latest)", "bucket": "pending", "workflow": "CI"},
                {"name": "dispatch-ci", "bucket": "pending", "workflow": "Dispatch bot"},
            ],
            [
                {"name": "rust (ubuntu-latest)", "bucket": "fail", "link": "https://x/job/1", "workflow": "CI"},
                {"name": "tui", "bucket": "pass", "workflow": "CI"},
                {"name": "dispatch-ci", "bucket": "pending", "workflow": ""},
            ],
        ]
        gh = self.use(FakeGh(checks=rounds))
        now, sleep = self.clock()
        outcome = bot.settle(lambda: bot.checks("hkfe/h7", "40", "Dispatch bot"), now, sleep)
        self.assertEqual(
            outcome,
            {"state": "fail", "failed": [{"name": "rust (ubuntu-latest)", "link": "https://x/job/1"}], "total": 2},
        )
        self.assertEqual(gh.calls[0], ["pr", "checks", "40", "--repo", "hkfe/h7", "--json", "name,bucket,link,workflow"])
        self.assertEqual(len(gh.calls), 2)

    def test_no_checks_and_a_timeout_end_the_wait(self):
        self.use(FakeGh(checks=None))
        now, sleep = self.clock()
        outcome = bot.settle(lambda: bot.checks("hkfe/h7", "40", "Dispatch bot"), now, sleep)
        self.assertEqual(outcome, {"state": "none", "total": 0})
        self.assertGreaterEqual(now(), bot.GRACE)

        self.use(FakeGh(checks=[{"name": "tui", "bucket": "pending", "workflow": "CI"}]))
        now, sleep = self.clock()
        outcome = bot.settle(lambda: bot.checks("hkfe/h7", "40", "Dispatch bot"), now, sleep)
        self.assertEqual(outcome["state"], "timeout")
        self.assertEqual(outcome["pending"], [{"name": "tui"}])

    def test_wait_then_report_updates_the_comment(self):
        self.use(FakeGh(checks=[{"name": "tui", "bucket": "pass", "workflow": "CI"}]))
        self.assertEqual(bot.main(["x", "wait"]), 0)
        self.assertEqual(json.loads(self.result.read_text()), {"state": "pass", "failed": [], "total": 1})
        gh = self.use(FakeGh(pr_body=PR_BODY, comments=[5]))
        self.assertEqual(bot.main(["x", "report"]), 0)
        updated = gh.writes("/issues/comments/5")
        self.assertEqual(len(updated), 1, gh.calls)
        self.assertIn("| CI | passed (1 checks) |", updated[0][-1])


if __name__ == "__main__":
    unittest.main()
