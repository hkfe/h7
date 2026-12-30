"""The h7-agent co-author check, .github/scripts/coauthor_check.py.

The script runs here on plain data (no git, no network), and the docs and
the workflow are checked to say the same trailer.
"""

import importlib.util
import io
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from contextlib import redirect_stdout
from unittest import mock
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / ".github" / "scripts" / "coauthor_check.py"

spec = importlib.util.spec_from_file_location("coauthor_check", SCRIPT)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

TRAILER = "Co-authored-by: h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"


def user(login):
    return {"login": login, "type": "Bot" if login.endswith("[bot]") else "User"}


def commit(message, sha="a" * 40, parents=1, author="hkfe", email="hkfe@example.com"):
    return {
        "sha": sha,
        "commit": {"message": message, "author": {"name": "x", "email": email}},
        "parents": [{"sha": "p"}] * parents,
        "author": user(author) if author else None,
    }


def pr(body="", branch="feature", author="hkfe", base="staging", repo="hkfe/h7"):
    return {
        "body": body,
        "head": {"ref": branch, "repo": {"full_name": repo} if repo else None},
        "base": {"ref": base, "repo": {"full_name": "hkfe/h7"}},
        "user": user(author),
    }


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
    # Git drops an old merge's trailing Conflicts: block.
    "Fix it\n\n" + TRAILER + "\n\nConflicts:\n\ta.cpp",
    "Fix it\n\n" + TRAILER + "\n\nConflicts:\n\ta.cpp\n\tb.cpp\n# note\n",
    "Fix it\n\n" + TRAILER + "\n\nConflicts:\n\ta.cpp\nmore",
    # A no-break space is not blank to git.
    "Fix it\n\n" + TRAILER + "\n\u00a0",
    "Fix it\n\n" + TRAILER + "\n\u00a0\n",
    "Fix it\n\n\u00a0\n\n" + TRAILER,
    "Fix it\n\n" + TRAILER + "\n\nConflicts:",
    "Fix it\r\n\r\n" + TRAILER + "\r\n",
    "Fix it\r\n\r\n" + TRAILER + "\r\n\r\nConflicts:\r\n\ta.cpp",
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

    def test_a_crlf_scissors_line_cuts_the_message(self):
        # As Git for Windows reads it, where these commits are made; git
        # on Linux (2.56) keeps the line, so this is not in GIT_CASES.
        scissors = "# ------------------------ >8 ------------------------\r\n"
        self.assertFalse(check.commit_has_trailer("Fix it\r\n\r\n" + scissors + TRAILER + "\r\n"))
        self.assertTrue(check.commit_has_trailer("Fix it\r\n\r\n" + TRAILER + "\r\n" + scissors + "more\r\n"))
        # Only one carriage return: with two, Git for Windows keeps the line.
        scissors = "# ------------------------ >8 ------------------------\r\r\n"
        self.assertFalse(check.commit_has_trailer("Fix it\n\n" + TRAILER + "\n" + scissors + "more prose\n"))
        self.assertTrue(check.commit_has_trailer("Fix it\n\n" + TRAILER + "\n" + scissors.replace("\r\r", "\r") + "more prose\n"))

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
        # Git runs without the developer's config (a trailer.*.key changes the output).
        with tempfile.TemporaryDirectory() as home:
            empty = os.path.join(home, "gitconfig")
            open(empty, "w").close()
            env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
            env.update(GIT_CONFIG_GLOBAL=empty, GIT_CONFIG_NOSYSTEM="1", HOME=home, XDG_CONFIG_HOME=home, GIT_CEILING_DIRECTORIES=home)
            for message in GIT_CASES:
                self.assert_git_agrees(message, env, home)

    def assert_git_agrees(self, message, env, cwd):
        done = subprocess.run(
            ["git", "-c", "trailer.separators=:", "-c", "core.commentChar=#", "interpret-trailers", "--parse", "--no-divider"],
            input=message.encode("utf-8"), capture_output=True, check=True, env=env, cwd=cwd,
        )
        git = [line.rstrip() for line in done.stdout.decode("utf-8").splitlines()]
        ours = [" ".join(t.split()).replace(" :", ":", 1) for t in check.final_trailers(message)]
        self.assertEqual(ours, git, repr(message))

    @unittest.skipUnless(shutil.which("git"), "needs git")
    def test_folded_crlf_trailers_keep_the_inner_carriage_return(self):
        # Git unfolds a value by its line feeds only: the carriage return
        # before one stays in the value, and so does a space.
        messages = [
            "Fix it\r\n\r\n" + TRAILER.replace(" <", "\r\n <") + "\r\n",
            "Fix it\n\n" + TRAILER.replace(" <", " \n  <") + "\n",
            "Fix it\r\n\r\nCo-authored-by:\r\n  h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>\r\n",
        ]
        with tempfile.TemporaryDirectory() as home:
            empty = os.path.join(home, "gitconfig")
            open(empty, "w").close()
            env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
            env.update(GIT_CONFIG_GLOBAL=empty, GIT_CONFIG_NOSYSTEM="1", HOME=home, XDG_CONFIG_HOME=home, GIT_CEILING_DIRECTORIES=home)
            for message in messages:
                done = subprocess.run(
                    ["git", "-c", "trailer.separators=:", "interpret-trailers", "--parse", "--no-divider"],
                    input=message.encode("utf-8"), capture_output=True, check=True, env=env, cwd=home,
                )
                git = done.stdout.decode("utf-8").split("\n")[:-1]
                self.assertEqual(check.final_trailers(message), git, repr(message))
        self.assertFalse(check.commit_has_trailer(messages[0]))
        self.assertFalse(check.commit_has_trailer(messages[1]))
        self.assertTrue(check.commit_has_trailer(messages[2]))
        # The unfolded text shows the same line, so it is warned as malformed.
        self.assertEqual(len(check.malformed(check.unfolded(messages[0]))), 1)
        self.assertEqual(check.malformed(check.unfolded(messages[2])), [])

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

    def test_an_escaped_tag_quotes_nothing(self):
        # "\\<pre>" is text: what follows it is shown.
        self.assertTrue(check.body_has_trailer("- Render \\<pre> correctly.\n\n" + TRAILER))
        self.assertTrue(check.body_has_trailer("\\<pre>\n\n" + TRAILER))
        found = check.warnings(pr("- Render \\<pre> correctly.\n\n" + TRAILER), [commit("One\n\n" + TRAILER)])
        self.assertEqual(found, [])
        # An escaped backslash before it leaves the tag a tag.
        self.assertFalse(check.body_has_trailer("Example: \\\\<pre>\n" + TRAILER + "\n</pre>"))

    def test_a_lazy_quote_line_is_quoted(self):
        # A line right after a quoted paragraph goes on with it.
        body = "Summary.\n\n> Example footer:\n" + TRAILER
        self.assertFalse(check.body_has_trailer(body))
        found = check.warnings(pr(body), [commit("One\n\n" + TRAILER)])
        self.assertEqual(len(found), 1, found)
        self.assertIn("description has no h7-agent trailer", found[0])
        self.assertTrue(check.body_has_trailer(body + "\n\n" + TRAILER))
        # A blank line, a heading or a list item ends the quote.
        for gap in ("\n\n", "\n## Notes\n", "\n- Item\n"):
            self.assertTrue(check.body_has_trailer("> Example footer:" + gap + TRAILER), repr(gap))

    def test_prose_on_co_author_words_is_no_co_author(self):
        # Only `Name <email>` credits someone.
        prose = "- Recover wrapped\nCo-authored-by: lines when importing a message.\n\n" + TRAILER
        self.assertEqual(check.warnings(pr(prose), [commit("One\n\n" + TRAILER)]), [])
        message = "Recover wrapped\nCo-authored-by: lines when importing a message.\n\n" + TRAILER
        self.assertEqual(check.warnings(pr("Body\n\n" + TRAILER), [commit("Fix\n\n" + message)]), [])
        self.assertEqual(check.other_co_authors("Co-authored-by: Bob <bob@ex.org>"), ["Co-authored-by: Bob <bob@ex.org>"])

    def test_a_no_break_space_line_does_not_join_the_next(self):
        self.assertEqual(check.malformed("Fix\n\n\u00a0\n\n" + TRAILER), [])
        self.assertEqual(check.other_co_authors("x\n\u00a0\nCo-authored-by: Bob <b@ex.org>"), ["Co-authored-by: Bob <b@ex.org>"])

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
        # People who work at an assistant's company.
        self.assertFalse(check.has_other_attribution("x\n\nCo-authored-by: Jane Doe <jane.doe@openai.com>"))
        self.assertFalse(check.has_other_attribution("x\n\nCo-authored-by: Sam <sam@anthropic.com>"))

    def test_assistant_names_and_addresses_are_attribution(self):
        for line in [
            "Co-Authored-By: Claude Opus 4.5 <noreply@anthropic.com>",
            "Co-authored-by: Claude <claude@ex.org>",
            "Co-authored-by: Claude Code <x@ex.org>",
            "Co-authored-by: Copilot <175728472+Copilot@users.noreply.github.com>",
            "Co-authored-by: Cursor Agent <cursoragent@cursor.com>",
            "Co-authored-by: Someone <noreply@openai.com>",
            "Co-authored-by: Gemini <gemini@ex.org>",
            "Co-authored-by: gemini-code-assist[bot] <176961590+gemini-code-assist[bot]@users.noreply.github.com>",
            "Co-authored-by: Copilot[bot] <copilot[bot]@users.noreply.github.com>",
            "Co-authored-by: opencode <noreply@opencode.ai>",
            "Generated with OpenCode",
            "\U0001f916 Generated with [opencode](https://opencode.ai)",
            "Generated with [OpenAI Codex](https://openai.com/codex)",
        ]:
            self.assertTrue(check.has_other_attribution("x\n\n" + line), line)

    def test_an_h7_agent_line_without_a_colon_is_malformed(self):
        for line in (
            "Co-authored-by h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>",
            "Co-authored-by- H7 <371237253+x@users.noreply.github.com>",
        ):
            self.assertEqual(check.malformed("x\n\n" + line), [line])
            self.assertTrue(check.is_agent_text("x\n\n" + line))
        self.assertFalse(check.is_agent_text("x\n\nCo-authored-by Bob <bob@ex.org>"))

    def test_a_misspelt_co_author_token_is_malformed(self):
        address = " h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
        for token in ("Co-authored by:", "Coauthored-by:", "Co authored by:", "Co-Authored By", "coauthoredby:"):
            line = token + address
            self.assertEqual(check.malformed("x\n\n" + line), [line])
            self.assertTrue(check.is_agent_text("x\n\n" + line))
        self.assertFalse(check.is_agent_text("x\n\nCo-authored by Bob <bob@ex.org>"))
        found = check.warnings(pr("Plain."), [commit("Fix it\n\nCo-authored by:" + address)])
        joined = "\n".join(found)
        self.assertIn("malformed h7-agent line", joined)
        self.assertIn("no h7-agent trailer", joined)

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

    def test_a_closing_fence_has_at_most_3_spaces_of_indent(self):
        body = "```\nexample\n    ```\n" + TRAILER + "\n"
        self.assertFalse(check.body_has_trailer(body))
        self.assertTrue(check.body_has_trailer("```\nexample\n   ```\n" + TRAILER + "\n"))
        # In a list item, it counts from the item's content.
        self.assertTrue(check.body_has_trailer("10. ~~~\n    x\n    ~~~\n\n" + TRAILER))
        self.assertFalse(check.body_has_trailer("- ~~~\n  x\n      ~~~\n  " + TRAILER))
        # A line that leaves the list item ends its fence too.
        self.assertTrue(check.body_has_trailer("- ~~~\n  x\n      ~~~\n" + TRAILER))
        self.assertTrue(check.body_has_trailer("- Item\n    ~~~\n    text\n\n" + TRAILER))

    def test_a_fence_continuing_a_list_item_is_code(self):
        # The fence sits 1 space past the item's content (column 3): a fenced block in the item.
        body = "1. Example:\n    ```\n    " + TRAILER + "\n    ```\n"
        self.assertFalse(check.body_has_trailer(body))
        self.assertNotIn(TRAILER, check.visible(body))
        listed = check.visible("- a\n\n  ~~~\n  x\n  ~~~\n\n" + TRAILER)
        self.assertNotIn("x", listed.replace(TRAILER, ""))
        self.assertIn(TRAILER, listed)
        found = check.warnings(pr(body), [commit("One\n\n" + TRAILER)])
        self.assertEqual(len(found), 1, found)
        self.assertIn("description has no h7-agent trailer", found[0])
        # After the list ends, a fence needs 0-3 spaces again.
        self.assertIn(TRAILER, check.visible("- a\n\nText\n    ```\n" + TRAILER))
        # A paragraph continuing a list item is not indented code.
        self.assertIn(TRAILER, check.visible("- a\n\n    " + TRAILER))
        # Nested items count from their own content.
        self.assertFalse(check.body_has_trailer("- parent\n\n    - ~~~\n      " + TRAILER + "\n      ~~~"))
        # A thematic break is no list item.
        self.assertFalse(check.body_has_trailer("- - -\n\n    " + TRAILER))

    def test_a_backtick_in_the_info_string_opens_no_fence(self):
        body = "```cargo test``` passes.\n\n" + TRAILER
        self.assertTrue(check.body_has_trailer(body))
        self.assertIn("passes", check.visible(body))
        # A tilde fence's info string may hold backticks.
        self.assertNotIn(TRAILER, check.visible("~~~ `x`\n" + TRAILER))

    def test_pre_blocks_and_multi_line_code_are_not_visible(self):
        claude = "Co-Authored-By: Claude <noreply@anthropic.com>"
        for body in (
            "Agents add:\n<pre><code>" + claude + "\n</code></pre>\nafter",
            "Agents add:\n\n<PRE>\n" + claude + "\n</PRE>\n\nafter",
            "Agents add `the line\n" + claude + "\n` at the end.\nafter",
            "Agents add <code>the line\n" + claude + "\n</code> at the end.\nafter",
        ):
            shown = check.visible(body)
            self.assertFalse(check.is_agent_text(shown), body)
            self.assertIn("after", shown, body)
            # Each line stays a line.
            self.assertEqual(len(shown.split("\n")), len(body.split("\n")), body)
        # A span does not cross a blank line or a heading, and an escaped backtick opens none.
        self.assertTrue(check.has_other_attribution(check.visible("A `tick\n## Next\n" + claude + "\n` one")))
        escaped = check.visible("## Changelog\n- Fix pasting \\` here\n## Tests\n- Tried \\` there")
        self.assertEqual(escaped.split("\n"), ["## Changelog", "- Fix pasting \\` here", "## Tests", "- Tried \\` there"])
        self.assertEqual(check.visible("Use \\`" + claude + "\\`"), "Use \\`" + claude + "\\`")
        # An escaped backslash before a backtick still opens code.
        self.assertFalse(check.is_agent_text(check.visible("Use \\\\`" + claude + "`")))
        self.assertTrue(check.has_other_attribution(check.visible("A `tick\n\n" + claude + "\n\nand ` one")))

    def test_a_pre_block_in_a_list_item_is_not_visible(self):
        for body in ("- <pre>\n  " + TRAILER + "\n", "1. - <pre>\n     " + TRAILER + "\n  </pre>\n"):
            self.assertFalse(check.body_has_trailer(body), body)

    def test_a_blockquote_ends_its_fences_and_comments(self):
        for body in (
            "> ```\n> <!--\n> ```\n\n" + TRAILER,
            "> ```\n> <!--\n\n" + TRAILER,
            "> <!-- note\n\n" + TRAILER,
            "> <pre>\n> x\n\n" + TRAILER,
        ):
            self.assertTrue(check.body_has_trailer(body), body)
        # A quoted fence hides what it quotes.
        self.assertFalse(check.body_has_trailer("> ```\n> " + TRAILER + "\n> ```\n"))
        self.assertFalse(check.body_has_trailer("> > ~~~\n> > " + TRAILER + "\n"))

    def test_an_html_blockquote_or_an_inline_pre_hides_its_text(self):
        for body in (
            "Their footer:\n<blockquote>\n" + TRAILER + "\n</blockquote>\n",
            "Their footer:\n\n<blockquote>\n<pre>\nx\n</pre>\n" + TRAILER + "\n</blockquote>\n",
            "Example: <pre>\n" + TRAILER + "\n</pre>\n",
            "Example: <blockquote>\n" + TRAILER + "\n</blockquote>\n",
        ):
            self.assertFalse(check.body_has_trailer(body), body)
            self.assertTrue(check.body_has_trailer(body + "\n" + TRAILER), body)
        claude = "Co-Authored-By: Claude <noreply@anthropic.com>"
        self.assertEqual(check.warnings(pr("Quoted:\n<blockquote>\n" + claude + "\n</blockquote>\n"), [commit("Fix a typo")]), [])
        # In inline code, the tag quotes nothing.
        self.assertTrue(check.body_has_trailer("Use `<pre>` here.\n" + TRAILER))

    def test_a_comment_opener_in_code_over_lines_hides_nothing(self):
        self.assertTrue(check.body_has_trailer("Use `a <!--\nb` here.\n\n" + TRAILER))
        self.assertTrue(check.body_has_trailer("Use `a <!--\nb` here.\n" + TRAILER))
        claude = "Co-Authored-By: Claude <noreply@anthropic.com>"
        self.assertTrue(check.has_other_attribution(check.visible("Use `a <!--\nb` here.\n\n" + claude)))
        # With no closing run in its paragraph, it opens a comment.
        self.assertFalse(check.body_has_trailer("Use `a <!--\n\nb` " + TRAILER + "\n"))

    def test_inline_code_is_not_attribution(self):
        self.assertFalse(check.is_agent_text(check.visible("`Generated with Claude Code` is the default footer.")))
        self.assertFalse(check.is_agent_text(check.visible("`" + TRAILER + "`")))

    def test_folded_trailers_are_read_unfolded(self):
        folded = "Fix it\n\nCo-authored-by:\n  h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
        self.assertTrue(check.commit_has_trailer(folded))
        self.assertTrue(check.is_agent_text(check.unfolded(folded)))
        self.assertEqual(check.other_co_authors(check.unfolded(folded)), [])
        self.assertEqual(check.malformed(check.unfolded(folded)), [])
        # An indented line after prose stays its own line.
        self.assertEqual(check.unfolded("Prose.\n  code"), "Prose.\n  code")

    def test_comments_are_read_line_by_line(self):
        self.assertTrue(check.body_has_trailer("Use `<!--` here.\n\n" + TRAILER))
        self.assertTrue(check.body_has_trailer("Use ``<!--`` here.\n\n" + TRAILER))
        self.assertTrue(check.body_has_trailer("```\n<!--\n```\n\n" + TRAILER))
        self.assertFalse(check.body_has_trailer("x <!-- a `b` \n" + TRAILER + "\n-->"))
        self.assertFalse(check.body_has_trailer("See ``<!--`\n" + TRAILER + "\n-->"))
        self.assertTrue(check.body_has_trailer("x <!-- a --> y <!-- b\nc --> " + TRAILER))
        # An escaped "<" opens no comment; an escaped backslash before one does.
        self.assertTrue(check.body_has_trailer("Mention \\<!-- here.\n\n" + TRAILER))
        self.assertFalse(check.body_has_trailer("Mention \\\\<!-- here.\n\n" + TRAILER))

    def test_a_pre_block_after_other_tags_is_not_visible(self):
        body = "- One\n<details><summary>Example</summary><pre>\n" + TRAILER + "\n</pre></details>\n\n- Two\n"
        self.assertFalse(check.body_has_trailer(body))
        self.assertIn("- Two", check.visible(body))
        # Closed on its own line, it hides nothing after it.
        self.assertTrue(check.body_has_trailer("<details><pre>x</pre></details>\n\n" + TRAILER))

    def test_a_tag_in_prose_without_an_end_tag_hides_nothing(self):
        for body in ("- Escape <script> tags in output.\n\n## Tests\n\nran\n\n" + TRAILER,
                     "Fix <textarea> focus.\n" + TRAILER):
            self.assertTrue(check.body_has_trailer(body), body)
            self.assertEqual(check.warnings(pr(body), [commit("One\n\n" + TRAILER)]), [])
        # A later tag on the line that ends still hides.
        self.assertFalse(check.body_has_trailer("Escape <script> and <pre>\n" + TRAILER + "\n</pre>\n"))

    def test_a_tag_in_prose_hides_no_more_than_its_paragraph(self):
        # An end tag after a blank line or a heading is not its own.
        prose = "Titles with a <script> tag no longer run.\n"
        tail = "- A title ending in </script> shows as text.\n"
        for gap in ("\n", "## Changelog\n"):
            for body in (prose + gap + TRAILER + "\n\n" + tail, prose + gap + TRAILER + "\n" + tail):
                self.assertTrue(check.body_has_trailer(body), body)
                self.assertEqual(check.warnings(pr(body), [commit("One\n\n" + TRAILER)]), [], body)
        self.assertTrue(check.body_has_trailer("Example: <blockquote>\n\n" + TRAILER + "\n\nnot </blockquote> here\n"))
        # Its end tag in the paragraph still hides what comes before it.
        self.assertFalse(check.body_has_trailer("Example: <pre>\nx\n" + TRAILER + "\n</pre>\n"))

    def test_a_tag_that_starts_a_list_item_ends_with_the_item(self):
        for bullet in ("- <pre> blocks in replies now wrap.", "1. <script> runs.", "* <style> works.",
                       "- <textarea> focus.", "- <blockquote> quotes."):
            body = "Summary.\n\n## Changelog\n\n" + bullet + "\n\n## Tests\n\n- ran bun test\n\n" + TRAILER
            self.assertTrue(check.body_has_trailer(body), bullet)
            self.assertEqual(check.warnings(pr(body), [commit("One\n\n" + TRAILER)]), [], bullet)
        # Its indented lines still go on with it.
        self.assertFalse(check.body_has_trailer("- <pre>\n\n  " + TRAILER + "\n"))

    def test_an_html_blockquote_block_ends_at_a_blank_line(self):
        body = "Intro\n\n<blockquote>\nquoted\n\n" + TRAILER
        self.assertTrue(check.body_has_trailer(body))
        self.assertEqual(check.warnings(pr(body), [commit("One\n\n" + TRAILER)]), [])
        # A <pre> block does not.
        self.assertFalse(check.body_has_trailer("Intro\n\n<pre>\nx\n\n" + TRAILER))

    def test_an_end_tag_on_its_own_line_hides_past_blank_lines(self):
        for body in (
            "<blockquote>\n\n" + TRAILER + "\n\n</blockquote>\n",
            "Example: <pre>\n\n" + TRAILER + "\n\n</pre>\n",
            "Example: <blockquote>\n\n" + TRAILER + "\n\n</blockquote>\n",
            "- Example: <pre>\n\n  " + TRAILER + "\n\n  </pre>\n",
        ):
            self.assertFalse(check.body_has_trailer(body), body)
            found = check.warnings(pr(body), [commit("One\n\n" + TRAILER)])
            self.assertEqual(len(found), 1, found)
            self.assertIn("description has no h7-agent trailer", found[0])
        self.assertNotIn("hidden", check.visible("> Example: <pre>\n>\n> hidden\n> </pre>\n"))
        # What follows the end tag is shown; so is all after a blockquote
        # or list item that ends first.
        self.assertTrue(check.body_has_trailer("<blockquote>\n\nquoted\n\n</blockquote>\n\n" + TRAILER))
        self.assertTrue(check.body_has_trailer("> Example: <pre>\n\n" + TRAILER + "\n\n</pre>\n"))
        self.assertTrue(check.body_has_trailer("- Example: <pre>\n\n" + TRAILER + "\n\n</pre>\n"))

    def test_a_tag_in_prose_ends_before_a_later_block(self):
        # A later heading or block ends its search: a <pre> block further
        # down does not hide all between.
        for tag in ("pre", "blockquote"):
            for block in ("<pre>\nlog\n</pre>\n", "<" + tag + ">\nlog\n</" + tag + ">\n"):
                body = (
                    "The pager now escapes <" + tag + "> in output.\n\n## Changelog\n\n- Fixed: escaping.\n\n"
                    + TRAILER + "\n\n## Tests\n\n" + block
                )
                self.assertTrue(check.body_has_trailer(body), body)
                self.assertIn("Fixed: escaping.", check.visible(body))
            self.assertTrue(check.body_has_trailer(
                "Escape <" + tag + ">.\n\n" + TRAILER + "\n\n```\nx\n</" + tag + ">\n```\n"
            ))

    def test_inline_code_from_a_line_before_opens_no_comment(self):
        for body in ("Use `foo\n<!-- bar` here.\n\n" + TRAILER, "> Use `foo\n<!-- bar` here.\n\n" + TRAILER):
            self.assertTrue(check.body_has_trailer(body), body)
            self.assertEqual(check.warnings(pr(body), [commit("One\n\n" + TRAILER)]), [], body)
        # A real comment on such a line still hides its text.
        self.assertNotIn("secret", check.visible("Use `foo\nbar` <!-- secret -->\n"))
        self.assertNotIn("secret", check.visible("Use <code>foo\n<!-- secret --></code>\n"))

    def test_a_tag_in_inline_code_hides_nothing(self):
        for body in ("- <kbd>Enter</kbd> inserts `<pre>`.\n\n## Tests\n\nran\n\n" + TRAILER,
                     "- Typing `a\n  <pre>` works.\n\n" + TRAILER,
                     "Use `x\n<script>` here.\n" + TRAILER + "\n</script>\n"):
            self.assertTrue(check.body_has_trailer(body), body)
            self.assertEqual(check.warnings(pr(body), [commit("One\n\n" + TRAILER)]), [])

    def test_indented_code_after_a_setext_heading_is_not_visible(self):
        for underline in ("=======", "-------"):
            body = "Example\n" + underline + "\n    " + TRAILER
            self.assertFalse(check.body_has_trailer(body), underline)
            found = check.warnings(pr(body), [commit("One\n\n" + TRAILER)])
            self.assertEqual(len(found), 1, found)
            self.assertIn("description has no h7-agent trailer", found[0])
        # After a blank line, "===" is a paragraph: an indented line goes on with it.
        self.assertTrue(check.body_has_trailer("Intro\n\n===\n    " + TRAILER))

    def test_a_lazy_quote_line_in_a_list_item_is_quoted(self):
        for body in ("- > quoted\n  " + TRAILER, "- > quoted\n" + TRAILER, "1. > > quoted\n   " + TRAILER):
            self.assertFalse(check.body_has_trailer(body), body)
            self.assertEqual(len(check.warnings(pr(body), [commit("One\n\n" + TRAILER)])), 1, body)
        # After a blank line, it is the item's own text.
        self.assertTrue(check.body_has_trailer("- > quoted\n\n  " + TRAILER))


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

    def test_a_fork_branch_name_exempts_nothing(self):
        claude = [commit("Fix\n\nCo-Authored-By: Claude <noreply@anthropic.com>")]
        self.assertNotEqual(check.warnings(pr("Body", branch="dispatch/5", repo="someone/h7"), claude), [])
        self.assertNotEqual(check.warnings(pr("Body", branch="dispatch/5", repo=None), claude), [])
        signed = [commit("Fix\n\n" + TRAILER)]
        for branch, base in (("staging", "v2"), ("master", "staging"), ("v2", "staging"),
                             ("release/v0.4.0", "master"), ("back-merge/v0.4.0", "staging")):
            found = check.warnings(pr("Body", branch=branch, base=base, repo="someone/h7"), signed)
            self.assertEqual(len(found), 1, (branch, found))
            self.assertIn("description has no h7-agent trailer", found[0])
            # The same branch in this repo is an integration one.
            self.assertEqual(check.warnings(pr("Body", branch=branch, base=base), signed), [], branch)

    def test_the_dispatch_fork_fallback_is_not_checked(self):
        # The Dispatch agent opens its pull request from a fork when it may not push here.
        body = "Fixes #5\n\n## Debug\n\n<!-- h7-dispatch-run -->\nrun\n<!-- /h7-dispatch-run -->\n"
        codex = [commit("[Dispatch #5] Fix\n\n" + body, email="codex@openai.com")]
        fork = dict(pr(body, branch="dispatch/5", author="someone", repo="someone/h7"), title="[Dispatch #5] Fix")
        self.assertEqual(check.warnings(fork, codex), [])
        # Its title, its branch and both markers must say so.
        for changed in (dict(fork, title="[Dispatch #6] Fix"), dict(fork, title="Fix"),
                        dict(fork, body=body.replace("<!-- /h7-dispatch-run -->", "")),
                        dict(fork, head={"ref": "dispatch/x", "repo": {"full_name": "someone/h7"}})):
            self.assertEqual(len(check.warnings(changed, codex)), 2, changed)

    def test_only_issue_branches_are_dispatch(self):
        commits = [commit("Fix\n\nCo-Authored-By: Claude <noreply@anthropic.com>")]
        for branch in ("dispatch/docs", "dispatch/12/x", "dispatch/"):
            self.assertNotEqual(check.warnings(pr("Body", branch=branch), commits), [], branch)

    def test_release_prs_check_only_their_new_commits(self):
        older = [commit("One\n\n" + TRAILER, "1" * 40), commit("Older work", "2" * 40)]
        release = commit("Release v0.4.0", "3" * 40, author="github-actions[bot]")
        inherited = {"1" * 40, "2" * 40}
        data = pr("Release", branch="release/v0.4.0", base="master")
        self.assertEqual(check.warnings(data, [*older, release], inherited), [])
        # An agent's changelog fix on the release branch is checked; the
        # bot-written description is not.
        fix = commit("Fix the changelog\n\nCo-Authored-By: Claude <noreply@anthropic.com>", "4" * 40)
        found = check.warnings(data, [*older, release, fix], inherited)
        self.assertEqual(len(found), 2, found)
        self.assertTrue(all("4444444" in w for w in found), found)
        self.assertEqual(check.warnings(data, [*older, release, commit("Fix it\n\n" + TRAILER, "4" * 40)], inherited), [])
        # A fix with no trailer is warned once the release branch has an agent's commit.
        found = check.warnings(data, [*older, release, fix, commit("Tidy", "5" * 40)], inherited)
        self.assertIn("5555555", "\n".join(found))

    def test_inline_code_comment_opener_does_not_hide_warnings(self):
        body = "Use `<!--` here.\n\n" + TRAILER
        found = check.warnings(pr(body), [commit("One\n\n" + TRAILER, "1" * 40), commit("Two", "2" * 40)])
        self.assertEqual(len(found), 1, found)
        self.assertIn("2222222", found[0])

    def test_a_quoted_trailer_after_an_indented_fence_is_warned(self):
        body = "Docs:\n\n```\nexample\n    ```\n" + TRAILER + "\n```\n"
        found = check.warnings(pr(body), [commit("One\n\n" + TRAILER)])
        self.assertEqual(len(found), 1, found)
        self.assertIn("description has no h7-agent trailer", found[0])

    def test_back_merges_into_staging_are_not_checked(self):
        commits = [commit("Release v0.4.0", "1" * 40, author="github-actions[bot]"), commit("Changelog\n\n" + TRAILER, "2" * 40)]
        inherited = {"1" * 40, "2" * 40}
        self.assertEqual(check.warnings(pr("Back-merge", branch="back-merge/v0.4.0", author="github-actions[bot]"), commits, inherited), [])
        # The same branch name into master is checked as any branch.
        self.assertNotEqual(check.warnings(pr("Back-merge", branch="back-merge/v0.4.0", base="master"), commits), [])
        # Only back-merge/vX.Y.Z and release/vX.Y.Z branches are integration ones.
        self.assertEqual(check.warnings(pr("Back-merge", branch="back-merge/v0.5.0-rc.1"), commits, inherited), [])
        # Here only the description marks the pull request as an agent's.
        new = [commit("More notes", "2" * 40)]
        for branch, base in (("back-merge/notes", "staging"), ("release/notes", "master"), ("release/v0.4", "master")):
            found = check.warnings(pr("Notes\n\n" + TRAILER, branch=branch, base=base), new)
            self.assertEqual(len(found), 1, (branch, found))
            self.assertIn("2222222", found[0])

    def test_sync_prs_between_long_lived_branches_skip_inherited_commits(self):
        commits = [
            commit("One\n\n" + TRAILER, "1" * 40),
            commit("Release v0.4.0", "2" * 40, author="github-actions[bot]"),
            commit("Fix #12\n\nCo-Authored-By: Claude <noreply@anthropic.com>", "3" * 40, author="h7-dispatch[bot]"),
        ]
        inherited = {c["sha"] for c in commits}
        # Merge staging into v2 (M0.8), and v2 back into staging (M10).
        self.assertEqual(check.warnings(pr("Merge staging into v2", branch="staging", base="v2"), commits, inherited), [])
        self.assertEqual(check.warnings(pr("Merge v2", branch="v2", base="staging"), commits, inherited), [])
        # A fixup made on the way is checked; the description is not.
        found = check.warnings(pr("Merge staging into v2", branch="staging", base="v2"), [*commits, commit("Fix the merge", "4" * 40)], inherited | {"1" * 40})
        self.assertEqual(found, [])
        fresh = commit("Fix the merge\n\n" + TRAILER.replace("371237253", "1"), "4" * 40)
        found = check.warnings(pr("Merge v2", branch="v2", base="staging"), [*commits, fresh], inherited)
        self.assertTrue(found and all("4444444" in w for w in found), found)

    def test_a_bot_opened_pr_counts_as_an_agent_pr(self):
        found = check.warnings(pr("Fixes the bug.", author="copilot-swe-agent[bot]"), [commit("Fix the bug")])
        joined = "\n".join(found)
        self.assertIn("aaaaaaa", joined)
        self.assertIn("description", joined)
        # Bots that are not coding agents are left alone.
        for author in ("github-actions[bot]", "dependabot[bot]", "renovate[bot]"):
            self.assertEqual(check.warnings(pr("Bump", author=author), [commit("Bump x")]), [], author)

    def test_a_bot_without_the_bot_suffix_counts_as_an_agent(self):
        # GitHub's Copilot agent opens and authors as "Copilot" (type Bot).
        commits = [commit("Fix the bug\n\nCo-authored-by: Bob <bob@ex.org>", author="Copilot")]
        found = check.warnings(pr("Fixes the bug.", author="Copilot"), commits)
        joined = "\n".join(found)
        self.assertIn("has no h7-agent trailer", joined)
        self.assertIn("another co-author line", joined)
        self.assertIn("description", joined)
        # A commit author alone marks a human-opened pull request.
        self.assertIn("aaaaaaa", "\n".join(check.warnings(pr("Plain."), [commit("Fix", author="Copilot")])))
        # Any account of type Bot does.
        other = dict(commit("Fix"), author={"login": "some-agent", "type": "Bot"})
        self.assertIn("aaaaaaa", "\n".join(check.warnings(pr("Plain."), [other])))
        self.assertTrue(check.is_agent_user({"login": "copilot"}))
        self.assertFalse(check.is_agent_user({"login": "github-actions[bot]", "type": "Bot"}))
        self.assertFalse(check.is_agent_user({"login": "hkfe", "type": "User"}))

    def test_an_agent_git_address_marks_a_human_opened_pr(self):
        for email in ("codex@openai.com", "noreply@anthropic.com", "Cursoragent@cursor.com"):
            found = check.warnings(pr("Body"), [commit("Fix the bug", author=None, email=email)])
            self.assertEqual(len(found), 2, (email, found))
        self.assertEqual(check.warnings(pr("Body"), [commit("Fix the bug", author=None, email="ann@openai.com")]), [])

    def test_a_bot_authored_commit_marks_a_human_opened_pr(self):
        commits = [commit("One\n\n" + TRAILER, "1" * 40), commit("Fix the bug", "2" * 40, author="copilot-swe-agent[bot]")]
        found = check.warnings(pr("Body\n\n" + TRAILER), commits)
        self.assertEqual(len(found), 1, found)
        self.assertIn("2222222", found[0])
        found = check.warnings(pr("Plain change."), [commit("Fix the bug", author="copilot-swe-agent[bot]")])
        self.assertIn("description", "\n".join(found))
        # Bots that are not coding agents, and commits with no GitHub user, are left alone.
        self.assertEqual(check.warnings(pr("Bump"), [commit("Bump x", author="dependabot[bot]")]), [])
        self.assertEqual(check.warnings(pr("Plain."), [dict(commit("Fix"), author=None)]), [])

    def test_a_line_folded_into_another_trailer_is_warned(self):
        # Git reads the indented line as the sign-off's value: no co-author.
        message = "One\n\nSigned-off-by: x\n  " + TRAILER
        self.assertFalse(check.commit_has_trailer(message))
        found = check.warnings(pr("Body"), [commit(message)])
        joined = "\n".join(found)
        self.assertIn("outside its final trailer block", joined)
        self.assertIn("description", joined)
        wrong = "Co-authored-by: h7-agent[bot] <1+h7-agent[bot]@users.noreply.github.com>"
        found = check.warnings(pr("Body\n\n" + TRAILER), [commit("One\n\nSigned-off-by: x\n  " + wrong)])
        self.assertIn("malformed h7-agent line: " + wrong, "\n".join(found))
        found = check.warnings(pr("Body\n\n" + TRAILER), [commit("One\n\nSigned-off-by: x\n  Co-Authored-By: Claude <noreply@anthropic.com>\n" + TRAILER)])
        self.assertIn("another assistant's attribution", "\n".join(found))
        # A trailer folded onto its own value is read whole, not line by line.
        folded = "One\n\n" + TRAILER.replace(" <", "\n  <")
        self.assertEqual(check.warnings(pr("Body\n\n" + TRAILER), [commit(folded)]), [])
        self.assertEqual(check.warnings(pr("Plain."), [commit("One\n\nCo-authored-by: Claude\n  Dubois <cd@ex.org>")]), [])
        # A person's co-author line folded into another trailer is warned too.
        bob = "Co-authored-by: Bob <bob@example.org>"
        found = check.warnings(pr("Body\n\n" + TRAILER), [commit("One\n\nSigned-off-by: x\n  " + bob + "\n" + TRAILER)])
        self.assertEqual(len(found), 1, found)
        self.assertIn("another co-author line: " + bob, found[0])

    def test_a_folded_co_author_line_in_the_description_marks_and_warns(self):
        folded = "Body\n\nCo-authored-by:\n  h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>\n"
        for body in (folded, folded.replace("\n", "\r\n")):
            found = check.warnings(pr(body), [commit("Fix")])
            self.assertEqual(len(found), 2, found)
            self.assertIn("has no h7-agent trailer", found[0])
            self.assertIn("description has no h7-agent trailer", found[1])
        claude = "Body\n\nCo-authored-by:\n  Claude <noreply@anthropic.com>\n\n" + TRAILER
        found = check.warnings(pr(claude), [commit("Fix\n\n" + TRAILER)])
        self.assertEqual(len(found), 1, found)
        self.assertIn("description carries another assistant's attribution", found[0])

    def test_a_fenced_trailer_in_a_human_commit_does_not_mark(self):
        documented = "Document the trailer\n\nAgents end with:\n\n```\n" + TRAILER + "\n```\n"
        self.assertEqual(check.warnings(pr("Body"), [commit(documented)]), [])
        claude = "Document it\n\n```\nCo-Authored-By: Claude <noreply@anthropic.com>\n```\n"
        self.assertEqual(check.warnings(pr("Body"), [commit(claude)]), [])
        # Outside the fence it marks.
        self.assertNotEqual(check.warnings(pr("Body"), [commit("Fix\n\n" + TRAILER + "\n\nMore")]), [])

    def test_a_folded_trailer_gets_no_warning(self):
        folded = "One\n\nCo-authored-by:\n  h7-agent[bot] <371237253+h7-agent[bot]@users.noreply.github.com>"
        self.assertEqual(check.warnings(pr("Body\n\n" + TRAILER), [commit(folded)]), [])

    def test_inline_code_attribution_does_not_mark_a_human_pr(self):
        body = "`Generated with Claude Code` and `" + TRAILER + "` are agent lines.\n"
        self.assertEqual(check.warnings(pr(body), [commit("Fix a typo")]), [])

    def test_quoted_attribution_does_not_mark_a_human_pr(self):
        for body in (
            "Their footer:\n\n> Generated with [Claude Code](https://claude.com/claude-code)\n",
            "Their footer:\n\n  > \U0001f916 Generated with [Claude Code](https://claude.com/claude-code)\n",
            "Their line:\n<pre><code>Co-Authored-By: Claude &lt;noreply@anthropic.com&gt;\nCo-Authored-By: Claude <noreply@anthropic.com>\n</code></pre>\n",
        ):
            self.assertEqual(check.warnings(pr(body), [commit("Fix a typo")]), [], body)
        # Quoted in a human commit's prose, it does not mark either.
        prose = commit('Catch footers\n\n- "Generated with Claude Code" footers are now caught.')
        self.assertEqual(check.warnings(pr("Plain."), [prose]), [])
        self.assertFalse(check.has_other_attribution("- Generated with Claude Code"))
        # Not quoted, it still marks.
        self.assertTrue(check.has_other_attribution("\U0001f916 Generated with [Claude Code](https://claude.com/claude-code)"))

    def test_gemini_attribution_marks_an_agent_pr(self):
        found = check.warnings(pr("Body\n\nGenerated with Gemini CLI"), [commit("Fix the bug")])
        joined = "\n".join(found)
        self.assertIn("aaaaaaa", joined)
        self.assertIn("another assistant's attribution", joined)

    def test_a_person_at_an_assistant_company_is_another_co_author(self):
        message = "One\n\nCo-authored-by: Jane Doe <jane.doe@openai.com>\n" + TRAILER
        found = check.warnings(pr("Body\n\n" + TRAILER), [commit(message)])
        self.assertEqual(len(found), 1, found)
        self.assertIn("another co-author line", found[0])

    def test_a_missing_body_is_empty(self):
        found = check.warnings({"body": None, "head": {"ref": "x"}, "base": {"ref": "staging"}, "user": {"login": "hkfe"}}, [commit("One\n\n" + TRAILER)])
        self.assertEqual(len(found), 1)

    def test_a_truncated_commit_list_is_warned_on_every_pr(self):
        data = dict(pr("Body\n\n" + TRAILER), commits=300)
        found = check.warnings(data, [commit("Fix\n\n" + TRAILER)])
        self.assertEqual(found, ["Only 1 of 300 commits could be read; the rest are not checked."])
        # The unread commits may be an agent's: a human or release pull
        # request gets the note too.
        note = ["Only 1 of 300 commits could be read; the rest are not checked."]
        self.assertEqual(check.warnings(dict(pr("Plain change."), commits=300), [commit("Fix a typo")]), note)
        release = dict(pr("Release", branch="release/v0.5.0", base="master"), commits=300)
        self.assertEqual(check.warnings(release, [commit("Release v0.5.0", author="github-actions[bot]")]), note)
        # A full list read another way (a compare) is not cut.
        self.assertEqual(check.warnings(data, [commit("Fix\n\n" + TRAILER)], total=1), [])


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
        with mock.patch.object(check.subprocess, "run", fake_run), redirect_stdout(buf), \
                mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "hkfe/h7"}):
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

    def test_a_clean_agent_pr_reads_no_compares(self):
        data = dict(pr("Body\n\n" + TRAILER), commits=1)
        data["head"]["sha"] = "1" * 40
        code, out, calls = self.run_main([(0, json.dumps(data)), (0, json.dumps([[commit("One\n\n" + TRAILER, "1" * 40)]]))])
        self.assertEqual((code, out.strip()), (0, "No missing h7-agent trailers."))
        self.assertEqual(len(calls), 2)

    def test_a_clean_pr_says_so(self):
        body = json.dumps(dict(pr("Plain."), commits=1))
        code, out, _ = self.run_main([(0, body), (0, json.dumps([[commit("Fix")]]))])
        self.assertEqual((code, out.strip()), (0, "No missing h7-agent trailers."))

    def test_a_gh_error_is_one_escaped_warning(self):
        code, out, _ = self.run_main([(1, "")])
        self.assertEqual(code, 0)
        self.assertEqual(out, "::warning title=h7-agent co-author::Could not read the pull request: boom%0Asecond line\n")

    def test_a_code_page_console_gets_no_crash(self):
        body = json.dumps(dict(pr("Body\n\n" + TRAILER), commits=1))
        raw = io.BytesIO()
        stream = io.TextIOWrapper(raw, encoding="cp1252")
        with mock.patch.object(check.subprocess, "run", lambda args, **kw: subprocess.CompletedProcess(
            args, 0, stdout=body if "--paginate" not in args else json.dumps([[commit("Ship \U0001f680")]]), stderr=""
        )), redirect_stdout(stream):
            code = check.main(["7"])
            stream.flush()
        self.assertEqual(code, 0)
        self.assertIn("Ship \U0001f680".encode("utf-8"), raw.getvalue())

    def test_commits_already_on_a_long_lived_branch_are_skipped(self):
        data = dict(pr("Merge staging into v2", branch="staging", base="v2"), commits=2)
        data["head"]["sha"] = "2" * 40
        commits = [commit("Older work", "1" * 40), commit("Fix the merge", "2" * 40, author="Copilot")]
        compare_v2 = [{"ahead_by": 2, "commits": commits}]
        compare_staging = [{"ahead_by": 0, "commits": []}]
        compare_master = [{"ahead_by": 2, "commits": [{"sha": "1" * 40}, {"sha": "2" * 40}]}]
        code, out, calls = self.run_main([
            (0, json.dumps(data)), (0, json.dumps([commits])), (0, json.dumps(compare_v2)),
            (0, json.dumps(compare_staging)), (0, json.dumps(compare_master)),
        ])
        self.assertEqual(code, 0)
        # An integration pull request's commits come from a compare with its base.
        self.assertEqual([c[0][-1] for c in calls[2:]], [
            "repos/hkfe/h7/compare/v2..." + "2" * 40 + "?per_page=100",
            "repos/hkfe/h7/compare/staging..." + "2" * 40 + "?per_page=100",
            "repos/hkfe/h7/compare/master..." + "2" * 40 + "?per_page=100",
        ])
        self.assertEqual(out.strip(), "No missing h7-agent trailers.")
        # A partial or failed compare exempts nothing.
        code, out, _ = self.run_main([
            (0, json.dumps(data)), (0, json.dumps([commits])), (1, ""),
            (1, ""), (0, json.dumps([{"ahead_by": 300, "commits": []}])),
        ])
        self.assertIn("2222222", out)
        self.assertIn("1111111", out)
        # A push between the two reads: the listed head is not the one compared.
        moved = dict(data, head=dict(data["head"], sha="9" * 40))
        code, out, calls = self.run_main([(0, json.dumps(moved)), (0, json.dumps([commits])), (1, "")])
        self.assertEqual(len(calls), 3)
        self.assertIn("1111111", out)

    def test_a_pr_past_250_commits_is_read_from_a_compare(self):
        # The commits endpoint stops at 250: the head (last) is not listed.
        head = "3" * 40
        data = dict(pr("Release", branch="release/v0.5.0", base="master"), commits=3)
        data["head"]["sha"] = head
        merged = [commit("Older\n\n" + TRAILER, "1" * 40), commit("Older, no line", "2" * 40)]
        fix = commit("Fix the changelog\n\n" + TRAILER.replace("371237253", "1"), head)
        full = [{"ahead_by": 3, "commits": merged + [fix]}]
        on_staging = [{"ahead_by": 1, "commits": [fix]}]
        code, out, calls = self.run_main([
            (0, json.dumps(data)), (0, json.dumps([merged])), (0, json.dumps(full)),
            (0, json.dumps(on_staging)), (1, ""),
        ])
        self.assertEqual([c[0][-1].split("...")[0] for c in calls[2:]], [
            "repos/hkfe/h7/compare/master", "repos/hkfe/h7/compare/staging", "repos/hkfe/h7/compare/v2",
        ])
        # Staging's commits are not checked; the new one is, and nothing is cut.
        self.assertNotIn("2222222", out)
        self.assertIn("3333333", out)
        self.assertNotIn("Only", out)
        # Any pull request whose list is cut is read the same way.
        data = dict(pr("Body\n\n" + TRAILER), commits=2)
        data["head"]["sha"] = "2" * 40
        listed = [commit("One\n\n" + TRAILER, "1" * 40)]
        full = [{"ahead_by": 2, "commits": listed + [commit("Two", "2" * 40)]}]
        code, out, calls = self.run_main([
            (0, json.dumps(data)), (0, json.dumps([listed])), (0, json.dumps(full)), (1, ""), (1, ""),
        ])
        self.assertEqual(calls[2][0][-1], "repos/hkfe/h7/compare/staging..." + "2" * 40 + "?per_page=100")
        self.assertIn("2222222", out)
        self.assertNotIn("Only", out)
        # A compare that fails leaves the cut list, and says so.
        code, out, _ = self.run_main([(0, json.dumps(data)), (0, json.dumps([listed])), (1, "")])
        self.assertIn("Only 1 of 2 commits", out)

    def test_every_compare_page_is_read(self):
        head = "4" * 40
        data = dict(pr("Body\n\n" + TRAILER), commits=4)
        data["head"]["sha"] = head
        signed, new = commit("One\n\n" + TRAILER, "1" * 40), commit("Two, no line", "2" * 40)
        inherited, last = commit("Three, no line", "3" * 40), commit("Four\n\n" + TRAILER, head)
        # The commits endpoint is cut; the compare comes in two pages.
        full = [{"ahead_by": 4, "commits": [signed, new]}, {"ahead_by": 4, "commits": [inherited, last]}]
        # Master has the third commit: it is missing from the second page of that compare.
        master = [{"ahead_by": 3, "commits": [signed]}, {"ahead_by": 3, "commits": [new, last]}]
        code, out, calls = self.run_main([
            (0, json.dumps(data)), (0, json.dumps([[signed]])), (0, json.dumps(full)),
            (0, json.dumps(master)), (1, ""),
        ])
        self.assertEqual([c[0][-1].split("...")[0] for c in calls[2:]], [
            "repos/hkfe/h7/compare/staging", "repos/hkfe/h7/compare/master", "repos/hkfe/h7/compare/v2",
        ])
        self.assertIn("2222222", out)
        self.assertNotIn("3333333", out)
        self.assertNotIn("Only", out)
        self.assertEqual(out.count("::warning"), 1, out)
        # Pages that together hold fewer commits than ahead_by: that compare is not used.
        short = [{"ahead_by": 4, "commits": [signed]}, {"ahead_by": 4, "commits": [new, last]}]
        code, out, _ = self.run_main([(0, json.dumps(data)), (0, json.dumps([[signed]])), (0, json.dumps(short))])
        self.assertIn("Only 1 of 4 commits", out)
        master_short = [{"ahead_by": 4, "commits": [signed]}, {"ahead_by": 4, "commits": [new, last]}]
        code, out, _ = self.run_main([
            (0, json.dumps(data)), (0, json.dumps([[signed]])), (0, json.dumps(full)),
            (0, json.dumps(master_short)), (1, ""),
        ])
        # Nothing is exempted: the third commit is warned on too.
        self.assertIn("2222222", out)
        self.assertIn("3333333", out)

    def test_empty_output_is_a_warning_not_a_crash(self):
        code, out, _ = self.run_main([(0, "")])
        self.assertEqual(code, 0)
        self.assertIn("Could not read the pull request", out)


