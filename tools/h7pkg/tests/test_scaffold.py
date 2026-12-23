"""Plugin authoring commands, using a temporary project and H7 home."""

from __future__ import annotations

import io
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path

from h7pkg import cli


class ScaffoldTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.home = self.root / "home"
        self.env = {"H7_HOME": str(self.home)}
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(self.root)

    def ok(self, *args):
        code, lines = cli.run(list(args), self.env)
        self.assertEqual(code, 0, lines)

    def fails(self, *args):
        code, lines = cli.run(list(args), self.env)
        self.assertEqual(code, 1, lines)
        return "\n".join(lines)

    def test_bad_arguments(self):
        for args in (["new"], ["new", "a", "b"], ["test", "a", "b"], ["types", "a", "b"],
                     ["new", "a", "--template", "ui"], ["new", "a", "--fix"],
                     # Options of new only: test, types and check take paths.
                     ["types", "--dir", "elsewhere"], ["test", "--with", "ui"],
                     ["check", "--dir", "x"], ["check", "--with", "ui"], ["test", "--fix"]):
            with self.subTest(args=args), redirect_stderr(io.StringIO()):
                self.assertEqual(cli.run(args, self.env)[0], 2)
        self.assertEqual(list(self.root.iterdir()), [])

    def test_types_copies_and_refreshes_definitions(self):
        source = self.home / "types/h7.d.luau"
        source.parent.mkdir(parents=True)
        source.write_bytes(b"-- first\r\n")
        self.ok("types")
        target = Path(".h7-types/h7.d.luau")
        self.assertEqual(target.read_bytes(), source.read_bytes())
        source.write_bytes(b"-- updated\n")
        self.ok("types", ".")
        self.assertEqual(target.read_bytes(), source.read_bytes())
        self.ok("types", "my plugin")
        self.assertEqual((Path("my plugin") / target).read_bytes(), source.read_bytes())

    def test_types_explains_how_to_get_missing_definitions(self):
        self.assertIn("start H7 once; the server installs it", self.fails("types"))
        self.assertFalse(Path(".h7-types").exists())

    def test_missing_server(self):
        self.assertIn("H7_SERVER", self.fails("test"))
        self.assertIn("H7_SERVER", self.fails("check"))

    def test_check_passes_every_path_to_the_server(self):
        self.env["H7_SERVER"] = sys.executable
        Path("plugin-check").write_text(
            "import sys\n"
            "print(sys.argv[1:], flush=True)\n"
            "sys.exit(0 if sys.argv[1:] == ['.'] else 1)\n",
            encoding="utf-8",
        )
        self.assertEqual(cli.run(["check"], self.env), (0, ["['.']"]))
        dash = os.path.join(".", "-x")
        self.assertEqual(
            cli.run(["check", "a", "b c", "--", "-x"], self.env),
            (1, [repr(["a", "b c", dash])]),
        )
        with redirect_stderr(io.StringIO()):
            self.assertEqual(cli.run(["check", "--editor", "vscode"], self.env)[0], 2)

    def test_check_fix_and_new_run_the_server_with_their_options(self):
        # With Python as H7_SERVER, `plugin` names the script it runs.
        self.env["H7_SERVER"] = sys.executable
        Path("plugin").write_text("import sys\nprint(sys.argv[1:], flush=True)\n", encoding="utf-8")
        self.assertEqual(cli.run(["check", "--fix", "a"], self.env), (0, [repr(["check", "--fix", "a"])]))
        self.assertEqual(cli.run(["new", "demo"], self.env), (0, [repr(["new", "demo"])]))
        self.assertEqual(
            cli.run(["new", "demo", "--with", "ui,tools", "--dir", "my plugins"], self.env),
            (0, [repr(["new", "demo", "--with", "ui,tools", "--dir", "my plugins"])]),
        )
        self.assertIn("H7_SERVER", cli.run(["new", "demo"], {"H7_HOME": str(self.home)})[1][0])

    def test_migrate_passes_one_path_to_the_server(self):
        self.assertIn("H7_SERVER", self.fails("migrate"))
        self.env["H7_SERVER"] = sys.executable
        Path("plugin-migrate").write_text(
            "import sys\n"
            "print(sys.argv[1:], flush=True)\n"
            "sys.exit(0 if sys.argv[1:] == ['.'] else 1)\n",
            encoding="utf-8",
        )
        self.assertEqual(cli.run(["migrate"], self.env), (0, ["['.']"]))
        self.assertEqual(cli.run(["migrate", "my plugin"], self.env), (1, ["['my plugin']"]))
        self.assertEqual(cli.run(["migrate", "a", "b"], self.env)[0], 2)

    def test_runner_passes_path_output_and_exit_code_through(self):
        # With Python as H7_SERVER, its first argument names the script to run.
        self.env["H7_SERVER"] = sys.executable
        Path("plugin-test").write_text(
            "import sys\n"
            "print(sys.argv[1:], flush=True)\n"
            "print('details', file=sys.stderr)\n"
            "sys.exit(0 if sys.argv[1:] == ['.'] else 17)\n",
            encoding="utf-8",
        )
        self.assertEqual(cli.run(["test"], self.env), (0, ["['.']", "details"]))
        self.assertEqual(cli.run(["test", "my plugin"], self.env), (17, ["['my plugin']", "details"]))

    def test_runner_passes_update_and_a_pattern(self):
        self.env["H7_SERVER"] = sys.executable
        Path("plugin-test").write_text(
            "import sys\nprint(sys.argv[1:], flush=True)\n",
            encoding="utf-8",
        )
        self.assertEqual(
            cli.run(["test", "--update", "-k", "top bar"], self.env),
            (0, [repr([".", "--update", "-k", "top bar"])]),
        )
        self.assertEqual(cli.run(["test", "p", "-k", "x"], self.env), (0, [repr(["p", "-k", "x"])]))
        with redirect_stderr(io.StringIO()):
            self.assertEqual(cli.run(["check", "--update"], self.env)[0], 2)
            self.assertEqual(cli.run(["types", "-k", "x"], self.env)[0], 2)
