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


def pull(**over):
    """A dispatch pull request as `gh api repos/hkfe/h7/pulls/40` gives it."""
    value = {
        "state": "open",
        "title": "[Dispatch #12] Fix: resume loses the thread",
        "node_id": "PR_node40",
        "user": {"login": "ann"},
        "head": {"ref": "dispatch/12", "sha": "abc123", "repo": {"full_name": "hkfe/h7"}},
        "base": {"ref": "staging"},
        "auto_merge": None,
    }
    value.update(over)
    return value


class FakeGh:
    """Answers `gh` like GitHub would; logs every call."""

    def __init__(
        self,
        issue_body="",
        pr_body="",
        comments=(),
        checks=None,
        filer="ann",
        pr=None,
        reviews=(),
        notes=(),
        approval_comments=(),
        perms=None,
        collaborators=("hkfe",),
        users=None,
        auto_merge="false",
        required=("rust (ubuntu-latest)",),
        refuse=(),
    ):
        self.calls = []
        self.issue_body = issue_body
        self.pr_body = pr_body
        self.comments = list(comments)
        # None: no checks yet; a list of lists: one per call; else the same each time.
        self.checks = checks
        self.filer = filer
        self.pr = pr if pr is not None else pull()
        # (login, state, submitted_at)
        self.reviews = list(reviews)
        # (login, created_at, first line) of every comment
        self.notes = list(notes)
        self.approval_comments = list(approval_comments)
        self.perms = perms or {"hkfe": "admin"}
        self.collaborators = collaborators
        self.users = users or {}
        self.auto_merge = auto_merge
        self.required = required
        # Substrings of calls that fail.
        self.refuse = refuse

    def __call__(self, *args, token=None):
        self.calls.append(list(args))
        out, err, code = "", "", 0
        joined = " ".join(args)
        if any(r in joined for r in self.refuse):
            return SimpleNamespace(returncode=1, stdout="", stderr="refused")
        if joined == "api repos/hkfe/h7/issues/12 --jq .user.login":
            out = self.filer + "\n"
        elif joined.startswith("api repos/hkfe/h7/issues/12 "):
            out = self.issue_body
        elif joined.startswith("api repos/hkfe/h7/issues/") and " --jq" in joined:
            out, err, code = "", "Not Found", 1
        elif list(args) == ["api", "repos/hkfe/h7/pulls/40"]:
            out = json.dumps(self.pr)
        elif joined == "api repos/hkfe/h7/pulls/40 --jq .user.login":
            out = self.pr["user"]["login"] + "\n"
        elif joined.startswith("api repos/hkfe/h7/pulls/40 "):
            out = self.pr_body
        elif joined.startswith("api --paginate repos/hkfe/h7/pulls/40/reviews"):
            out = "".join("\t".join(r) + "\n" for r in self.reviews)
        elif joined.startswith("api --paginate"):
            if bot.APPROVAL_MARKER in joined:
                out = "".join(f"{c}\n" for c in self.approval_comments)
            elif bot.COMMENT_MARKER in joined:
                out = "".join(f"{c}\n" for c in self.comments)
            else:
                out = "".join("\t".join(n) + "\n" for n in self.notes)
        elif joined.startswith("api repos/hkfe/h7/collaborators/") and joined.endswith("/permission --jq .permission"):
            login = args[1].split("/")[4]
            out = self.perms.get(login, "read") + "\n"
        elif joined.startswith("api repos/hkfe/h7/collaborators/"):
            if args[1].split("/")[4] not in self.collaborators:
                out, err, code = "", "Not Found", 1
        elif joined.startswith("api users/"):
            login = args[1].split("/")[1]
            user_id, name = self.users.get(login, (1000, ""))
            out = json.dumps({"login": login, "id": user_id, "name": name or None})
        elif joined == "api repos/hkfe/h7 --jq .allow_auto_merge":
            out = self.auto_merge + "\n"
        elif joined.startswith("api repos/hkfe/h7/rules/branches/"):
            out = "".join(f"{r}\n" for r in self.required)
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

    def mutations(self, name):
        return [c for c in self.calls if c[:2] == ["api", "graphql"] and name in c[3]]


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
        self.assertEqual(len(checkouts), 4, checkouts)
        refs = r"ref: \$\{\{ (github\.event\.pull_request\.base\.sha( \|\| github\.sha)?|github\.event\.repository\.default_branch) \}\}\n"
        for block in checkouts:
            self.assertRegex(block, refs)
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

    def test_approvals_come_from_reviews_and_comments_on_dispatch_branches_only(self):
        code = re.sub(r"(?m)^\s*#.*$", "", self.text())
        self.assertRegex(code, r"(?m)^  pull_request_review:\n    types: \[submitted, dismissed\]$")
        self.assertRegex(code, r"(?m)^  issue_comment:\n    types: \[created\]$")
        approve = code[code.index("\n  approve:") :]
        self.assertIn("startsWith(github.event.pull_request.head.ref, 'dispatch/')", approve)
        self.assertIn("github.event.pull_request.head.repo.full_name == github.repository", approve)
        self.assertIn("github.event.review.state == 'approved'", approve)
        self.assertIn("startsWith(github.event.comment.body, '/approve')", approve)
        # The merge token comes only when there is something to do.
        merger = approve[approve.index("The App's token, to merge") :]
        self.assertIn("if: steps.approve.outputs.act != ''", merger.split("uses:")[0])
        self.assertIn("permission-contents: write", merger)
        # Pull request jobs run on pull request events only.
        for job in ("link", "ci"):
            block = code[code.index(f"\n  {job}:") :]
            self.assertIn("github.event_name == 'pull_request'" if job == "link" else "needs.link.outputs.issue", block.split("runs-on")[0])

    def test_a_push_to_a_dispatch_branch_opens_its_pull_request_as_the_app(self):
        code = re.sub(r"(?m)^\s*#.*$", "", self.text())
        self.assertRegex(code, r'(?m)^  push:\n    branches: \["dispatch/\*\*"\]$')
        opener = code[code.index("\n  open:") : code.index("\n  link:")]
        self.assertIn("github.event_name == 'push'", opener.split("runs-on")[0])
        self.assertIn("!github.event.deleted", opener.split("runs-on")[0])
        self.assertIn("ref: ${{ github.event.repository.default_branch }}", opener)
        self.assertIn("permission-pull-requests: write", opener)
        self.assertLess(opener.index("create-github-app-token"), opener.index("dispatch_bot.py open"))
        self.assertIn("GH_TOKEN: ${{ steps.app.outputs.token }}", opener)
        self.assertIn("SHA: ${{ github.event.after }}", opener)
        # The other jobs never run on a push.
        for job in ("link", "approve"):
            block = code[code.index(f"\n  {job}:") :]
            self.assertNotIn("'push'", block.split("runs-on")[0])

    def test_the_manifest_asks_only_for_issues_pull_requests_and_merging(self):
        manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
        self.assertEqual(
            manifest["default_permissions"],
            {"metadata": "read", "contents": "write", "issues": "write", "pull_requests": "write"},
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


class OpenGh(FakeGh):
    """FakeGh that also answers what opening a pull request asks."""

    def __init__(self, message="", existing=(), branches=("staging",), default="staging", create_error="", **kw):
        super().__init__(**kw)
        self.message = message
        self.existing = list(existing)
        self.branches = branches
        self.default = default
        self.create_error = create_error

    def __call__(self, *args, token=None):
        joined = " ".join(args)
        if joined.startswith("api --method GET repos/hkfe/h7/pulls "):
            self.calls.append(list(args))
            return SimpleNamespace(returncode=0, stdout="".join(f"{n}\n" for n in self.existing), stderr="")
        if joined.startswith("api repos/hkfe/h7/commits/"):
            self.calls.append(list(args))
            return SimpleNamespace(returncode=0, stdout=self.message + "\n", stderr="")
        if joined.startswith("api repos/hkfe/h7/branches/"):
            self.calls.append(list(args))
            name = args[1].split("/branches/", 1)[1]
            if name in self.branches:
                return SimpleNamespace(returncode=0, stdout=name + "\n", stderr="")
            return SimpleNamespace(returncode=1, stdout="", stderr="Branch not found")
        if joined == "api repos/hkfe/h7 --jq .default_branch":
            self.calls.append(list(args))
            return SimpleNamespace(returncode=0, stdout=self.default + "\n", stderr="")
        if joined.startswith("api --method POST repos/hkfe/h7/pulls "):
            self.calls.append(list(args))
            if self.create_error:
                return SimpleNamespace(returncode=1, stdout="", stderr=self.create_error)
            return SimpleNamespace(returncode=0, stdout="41\n", stderr="")
        return super().__call__(*args, token=token)

    def created(self):
        made = [c for c in self.calls if c[:4] == ["api", "--method", "POST", "repos/hkfe/h7/pulls"]]
        return [dict(a.split("=", 1) for a in c[5:-2:2]) for c in made]


ISSUE_ON_STAGING = ISSUE_V2 + "\n\n## Debug details\n\n- H7: 0.2.0\n- Base: `staging` from your checkout; HEAD `abc1234` matches origin/staging\n"
MESSAGE = "[Dispatch #12] Fix: resume loses the thread\n\n" + PR_BODY


class Open(Patched):
    def setUp(self):
        super().setUp()
        os.environ["SHA"] = "abc123"
        self.addCleanup(os.environ.pop, "SHA", None)

    def test_a_push_opens_the_pull_request_from_the_last_commit(self):
        gh = self.use(OpenGh(issue_body=ISSUE_ON_STAGING, message=MESSAGE, default="master"))
        self.assertEqual(bot.main(["x", "open"]), 0)
        made = gh.created()
        self.assertEqual(len(made), 1, gh.calls)
        self.assertEqual(made[0]["title"], "[Dispatch #12] Fix: resume loses the thread")
        self.assertEqual(made[0]["head"], "dispatch/12")
        self.assertEqual(made[0]["base"], "staging")
        self.assertEqual(made[0]["body"], PR_BODY.strip())
        self.assertIn(["api", "repos/hkfe/h7/commits/abc123", "--jq", ".commit.message"], gh.calls)
        self.assertIn(["api", "--method", "GET", "repos/hkfe/h7/pulls", "-f", "head=hkfe:dispatch/12", "-f", "state=all", "--jq", ".[].number"], gh.calls)

    def test_a_branch_with_a_pull_request_is_left_alone(self):
        gh = self.use(OpenGh(issue_body=ISSUE_ON_STAGING, message=MESSAGE, existing=[40]))
        self.assertEqual(bot.main(["x", "open"]), 0)
        self.assertEqual(gh.created(), [])

    def test_a_race_with_the_agent_is_not_an_error(self):
        gh = self.use(OpenGh(issue_body=ISSUE_ON_STAGING, message=MESSAGE, create_error="A pull request already exists for hkfe:dispatch/12."))
        self.assertEqual(bot.main(["x", "open"]), 0)
        self.assertEqual(len(gh.created()), 1)

    def test_other_failures_fail_the_job(self):
        self.use(OpenGh(issue_body=ISSUE_ON_STAGING, message=MESSAGE, create_error="Resource not accessible by integration"))
        with self.assertRaises(SystemExit):
            bot.main(["x", "open"])

    def test_without_a_base_line_or_branch_it_goes_into_the_default_branch(self):
        for body in (ISSUE_V2, ISSUE_V2 + "\n- Base: `gone` from your checkout\n"):
            gh = self.use(OpenGh(issue_body=body, message=MESSAGE, branches=("staging",), default="staging"))
            bot.main(["x", "open"])
            self.assertEqual(gh.created()[0]["base"], "staging", body)

    def test_only_branches_for_issues_dispatch_filed_get_one(self):
        for branch, body in (("dispatch/12-old-slug", ISSUE_V2), ("dispatch/12", "an issue a person wrote"), ("dispatch/77", "")):
            os.environ["BRANCH"] = branch
            gh = self.use(OpenGh(issue_body=body, message=MESSAGE))
            self.assertEqual(bot.main(["x", "open"]), 0)
            self.assertEqual(gh.created(), [], branch)

    def test_titles_and_bodies_come_from_the_message(self):
        self.assertEqual(bot.pull_text("[Dispatch #12] Fix: x\n\nbody\n", 12), ("[Dispatch #12] Fix: x", "body"))
        self.assertEqual(bot.pull_text("Fix the thing", 12), ("[Dispatch #12] Fix the thing", "Fixes #12"))
        self.assertEqual(bot.pull_text("", 12), ("[Dispatch #12]", "Fixes #12"))
        title, _ = bot.pull_text("[Dispatch #12] " + "x" * 400, 12)
        self.assertEqual(len(title), bot.TITLE_MAX)
        # `#` headings survive (the agent commits with --cleanup=verbatim).
        self.assertIn("## Debug", bot.pull_text(MESSAGE, 12)[1])

    def test_the_base_line_names_a_branch_or_nothing(self):
        self.assertEqual(bot.base_named(ISSUE_ON_STAGING), "staging")
        self.assertEqual(bot.base_named("- Base: `feature/x`, from dispatch.base"), "feature/x")
        self.assertIsNone(bot.base_named("- Base: `a..b`"))
        self.assertIsNone(bot.base_named("- Base: `$(x)`"))
        self.assertIsNone(bot.base_named("no base here"))


class Review(Patched):
    def test_the_filer_is_assigned_and_asked_to_review(self):
        collaborators = {"bea", "hkfe"}.__contains__
        self.assertEqual(bot.pick_reviewer("bea", "ann", "hkfe", collaborators), ("bea", "bea"))

    def test_a_filer_who_is_not_a_collaborator_falls_back_to_the_owner(self):
        collaborators = {"hkfe"}.__contains__
        self.assertEqual(bot.pick_reviewer("zed", "zed", "hkfe", collaborators), ("hkfe", "hkfe"))
        self.assertEqual(bot.pick_reviewer("", "ann", "hkfe", collaborators), ("hkfe", "hkfe"))

    def test_a_pull_request_the_app_opened_asks_the_filer_even_if_they_pushed(self):
        collaborators = {"hkfe"}.__contains__
        self.assertEqual(bot.pick_reviewer("hkfe", "h7-dispatch[bot]", "hkfe", collaborators), ("hkfe", "hkfe"))

    def test_the_author_is_never_asked_to_review(self):
        collaborators = {"ann", "hkfe"}.__contains__
        self.assertEqual(bot.pick_reviewer("ann", "ann", "hkfe", collaborators), ("ann", "hkfe"))
        self.assertEqual(bot.pick_reviewer("hkfe", "hkfe", "hkfe", collaborators), ("hkfe", None))
        self.assertEqual(bot.pick_reviewer("hkfe", "HKFE", "hkfe", collaborators), ("hkfe", None))

    def test_an_opened_pull_request_asks_the_filer(self):
        os.environ["ACTION"] = "opened"
        self.addCleanup(os.environ.pop, "ACTION", None)
        gh = self.use(FakeGh(issue_body=ISSUE_V2, pr_body=PR_BODY, filer="bea", collaborators=("bea", "hkfe")))
        self.assertEqual(bot.main(["x", "link"]), 0)
        self.assertIn(["api", "--method", "POST", "repos/hkfe/h7/issues/40/assignees", "-f", "assignees[]=bea"], gh.calls)
        self.assertIn(["api", "--method", "POST", "repos/hkfe/h7/pulls/40/requested_reviewers", "-f", "reviewers[]=bea"], gh.calls)

    def test_a_push_does_not_ask_again(self):
        os.environ["ACTION"] = "synchronize"
        self.addCleanup(os.environ.pop, "ACTION", None)
        gh = self.use(FakeGh(issue_body=ISSUE_V2, pr_body=PR_BODY))
        bot.main(["x", "link"])
        self.assertFalse(gh.writes("requested_reviewers"), gh.calls)
        self.assertFalse(gh.writes("assignees"), gh.calls)


class Approval(Patched):
    WRITERS = {"hkfe", "bea", "cy"}.__contains__

    def test_a_non_writers_approval_is_ignored(self):
        reviews = [("eve", "APPROVED", "2026-12-18T10:00:00Z")]
        self.assertEqual(bot.approval(reviews, [("mal", "2026-12-18T10:01:00Z")], self.WRITERS), ([], []))
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms={"eve": "read", "hkfe": "admin"}))
        self.assertEqual(bot.main(["x", "approve"]), 0)
        self.assertIn(["api", "repos/hkfe/h7/collaborators/eve/permission", "--jq", ".permission"], gh.calls)
        self.assertFalse([c for c in gh.calls if "--method" in c], gh.calls)
        self.assertEqual(self.output.read_text(), "")
        # Nor does `merge` do anything with it.
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms={"eve": "read"}, checks=[{"name": "rust (ubuntu-latest)", "bucket": "pass", "workflow": "CI"}]))
        bot.main(["x", "merge"])
        self.assertFalse(gh.writes("/merge"), gh.calls)
        self.assertFalse(gh.mutations("enablePullRequestAutoMerge"), gh.calls)

    def test_approvals_by_review_or_comment_count_the_latest_word(self):
        reviews = [
            ("bea", "CHANGES_REQUESTED", "2026-12-18T10:00:00Z"),
            ("bea", "APPROVED", "2026-12-18T11:00:00Z"),
            ("cy", "APPROVED", "2026-12-18T10:30:00Z"),
            ("cy", "COMMENTED", "2026-12-18T12:00:00Z"),
        ]
        self.assertEqual(bot.approval(reviews, [("hkfe", "2026-12-18T09:00:00Z")], self.WRITERS), (["hkfe", "cy", "bea"], []))
        dismissed = reviews + [("cy", "DISMISSED", "2026-12-18T10:30:00Z")]
        self.assertEqual(bot.approval(dismissed[:2] + dismissed[4:], [], self.WRITERS), (["bea"], []))

    def test_the_comment_text(self):
        self.assertEqual(bot.approval_text(["a"], []), f"{bot.APPROVAL_MARKER}\nApproved by @a. Merging when CI passes.\n")
        self.assertIn("Approved by @a, @b. Merging when CI passes.", bot.approval_text(["a", "b"], []))
        held = bot.approval_text(["a"], ["c"])
        self.assertIn("Approved by @a. Changes requested by @c: not merging", held)
        self.assertNotIn("Merging when CI passes", held)

    def test_an_approval_posts_one_comment_and_goes(self):
        reviews = [("bea", "APPROVED", "2026-12-18T10:00:00Z")]
        notes = [("hkfe", "2026-12-18T10:05:00Z", "/approve"), ("eve", "2026-12-18T10:06:00Z", "/approve please"), ("cy", "2026-12-18T10:07:00Z", "lgtm")]
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, notes=notes, perms={"bea": "write", "hkfe": "admin", "cy": "write"}))
        self.assertEqual(bot.main(["x", "approve"]), 0)
        posted = gh.writes("/issues/40/comments")
        self.assertEqual(len(posted), 1, gh.calls)
        self.assertIn("Approved by @bea, @hkfe. Merging when CI passes.", posted[0][-1])
        self.assertEqual(self.output.read_text(), "act=go\n")
        # A second approval updates the same comment.
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, approval_comments=[77], perms={"bea": "write"}))
        bot.main(["x", "approve"])
        self.assertEqual(len(gh.writes("/issues/comments/77")), 1, gh.calls)
        self.assertFalse(gh.writes("/issues/40/comments"), gh.calls)

    def test_forks_and_other_pull_requests_are_left_alone(self):
        reviews = [("hkfe", "APPROVED", "2026-12-18T10:00:00Z")]
        fork = pull(head={"ref": "dispatch/12", "sha": "abc", "repo": {"full_name": "eve/h7"}})
        for pr, issue in ((fork, ISSUE_V2), (pull(state="closed"), ISSUE_V2), (pull(), "a person's issue")):
            gh = self.use(FakeGh(issue_body=issue, pr=pr, reviews=reviews))
            bot.main(["x", "approve"])
            bot.main(["x", "merge"])
            self.assertFalse([c for c in gh.calls if "--method" in c or c[:2] == ["api", "graphql"]], gh.calls)


