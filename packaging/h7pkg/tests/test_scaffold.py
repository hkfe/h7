"""Plugin authoring commands, using a temporary project and H7 home."""

from __future__ import annotations

import io
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path

from h7pkg import cli, codes, core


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
        self.assertEqual(code, codes.exit_status(core.Codes.FAILED), lines)
        return "\n".join(lines)

    def test_bad_arguments(self):
        for args in (["new"], ["new", "a", "b"], ["types", "a", "b"],
                     ["new", "a", "--template", "ui"], ["new", "a", "--fix"],
                     # Options of new only: types and check take paths.
                     ["types", "--dir", "elsewhere"], ["check", "--dir", "x"],
                     ["check", "--with", "ui"],
                     # The Luau tool stages and new's templates are not in 0.6.
                     ["check", "--fix"], ["check", "--no-fetch"], ["new", "a", "--with", "ui"]):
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
        self.assertIn("H7_SERVER", self.fails("check"))
        self.assertIn("H7_SERVER", self.fails("new", "demo"))
        self.assertIn("H7_SERVER", self.fails("test"))

    def test_check_passes_every_path_to_the_server(self):
        # With Python as H7_SERVER, `plugin` names the script it runs.
        self.env["H7_SERVER"] = sys.executable
        Path("plugin").write_text(
            "import sys\n"
            "print(sys.argv[1:], flush=True)\n"
            "sys.exit(0 if sys.argv[1:] == ['check', '.'] else 1)\n",
            encoding="utf-8",
        )
        self.assertEqual(cli.run(["check"], self.env), (0, [repr(["check", "."])]))
        dash = os.path.join(".", "-x")
        self.assertEqual(
            cli.run(["check", "a", "b c", "--", "-x"], self.env),
            (1, [repr(["check", "a", "b c", dash])]),
        )
        with redirect_stderr(io.StringIO()):
            self.assertEqual(cli.run(["check", "--editor", "vscode"], self.env)[0], 2)

    def test_new_runs_the_server_with_its_folder(self):
        self.env["H7_SERVER"] = sys.executable
        Path("plugin").write_text("import sys\nprint(sys.argv[1:], flush=True)\n", encoding="utf-8")
        self.assertEqual(cli.run(["new", "demo"], self.env), (0, [repr(["new", "demo"])]))
        self.assertEqual(
            cli.run(["new", "demo", "--dir", "my plugins"], self.env),
            (0, [repr(["new", "demo", "--dir", "my plugins"])]),
        )

    def test_test_runs_the_server_on_one_folder(self):
        self.env["H7_SERVER"] = sys.executable
        Path("plugin").write_text(
            "import sys\n"
            "print(sys.argv[1:], flush=True)\n"
            "sys.exit(1 if 'failing' in sys.argv else 0)\n",
            encoding="utf-8",
        )
        self.assertEqual(cli.run(["test"], self.env), (0, [repr(["test", "."])]))
        self.assertEqual(
            cli.run(["test", "my plugin", "-k", "usage >"], self.env),
            (0, [repr(["test", "my plugin", "-k", "usage >"])]),
        )
        # The server's exit code is the command's: a failing case fails it.
        self.assertEqual(cli.run(["test", "failing"], self.env), (1, [repr(["test", "failing"])]))

    def test_test_refuses_what_h7_0_6_has_not(self):
        self.env["H7_SERVER"] = sys.executable
        for args in (["test", "a", "b"], ["test", "--dir", "x"], ["test", "--update"]):
            with self.subTest(args=args), redirect_stderr(io.StringIO()):
                self.assertEqual(cli.run(args, self.env)[0], 2)

    def test_commands_h7_0_6_lacks_say_so(self):
        self.env["H7_SERVER"] = sys.executable
        for args in (["migrate"], ["reset-defaults"]):
            with self.subTest(args=args):
                code, lines = cli.run(args, self.env)
                # A command 0.6 lacks is wrong words: it exits 2.
                self.assertEqual(code, 2, lines)
                self.assertIn("not in H7 0.6", lines[0])
                self.assertTrue(lines[0].endswith(core.Codes.NOT_IN_06), lines)
