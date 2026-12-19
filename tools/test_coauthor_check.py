"""The h7-agent co-author check, .github/scripts/coauthor_check.py.

The script runs here on plain data (no git, no network), and the docs and
the workflow are checked to say the same trailer.
"""

import importlib.util
import io
import json
import shutil
import subprocess
import unittest
from contextlib import redirect_stdout
from unittest import mock
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "coauthor_check.py"

spec = importlib.util.spec_from_file_location("coauthor_check", SCRIPT)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

TRAILER = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"


def commit(message, sha="a" * 40, parents=1):
    return {"sha": sha, "commit": {"message": message}, "parents": [{"sha": "p"}] * parents}


def pr(body="", branch="feature", author="hkfe", base="staging"):
    return {"body": body, "head": {"ref": branch}, "base": {"ref": base}, "user": {"login": author}}


# Commit messages whose trailers git and the check must read alike.
GIT_CASES = [
    "Fix it",
    "Fix it\n" + TRAILER,
    "Fix it\n\n" + TRAILER,
    "Fix it\n\n" + TRAILER + "\n",
    "Fix it\n\n    " + TRAILER,
    "Fix it\n\n" + TRAILER + "\n\nMore",
    "Fix it\n\nSee below.\n" + TRAILER,
    "Fix it\n\n" + TRAILER + "\n  extra",
    "Fix it\n\n---\n\n" + TRAILER,
    "Fix it\n\nBody.\n---\n" + TRAILER,
    "Fix it\n\n--- a/file\n" + TRAILER,
    "Fix it\n\nRefs : 42\nAcked-by:\n" + TRAILER,
    "Fix it\n\n" + TRAILER + "\n(cherry picked from commit abc123)",
    "Fix it\n\nSigned-off-by: A <a@b>\nFixes #17\n" + TRAILER,
    "Fix it\n\nSigned-off-by: A <a@b>\nOne\nTwo\nThree\nFour\n" + TRAILER,
    "Fix it\n\nSigned-off-by: A <a@b>\n" + "x\n" * 6 + TRAILER,
    "Fix it\n\nSigned-off-by: A <a@b>\n" + "x\n" * 7 + TRAILER,
    "Fix it\n\nFixes #17\n" + TRAILER,
    "Fix it\n\n# a comment\n" + TRAILER,
    "Fix it\n\nKey: value\n  folded\n" + TRAILER,
    "Fix it\n\nSigned-off-by: A <a@b>\n" + TRAILER + "\n# note\n  detail",
    "Fix it\n\n# ------------------------ >8 ------------------------\n" + TRAILER,
    "Fix it\n\n" + TRAILER + "\n# ------------------------ >8 ------------------------\nmore",
]