class DocsTest(unittest.TestCase):
    def test_the_agent_docs_and_template_carry_the_trailer(self):
        for path in ("AGENTS.md", ".claude/CLAUDE.md", ".github/pull_request_template.md"):
            text = (ROOT / path).read_text(encoding="utf-8")
            self.assertIn(TRAILER, text, path)
            # Git finds no trailer right under the subject line.
            self.assertIn("after a blank line", " ".join(text.split()), path)
        found = check.warnings(pr("Body\n\n" + TRAILER), [commit("Fix it")])
        self.assertIn("after a blank line", found[0])

    def test_the_docs_keep_dispatch_runs_without_the_line(self):
        # plugins/dispatch/src/prompt.luau asks for no Co-Authored-By line.
        for path in ("AGENTS.md", ".claude/CLAUDE.md", ".github/CONTRIBUTING.md"):
            self.assertIn("Dispatch runs", (ROOT / path).read_text(encoding="utf-8"), path)

    def test_the_workflow_runs_the_check_as_a_warning(self):
        text = (ROOT / ".github" / "workflows" / "pr-hygiene.yml").read_text(encoding="utf-8")
        self.assertIn(".github/scripts/coauthor_check.py", text)
        self.assertIn("continue-on-error: true", text)
        # PRs into v2 (plan-outline.md) are checked too.
        self.assertIn("branches: [staging, master, v2]", text)
        # It runs on fork PRs (only the Label step is for same-repository
        # ones) and when the Label step fails.
        step = text[text.index("      - name: Co-author\n"):]
        step = step[: step.index("\n      - ", 1)]
        self.assertIn("if: ${{ !cancelled() }}", step)
        self.assertNotIn("head.repo.full_name", step)
        job = text[text.index("\n  hygiene:\n"):text.index("    steps:")]
        self.assertNotIn("head.repo.full_name", job)

    def test_ci_runs_these_tests_when_the_docs_change(self):
        spec = importlib.util.spec_from_file_location("changes", ROOT / ".github" / "scripts" / "changes.py")
        changes = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(changes)
        for path in ("AGENTS.md", ".claude/CLAUDE.md", ".github/CONTRIBUTING.md", ".github/pull_request_template.md", ".github/workflows/pr-hygiene.yml"):
            self.assertTrue(changes.matches(path, changes.GROUPS["python"]), path)


if __name__ == "__main__":
    unittest.main()
