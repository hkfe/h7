"""The h7-agent co-author check, .github/scripts/coauthor_check.py.

The script runs here on plain data (no git, no network), and the docs and
the workflow are checked to say the same trailer.
"""

import importlib.util
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "coauthor_check.py"

spec = importlib.util.spec_from_file_location("coauthor_check", SCRIPT)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

TRAILER = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"


def commit(message, sha="a" * 40, parents=1):
    return {"sha": sha, "commit": {"message": message}, "parents": [{"sha": "p"}] * parents}


def pr(body="", branch="feature", author="hkfe"):
    return {"body": body, "head": {"ref": branch}, "user": {"login": author}}


class TrailerTest(unittest.TestCase):
    def test_the_trailer_has_the_app_bot_id(self):
        self.assertEqual(check.TRAILER, TRAILER)

    def test_a_trailer_line_is_found_in_any_case(self):
        self.assertTrue(check.has_trailer("Fix it\n\n" + TRAILER + "\n"))
        self.assertTrue(check.has_trailer("Fix it\n\n" + TRAILER.replace("Co-authored-by", "Co-Authored-By")))

    def test_the_trailer_must_be_its_own_line(self):
        self.assertFalse(check.has_trailer("Fix it"))
        self.assertFalse(check.has_trailer("Fix it, see `" + TRAILER + "` in AGENTS.md"))

    def test_a_trailer_in_an_html_comment_does_not_count(self):
        self.assertFalse(check.has_trailer("Body\n<!-- End with:\n" + TRAILER + "\n-->\n"))
        self.assertTrue(check.has_trailer("<!-- note -->\n" + TRAILER))

    def test_other_assistant_attribution_is_found(self):
        self.assertTrue(check.has_other_attribution("x\n\nCo-Authored-By: Claude <noreply@anthropic.com>"))
        self.assertTrue(check.has_other_attribution("x\n\nCo-authored-by: Codex <codex@openai.com>"))
        self.assertTrue(check.has_other_attribution("x\n\nGenerated with [Claude Code](https://claude.com/claude-code)"))
        self.assertFalse(check.has_other_attribution("x\n\nCo-authored-by: Jane <jane@example.com>"))
        self.assertFalse(check.has_other_attribution("x\n\n" + TRAILER))


class WarningsTest(unittest.TestCase):
    def test_a_human_pr_gets_no_warning(self):
        self.assertEqual(check.warnings(pr("Plain change."), [commit("Fix a typo")]), [])

    def test_an_agent_pr_with_the_trailer_everywhere_is_clean(self):
        commits = [commit("One\n\n" + TRAILER, "1" * 40), commit("Two\n\n" + TRAILER, "2" * 40)]
        self.assertEqual(check.warnings(pr("Body\n\n" + TRAILER), commits), [])

    def test_a_commit_missing_the_trailer_in_an_agent_pr(self):
        commits = [commit("One\n\n" + TRAILER, "1" * 40), commit("Two", "2" * 40)]
        found = check.warnings(pr("Body\n\n" + TRAILER), commits)
        self.assertEqual(len(found), 1)
        self.assertIn("2222222", found[0])
        self.assertIn("Two", found[0])

    def test_the_pr_body_missing_the_trailer(self):
        found = check.warnings(pr("Body"), [commit("One\n\n" + TRAILER)])
        self.assertEqual(len(found), 1)
        self.assertIn("description", found[0])

    def test_another_assistant_co_author_marks_an_agent_pr(self):
        found = check.warnings(pr("Body"), [commit("One\n\nCo-Authored-By: Claude <noreply@anthropic.com>")])
        joined = "\n".join(found)
        self.assertIn("aaaaaaa", joined)
        self.assertIn("h7-agent", joined)
        self.assertIn("description", joined)

    def test_merge_commits_are_skipped(self):
        commits = [commit("One\n\n" + TRAILER, "1" * 40), commit("Merge branch 'staging'", "2" * 40, parents=2)]
        self.assertEqual(check.warnings(pr("Body\n\n" + TRAILER), commits), [])

    def test_dispatch_prs_are_not_checked(self):
        commits = [commit("Fix\n\nCo-Authored-By: Claude <noreply@anthropic.com>")]
        self.assertEqual(check.warnings(pr("Body", branch="dispatch/12"), commits), [])
        self.assertEqual(check.warnings(pr("Body", author="h7-dispatch[bot]"), commits), [])

    def test_a_missing_body_is_empty(self):
        found = check.warnings({"body": None, "head": {"ref": "x"}, "user": {"login": "hkfe"}}, [commit("One\n\n" + TRAILER)])
        self.assertEqual(len(found), 1)


class AnnotationTest(unittest.TestCase):
    def test_warnings_are_github_annotations(self):
        self.assertEqual(check.annotate(["a", "b"]), ["::warning title=h7-agent co-author::a", "::warning title=h7-agent co-author::b"])

    def test_newlines_and_percents_are_escaped(self):
        self.assertEqual(check.annotate(["50%\nx"]), ["::warning title=h7-agent co-author::50%25%0Ax"])


class DocsTest(unittest.TestCase):
    def test_the_agent_docs_and_template_carry_the_trailer(self):
        for path in ("AGENTS.md", "CLAUDE.md", ".github/pull_request_template.md"):
            self.assertIn(TRAILER, (ROOT / path).read_text(encoding="utf-8"), path)

    def test_the_workflow_runs_the_check_as_a_warning(self):
        text = (ROOT / ".github" / "workflows" / "pr-hygiene.yml").read_text(encoding="utf-8")
        self.assertIn(".github/scripts/coauthor_check.py", text)
        self.assertIn("continue-on-error: true", text)


if __name__ == "__main__":
    unittest.main()