class TrailerTest(unittest.TestCase):
    def test_the_trailer_has_the_app_bot_id(self):
        self.assertEqual(check.TRAILER, TRAILER)

    def test_a_commit_trailer_is_found_in_any_case(self):
        self.assertTrue(check.commit_has_trailer("Fix it\n\n" + TRAILER + "\n"))
        self.assertTrue(check.commit_has_trailer("Fix it\n\n" + TRAILER.replace("Co-authored-by", "Co-Authored-By")))
        self.assertTrue(check.commit_has_trailer("Fix it\n\nBody.\n\nSigned-off-by: A <a@b.c>\n" + TRAILER))

    def test_a_commit_trailer_must_be_in_the_final_trailer_block(self):
        self.assertFalse(check.commit_has_trailer("Fix it"))
        self.assertFalse(check.commit_has_trailer("Fix it, see `" + TRAILER + "` in AGENTS.md"))
        # Right after the subject, indented, or followed by another paragraph.
        self.assertFalse(check.commit_has_trailer("Fix it\n" + TRAILER))
        self.assertFalse(check.commit_has_trailer("Fix it\n\n    " + TRAILER))
        self.assertFalse(check.commit_has_trailer("Fix it\n\n" + TRAILER + "\n\nMore"))
        # The last paragraph is prose that mentions it.
        self.assertFalse(check.commit_has_trailer("Fix it\n\nSee below.\n" + TRAILER))
        # Git drops the message from the scissors line on.
        self.assertFalse(check.commit_has_trailer("Fix it\n\n# ------------------------ >8 ------------------------\n" + TRAILER))
        # A continuation line changes the value.
        self.assertFalse(check.commit_has_trailer("Fix it\n\n" + TRAILER + "\n  extra"))

    def test_a_dash_line_does_not_end_a_commit_message(self):
        # Git applies no `---` divider to commit messages.
        self.assertTrue(check.commit_has_trailer("Fix it\n\n---\n\n" + TRAILER))
        self.assertTrue(check.commit_has_trailer("Fix it\n\nNotes\n---\n\n" + TRAILER))

    def test_a_block_with_a_git_generated_trailer_may_hold_other_lines(self):
        # At least a quarter of its lines are trailers, one git-generated.
        self.assertTrue(check.commit_has_trailer("Fix it\n\nSigned-off-by: A <a@b>\nFixes #17\n" + TRAILER))
        self.assertTrue(check.commit_has_trailer("Fix it\n\nSigned-off-by: A <a@b>\n" + "x\n" * 6 + TRAILER))
        self.assertFalse(check.commit_has_trailer("Fix it\n\nSigned-off-by: A <a@b>\n" + "x\n" * 7 + TRAILER))
        # Without one, every line must be a trailer.
        self.assertFalse(check.commit_has_trailer("Fix it\n\nFixes #17\n" + TRAILER))

    @unittest.skipUnless(shutil.which("git"), "needs git")
    def test_trailers_match_git_interpret_trailers(self):
        for message in GIT_CASES:
            done = subprocess.run(
                ["git", "-c", "trailer.separators=:", "-c", "core.commentChar=#", "interpret-trailers", "--parse", "--no-divider"],
                input=message.encode("utf-8"), capture_output=True, check=True,
            )
            git = [line.rstrip() for line in done.stdout.decode("utf-8").splitlines()]
            ours = [" ".join(t.split()).replace(" :", ":", 1) for t in check.final_trailers(message)]
            self.assertEqual(ours, git, repr(message))

    def test_other_git_trailer_forms_keep_the_block(self):
        self.assertTrue(check.commit_has_trailer("Fix it\n\nRefs : 42\nAcked-by:\n" + TRAILER))
        self.assertTrue(check.commit_has_trailer("Fix it\n\n" + TRAILER + "\n(cherry picked from commit abc123)"))

    def test_a_description_trailer_is_its_own_line_outside_comments(self):
        self.assertTrue(check.body_has_trailer("Body\n\n" + TRAILER))
        self.assertFalse(check.body_has_trailer("Body, see `" + TRAILER + "`"))
        self.assertFalse(check.body_has_trailer("Body\n<!-- End with:\n" + TRAILER + "\n-->\n"))
        self.assertTrue(check.body_has_trailer("<!-- note -->\n" + TRAILER))
        # A review bot may append text after it.
        self.assertTrue(check.body_has_trailer("Body\n\n" + TRAILER + "\n\n<!-- bot -->\nSummary by a bot"))

    def test_malformed_h7_agent_lines(self):
        wrong = "Co-authored-by: h7-agent[bot] <123+h7-agent[bot]@users.noreply.github.com>"
        self.assertEqual(check.malformed("x\n\n" + wrong), [wrong])
        self.assertEqual(check.malformed("x\n\n" + TRAILER), [])
        spaced = "Co-authored-by : h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
        self.assertEqual(check.malformed("x\n\n" + spaced), [spaced])

    def test_other_assistant_attribution_is_found(self):
        self.assertTrue(check.has_other_attribution("x\n\nCo-Authored-By: Claude <noreply@anthropic.com>"))
        self.assertTrue(check.has_other_attribution("x\n\nCo-authored-by: Codex <codex@openai.com>"))
        self.assertTrue(check.has_other_attribution("x\n\nGenerated with [Claude Code](https://claude.com/claude-code)"))
        self.assertTrue(check.has_other_attribution("x\n\n\U0001f916 Generated with [Claude Code](https://claude.com/claude-code)"))
        self.assertFalse(check.has_other_attribution("x\n\nCo-authored-by: Jane <jane@example.com>"))
        self.assertFalse(check.has_other_attribution("x\n\n" + TRAILER))

    def test_ordinary_text_is_not_attribution(self):
        self.assertFalse(check.has_other_attribution("x\n\nCo-authored-by: Ann Cursory <ann@example.com>"))
        self.assertFalse(check.has_other_attribution("Shows output generated with Codex in the docs."))
        self.assertFalse(check.has_other_attribution("x\n\nCo-authored-by: Ann <ann@notopenai.com>"))
        self.assertFalse(check.has_other_attribution("x\n\nCo-authored-by: Claude Dubois <cd@ex.org>"))
        self.assertFalse(check.has_other_attribution("x\n\nCo-authored-by: Cursory Codex Fan <fan@ex.org>"))
        self.assertFalse(check.has_other_attribution("x\n\nCo-authored-by: C. Dubois <12345+claudedubois@users.noreply.github.com>"))

    def test_assistant_names_and_addresses_are_attribution(self):
        for line in [
            "Co-Authored-By: Claude Opus 4.5 <noreply@anthropic.com>",
            "Co-authored-by: Claude <claude@ex.org>",
            "Co-authored-by: Claude Code <x@ex.org>",
            "Co-authored-by: Copilot <175728472+Copilot@users.noreply.github.com>",
            "Co-authored-by: Cursor Agent <cursoragent@cursor.com>",
            "Co-authored-by: Someone <bot@openai.com>",
            "Co-authored-by: Copilot[bot] <copilot[bot]@users.noreply.github.com>",
        ]:
            self.assertTrue(check.has_other_attribution("x\n\n" + line), line)

    def test_the_bot_address_marks_an_h7_agent_line(self):
        renamed = "Co-authored-by: H7 Agent <371237253+h7-agent[bot]@users.noreply.github.com>"
        self.assertEqual(check.malformed("x\n\n" + renamed), [renamed])
        self.assertTrue(check.is_agent_text("x\n\n" + renamed))
        self.assertFalse(check.is_agent_text("x\n\nCo-authored-by: Jane <jane@example.com>"))

    def test_code_blocks_are_not_visible(self):
        fenced = "Docs:\n\n```\n" + TRAILER + "\n```\n"
        tilde = "Docs:\n\n~~~~text\n" + TRAILER + "\n~~~\n~~~~\nafter"
        indented = "Docs:\n\n    " + TRAILER + "\n"
        for body in (fenced, tilde, indented):
            self.assertNotIn(TRAILER, check.visible(body), body)
        self.assertIn("after", check.visible(tilde))
        # An unclosed fence hides the rest; a line indented inside a paragraph stays.
        self.assertNotIn(TRAILER, check.visible("```\nx\n" + TRAILER))
        self.assertIn("    " + TRAILER, check.visible("Para\n    " + TRAILER))
        self.assertNotIn(TRAILER, check.visible("## Example\n    " + TRAILER))
        # A closing fence may end in spaces or sit in a list item.
        self.assertIn(TRAILER, check.visible("~~~\nx\n~~~\t\n\n" + TRAILER))
        self.assertIn(TRAILER, check.visible("- ~~~\n  example\n  ~~~\n\n" + TRAILER))
        self.assertNotIn("example", check.visible("1. ```\n   example\n   ```\n"))
        self.assertTrue(check.has_other_attribution("x\n\nGenerated with GitHub Copilot"))
        self.assertTrue(check.has_other_attribution("x\n\nGenerated with Cursor"))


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

    def test_a_misplaced_trailer_is_warned(self):
        found = check.warnings(pr("Body\n\n" + TRAILER), [commit("One\n" + TRAILER)])
        self.assertEqual(len(found), 1)
        self.assertIn("outside its final trailer block", found[0])

    def test_a_malformed_h7_agent_line_alone_marks_and_warns(self):
        wrong = "Co-authored-by: h7-agent[bot] <123+h7-agent[bot]@users.noreply.github.com>"
        found = check.warnings(pr("Body"), [commit("One\n\n" + wrong)])
        joined = "\n".join(found)
        self.assertIn("malformed h7-agent line: " + wrong, joined)
        self.assertIn("has no h7-agent trailer", joined)
        self.assertIn("description", joined)

    def test_other_attribution_next_to_the_trailer_is_warned(self):
        message = "One\n\nCo-Authored-By: Claude <noreply@anthropic.com>\n" + TRAILER
        found = check.warnings(pr("Body\n\n" + TRAILER), [commit(message)])
        self.assertEqual(len(found), 1)
        self.assertIn("another assistant's attribution", found[0])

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

    def test_attribution_in_a_comment_or_prose_does_not_mark(self):
        body = "Shows output generated with Codex.\n<!--\nCo-Authored-By: Claude <noreply@anthropic.com>\n-->\n"
        self.assertEqual(check.warnings(pr(body), [commit("Fix a typo")]), [])

    def test_a_documented_trailer_in_a_code_block_does_not_mark(self):
        body = "Agents end commits with:\n\n```\n" + TRAILER + "\n```\n\nor\n\n    " + TRAILER + "\n"
        self.assertEqual(check.warnings(pr(body), [commit("Fix a typo")]), [])

    def test_a_renamed_bot_line_is_warned_as_malformed(self):
        renamed = "Co-authored-by: H7 Agent <371237253+h7-agent[bot]@users.noreply.github.com>"
        found = check.warnings(pr("Body"), [commit("One\n\n" + renamed)])
        self.assertIn("malformed h7-agent line: " + renamed, "\n".join(found))

    def test_a_person_named_like_an_assistant_is_not_flagged(self):
        message = "One\n\nCo-authored-by: Claude Dubois <cd@ex.org>"
        self.assertEqual(check.warnings(pr("Plain change."), [commit(message)]), [])

    def test_other_co_authors_in_an_agent_pr_are_warned(self):
        message = "One\n\nCo-authored-by: Bob <bob@ex.org>\n" + TRAILER
        found = check.warnings(pr("Body\n\nCo-authored-by: Bob <bob@ex.org>\n" + TRAILER), [commit(message)])
        self.assertEqual(len(found), 2, found)
        self.assertIn("another co-author line: Co-authored-by: Bob <bob@ex.org>", found[0])
        self.assertIn("description", found[1])

    def test_a_dash_line_in_an_agent_commit_is_not_warned(self):
        found = check.warnings(pr("Body\n\n" + TRAILER), [commit("One\n\nNotes\n---\nmore\n\n" + TRAILER)])
        self.assertEqual(found, [])

    def test_merge_commits_are_skipped(self):
        commits = [commit("One\n\n" + TRAILER, "1" * 40), commit("Merge branch 'staging'", "2" * 40, parents=2)]
        self.assertEqual(check.warnings(pr("Body\n\n" + TRAILER), commits), [])

    def test_an_attributed_merge_commit_does_not_mark_a_human_pr(self):
        commits = [commit("Fix a typo", "1" * 40), commit("Merge staging\n\n" + TRAILER, "2" * 40, parents=2)]
        self.assertEqual(check.warnings(pr("Plain change."), commits), [])

    def test_dispatch_prs_are_not_checked(self):
        commits = [commit("Fix\n\nCo-Authored-By: Claude <noreply@anthropic.com>")]
        self.assertEqual(check.warnings(pr("Body", branch="dispatch/12"), commits), [])
        self.assertEqual(check.warnings(pr("Body", author="h7-dispatch[bot]"), commits), [])

    def test_only_issue_branches_are_dispatch(self):
        commits = [commit("Fix\n\nCo-Authored-By: Claude <noreply@anthropic.com>")]
        for branch in ("dispatch/docs", "dispatch/12/x", "dispatch/"):
            self.assertNotEqual(check.warnings(pr("Body", branch=branch), commits), [], branch)

    def test_release_prs_into_master_are_not_checked(self):
        commits = [commit("One\n\n" + TRAILER, "1" * 40), commit("Older work", "2" * 40)]
        self.assertEqual(check.warnings(pr("Release", branch="release/v0.4.0", base="master"), commits), [])
        # The same branch name into staging is checked.
        self.assertNotEqual(check.warnings(pr("Release", branch="release/v0.4.0"), commits), [])
        self.assertEqual(check.warnings(pr("Release", branch="release/1.2.3", base="master"), commits), [])

    def test_a_missing_body_is_empty(self):
        found = check.warnings({"body": None, "head": {"ref": "x"}, "base": {"ref": "staging"}, "user": {"login": "hkfe"}}, [commit("One\n\n" + TRAILER)])
        self.assertEqual(len(found), 1)

    def test_a_truncated_commit_list_is_warned(self):
        data = dict(pr("Plain change."), commits=300)
        found = check.warnings(data, [commit("Fix a typo")])
        self.assertEqual(found, ["Only 1 of 300 commits could be read; the rest are not checked."])