class Merge(Patched):
    GREEN = [
        {"name": "rust (ubuntu-latest)", "bucket": "pass", "workflow": "CI"},
        {"name": "cubic", "bucket": "skipping", "workflow": ""},
        {"name": "dispatch-approve", "bucket": "pending", "workflow": "Dispatch bot"},
    ]

    def test_trailers_for_one_and_two_approvers(self):
        title = "[Dispatch #12] Fix: resume"
        self.assertEqual(
            bot.commit_body(title, [("bea", 42, "Bea Ng")]),
            "[Dispatch #12] Fix: resume\n\nCo-authored-by: Bea Ng <42+bea@users.noreply.github.com>",
        )
        self.assertEqual(
            bot.commit_body(title, [("bea", 42, "Bea Ng"), ("hkfe", 7, "")]),
            "[Dispatch #12] Fix: resume\n\n"
            "Co-authored-by: Bea Ng <42+bea@users.noreply.github.com>\n"
            "Co-authored-by: hkfe <7+hkfe@users.noreply.github.com>",
        )
        self.assertEqual(bot.trailer("x", 1, "Evil <a@b>\nCo-authored-by: y"), "Co-authored-by: Evil a@b Co-authored-by: y <1+x@users.noreply.github.com>")

    def test_no_merge_while_changes_are_requested(self):
        reviews = [("bea", "APPROVED", "2026-12-18T10:00:00Z"), ("cy", "CHANGES_REQUESTED", "2026-12-18T10:05:00Z")]
        perms = {"bea": "write", "cy": "write"}
        self.assertEqual(bot.approval(reviews, [], lambda u: u in perms), (["bea"], ["cy"]))
        for allowed in ("true", "false"):
            on = {"merge_method": "merge", "commit_message": "x"}
            gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms=perms, auto_merge=allowed, checks=self.GREEN, pr=pull(auto_merge=on)))
            self.assertEqual(bot.main(["x", "merge"]), 0)
            self.assertFalse(gh.writes("/merge"), gh.calls)
            self.assertFalse(gh.mutations("enablePullRequestAutoMerge"), gh.calls)
            self.assertEqual(len(gh.mutations("disablePullRequestAutoMerge")), 1, gh.calls)
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms=perms))
        bot.main(["x", "approve"])
        self.assertEqual(self.output.read_text(), "act=hold\n")
        self.assertIn("Changes requested by @cy", gh.writes("/issues/40/comments")[0][-1])

    def test_auto_merge_is_enabled_with_the_trailers(self):
        reviews = [("bea", "APPROVED", "2026-12-18T10:00:00Z")]
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms={"bea": "write"}, users={"bea": (42, "Bea Ng")}, auto_merge="true"))
        self.assertEqual(bot.main(["x", "merge"]), 0)
        enabled = gh.mutations("enablePullRequestAutoMerge")
        self.assertEqual(len(enabled), 1, gh.calls)
        self.assertIn("mergeMethod: MERGE", enabled[0][3])
        self.assertIn("-f", enabled[0])
        self.assertIn("id=PR_node40", enabled[0])
        self.assertIn("body=[Dispatch #12] Fix: resume loses the thread\n\nCo-authored-by: Bea Ng <42+bea@users.noreply.github.com>", enabled[0])
        self.assertFalse(gh.writes("/merge"), gh.calls)
        self.assertFalse([c for c in gh.calls if c[:3] == ["api", "--method", "PATCH"] and c[3] == "repos/hkfe/h7"], "never changes settings")

    def test_a_new_approver_updates_the_trailers(self):
        reviews = [("bea", "APPROVED", "2026-12-18T10:00:00Z"), ("cy", "APPROVED", "2026-12-18T11:00:00Z")]
        old = {"merge_method": "merge", "commit_message": "[Dispatch #12] Fix: resume loses the thread\n\nCo-authored-by: bea <1000+bea@users.noreply.github.com>"}
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms={"bea": "write", "cy": "write"}, auto_merge="true", pr=pull(auto_merge=old)))
        bot.main(["x", "merge"])
        self.assertEqual(len(gh.mutations("disablePullRequestAutoMerge")), 1, gh.calls)
        enabled = gh.mutations("enablePullRequestAutoMerge")
        self.assertEqual(len(enabled), 1, gh.calls)
        self.assertTrue(enabled[0][-1].endswith("<1000+bea@users.noreply.github.com>\nCo-authored-by: cy <1000+cy@users.noreply.github.com>"), enabled[0])
        # The same approvers again change nothing.
        same = dict(old, commit_message=enabled[0][-1][len("body="):])
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms={"bea": "write", "cy": "write"}, auto_merge="true", pr=pull(auto_merge=same)))
        bot.main(["x", "merge"])
        self.assertFalse([c for c in gh.calls if c[:2] == ["api", "graphql"]], gh.calls)

    def test_without_auto_merge_it_merges_itself_when_ci_is_green(self):
        reviews = [("bea", "APPROVED", "2026-12-18T10:00:00Z")]
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms={"bea": "write"}, users={"bea": (42, "Bea Ng")}, checks=self.GREEN))
        self.assertEqual(bot.main(["x", "merge"]), 0)
        merged = gh.writes("/pulls/40/merge")
        self.assertEqual(len(merged), 1, gh.calls)
        self.assertEqual(merged[0][2], "PUT")
        self.assertIn("merge_method=merge", merged[0])
        self.assertIn("sha=abc123", merged[0])
        self.assertIn("commit_title=Merge pull request #40 from hkfe/dispatch/12", merged[0])
        self.assertIn("commit_message=[Dispatch #12] Fix: resume loses the thread\n\nCo-authored-by: Bea Ng <42+bea@users.noreply.github.com>", merged[0])

    def test_refused_auto_merge_falls_back_to_merging(self):
        reviews = [("bea", "APPROVED", "2026-12-18T10:00:00Z")]
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms={"bea": "write"}, auto_merge="true", checks=self.GREEN, refuse=("enablePullRequestAutoMerge",)))
        bot.main(["x", "merge"])
        self.assertEqual(len(gh.writes("/pulls/40/merge")), 1, gh.calls)

    def test_pending_failed_or_missing_checks_do_not_merge(self):
        reviews = [("bea", "APPROVED", "2026-12-18T10:00:00Z")]
        pending = [{"name": "rust (ubuntu-latest)", "bucket": "pending", "workflow": "CI"}]
        gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms={"bea": "write"}, checks=pending))
        bot.main(["x", "merge"])
        self.assertFalse(gh.writes("/merge"), gh.calls)
        self.assertEqual(self.output.read_text(), "wait=1\n")
        failed = [{"name": "rust (ubuntu-latest)", "bucket": "fail", "workflow": "CI"}]
        missing = [{"name": "tui", "bucket": "pass", "workflow": "CI"}]
        for found in (failed, missing):
            gh = self.use(FakeGh(issue_body=ISSUE_V2, reviews=reviews, perms={"bea": "write"}, checks=found))
            bot.main(["x", "merge"])
            self.assertFalse(gh.writes("/merge"), gh.calls)
        self.assertFalse(bot.green(missing, ["rust (ubuntu-latest)"]))
        self.assertTrue(bot.green(self.GREEN[:2], ["rust (ubuntu-latest)"]))

    def test_passing_ci_on_an_approved_pull_request_asks_to_merge(self):
        self.result.write_text(json.dumps({"state": "pass", "failed": [], "total": 1}))
        reviews = [("bea", "APPROVED", "2026-12-18T10:00:00Z")]
        self.use(FakeGh(pr_body=PR_BODY, reviews=reviews, perms={"bea": "write"}))
        bot.main(["x", "report"])
        self.assertEqual(self.output.read_text(), "merge=1\n")
        self.output.write_text("")
        self.use(FakeGh(pr_body=PR_BODY, reviews=[("eve", "APPROVED", "2026-12-18T10:00:00Z")]))
        bot.main(["x", "report"])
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
