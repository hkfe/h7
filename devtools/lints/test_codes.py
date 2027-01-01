"""Tests of codes.py (error codes spec 14, L5 to L7) on planted trees, and
the lint on this repo's own tree."""

from __future__ import annotations

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import codes  # noqa: E402

ERRORS = {
    "codes": {"h7/git_failed": {}, "h7/client_unbound": {}},
    "renamed": {"h7/tui_unbound": {"new": "h7/client_unbound"}},
    "retired": {"h7/theme_incomplete": {}},
}


class Tree:
    """A planted repo in a temporary folder."""

    def __init__(self) -> None:
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)
        self.write(str(codes.ERRORS_JSON), json.dumps(ERRORS))

    def write(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def run(self, *flags: str) -> tuple[int, list[str]]:
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            status = codes.main(list(flags), root=self.root)
        return status, out.getvalue().splitlines()

    def close(self) -> None:
        self.dir.cleanup()


class TsTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tree = Tree()
        self.addCleanup(self.tree.close)

    def test_a_literal_in_the_sdk_or_the_tui_is_caught(self) -> None:
        self.tree.write("sdk/ts/src/client/a.ts", 'const x = "h7/sdk_closed"\n')
        self.tree.write("clients/tui/src/b.tsx", "if (code === 'h7/busy') go()\n")
        status, hits = self.tree.run("--ts")
        self.assertEqual(status, 1)
        self.assertEqual([h.split(":")[0] for h in hits], ["sdk/ts/src/client/a.ts", "clients/tui/src/b.tsx"])

    def test_constants_comments_and_generated_code_are_not(self) -> None:
        self.tree.write(
            "clients/tui/src/a.ts",
            "// fails with \"h7/busy\"\n/* or 'h7/denied' */\nconst x = Codes.BUSY\nimport { y } from \"@h7/client\"\n",
        )
        self.tree.write("sdk/ts/src/gen/errors.ts", 'export const Codes = { BUSY: "h7/busy" }\n')
        self.tree.write("sdk/ts/src/testing/fake.ts", 'throw new H7Error("h7/fake_failed", "x")\n')
        self.tree.write("clients/tui/test/a.test.ts", 'expect(code).toBe("h7/busy")\n')
        self.assertEqual(self.tree.run("--ts"), (0, []))

    def test_a_prefix_or_suffix_test_on_a_code_is_caught(self) -> None:
        self.tree.write("clients/tui/src/a.ts", "if (e.code.endsWith(\"_not_found\")) x()\nif (errCode?.startsWith(p)) y()\n")
        status, hits = self.tree.run("--ts")
        self.assertEqual(status, 1)
        self.assertEqual(len(hits), 2)
        self.assertIn("prefix or suffix", hits[0])

    def test_other_prefix_tests_are_not(self) -> None:
        self.tree.write("clients/tui/src/a.ts", 'if (name.startsWith("thread.")) x()\nconst d = decode.startsWith\n')
        self.assertEqual(self.tree.run("--ts"), (0, []))

    def test_a_template_and_a_regular_expression_do_not_hide_a_literal(self) -> None:
        self.tree.write(
            "clients/tui/src/a.ts",
            'const t = `a ${b ? "x" : "y"} // not a comment`\nconst r = /"[a-z]+/\nconst c = "h7/busy"\n',
        )
        status, hits = self.tree.run("--ts")
        self.assertEqual(status, 1)
        self.assertEqual([h.split(":")[1] for h in hits], ["3"])


class PyTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tree = Tree()
        self.addCleanup(self.tree.close)

    def test_a_literal_in_packaging_is_caught(self) -> None:
        self.tree.write("packaging/h7up/core.py", 'CODE = "h7/update_failed"\n')
        status, hits = self.tree.run("--py")
        self.assertEqual(status, 1)
        self.assertTrue(hits[0].startswith("packaging/h7up/core.py:1:"))

    def test_an_f_string_literal_is_caught(self) -> None:
        # Python 3.12 tokenizes an f-string apart from a plain string.
        self.tree.write("packaging/h7up/core.py", 'x = 1\nCODE = f"h7/{name}"\nOTHER = f"{name} h7/x"\n')
        status, hits = self.tree.run("--py")
        self.assertEqual(status, 1)
        self.assertEqual(len(hits), 1)
        self.assertTrue(hits[0].startswith("packaging/h7up/core.py:2:"))

    def test_codes_py_tests_comments_and_docstrings_are_not(self) -> None:
        self.tree.write("packaging/h7up/codes.py", 'CODES = {"h7/update_failed": {}}\n')
        self.tree.write("packaging/h7up/tests/test_cli.py", 'self.assertIn("h7/update_failed", err)\n')
        self.tree.write("packaging/h7pkg/test_oldest.py", 'X = "h7/pkg_failed"\n')
        self.tree.write("packaging/h7up/cli.py", '"""Fails with "h7/update_failed"."""\n# or "h7/update_io"\nx = codes.Codes.FAILED\n')
        self.assertEqual(self.tree.run("--py"), (0, []))


class DocsTest(unittest.TestCase):
    def setUp(self) -> None:
        self.tree = Tree()
        self.addCleanup(self.tree.close)

    def test_an_unknown_code_in_the_docs_is_caught(self) -> None:
        self.tree.write("docs/plugins/errors.md", "It fails with `h7/git_falied`.\n")
        self.tree.write("devtools/docs/types/Core.d.luau", "-- h7/nope_never\n")
        status, hits = self.tree.run("--docs")
        self.assertEqual(status, 1)
        self.assertEqual([h.split(": ", 1)[1] for h in hits], [
            "h7/git_falied is not a registered, renamed or retired code",
            "h7/nope_never is not a registered, renamed or retired code",
        ])

    def test_registered_renamed_retired_and_other_text_pass(self) -> None:
        self.tree.write(
            "docs/a.md",
            "h7/git_failed, h7/tui_unbound and h7/theme_incomplete.\n"
            "@h7/client, ~/.h7/env.toml, https://github.com/hkfe/h7/pull/1, h7/wire/v1, the h7/net_ codes.\n",
        )
        self.tree.write("docs/archive/old.md", "h7/long_gone\n")
        self.tree.write("docs/superpowers/plans/p.md", "h7/planned_code\n")
        self.assertEqual(self.tree.run("--docs"), (0, []))


class TreeTest(unittest.TestCase):
    """The lint on this repo, as CI runs it."""

    def test_ts_py_and_docs_pass_on_the_tree(self) -> None:
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            status = codes.main(["--ts", "--py", "--docs"])
        self.assertEqual(status, 0, out.getvalue())


if __name__ == "__main__":
    unittest.main()