class AnnotationTest(unittest.TestCase):
    def test_warnings_are_github_annotations(self):
        self.assertEqual(check.annotate(["a", "b"]), ["::warning title=h7-agent co-author::a", "::warning title=h7-agent co-author::b"])

    def test_newlines_and_percents_are_escaped(self):
        self.assertEqual(check.annotate(["50%\nx"]), ["::warning title=h7-agent co-author::50%25%0Ax"])


class MainTest(unittest.TestCase):
    def run_main(self, outputs):
        """Runs main() with `gh` answering `outputs` in turn; returns (code, stdout, gh calls)."""
        calls = []

        def fake_run(args, **kwargs):
            calls.append((args, kwargs))
            code, out = outputs[len(calls) - 1]
            return subprocess.CompletedProcess(args, code, stdout=out, stderr="boom\nsecond line" if code else "")

        buf = io.StringIO()
        with mock.patch.object(check.subprocess, "run", fake_run), redirect_stdout(buf):
            code = check.main(["7"])
        return code, buf.getvalue(), calls

    def test_pages_are_joined_and_gh_reads_utf8(self):
        page1 = [commit("One \u2014 \u00e9\n\n" + TRAILER, "1" * 40)]
        page2 = [commit("Two", "2" * 40)]
        body = json.dumps(dict(pr("Body\n\n" + TRAILER), commits=2))
        code, out, calls = self.run_main([(0, body), (0, json.dumps([page1, page2]))])
        self.assertEqual(code, 0)
        self.assertIn("--paginate", calls[1][0])
        self.assertEqual(calls[0][1]["encoding"], "utf-8")
        self.assertEqual(out.count("::warning"), 1)
        self.assertIn("2222222", out)

    def test_a_clean_pr_says_so(self):
        body = json.dumps(dict(pr("Plain."), commits=1))
        code, out, _ = self.run_main([(0, body), (0, json.dumps([[commit("Fix")]]))])
        self.assertEqual((code, out.strip()), (0, "No missing h7-agent trailers."))

    def test_a_gh_error_is_one_escaped_warning(self):
        code, out, _ = self.run_main([(1, "")])
        self.assertEqual(code, 0)
        self.assertEqual(out, "::warning title=h7-agent co-author::Could not read the pull request: boom%0Asecond line\n")

    def test_empty_output_is_a_warning_not_a_crash(self):
        code, out, _ = self.run_main([(0, "")])
        self.assertEqual(code, 0)
        self.assertIn("Could not read the pull request", out)


class DocsTest(unittest.TestCase):
    def test_the_agent_docs_and_template_carry_the_trailer(self):
        for path in ("AGENTS.md", "CLAUDE.md", ".github/pull_request_template.md"):
            self.assertIn(TRAILER, (ROOT / path).read_text(encoding="utf-8"), path)

    def test_the_docs_keep_dispatch_runs_without_the_line(self):
        # plugin-registry/dispatch/prompt.luau asks for no Co-Authored-By line.
        for path in ("AGENTS.md", "CLAUDE.md", "CONTRIBUTING.md"):
            self.assertIn("Dispatch runs", (ROOT / path).read_text(encoding="utf-8"), path)

    def test_the_workflow_runs_the_check_as_a_warning(self):
        text = (ROOT / ".github" / "workflows" / "pr-hygiene.yml").read_text(encoding="utf-8")
        self.assertIn(".github/scripts/coauthor_check.py", text)
        self.assertIn("continue-on-error: true", text)
        # It runs even when the Label step fails.
        step = text[text.index("- name: Co-author"):]
        self.assertIn("if: ${{ !cancelled() }}", step)

    def test_ci_runs_these_tests_when_the_docs_change(self):
        spec = importlib.util.spec_from_file_location("changes", ROOT / ".github" / "scripts" / "changes.py")
        changes = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(changes)
        for path in ("AGENTS.md", "CLAUDE.md", "CONTRIBUTING.md", ".github/pull_request_template.md", ".github/workflows/pr-hygiene.yml"):
            self.assertTrue(changes.matches(path, changes.GROUPS["python"]), path)


if __name__ == "__main__":
    unittest.main()
