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

    def test_commands_h7_0_6_lacks_say_so(self):
        self.env["H7_SERVER"] = sys.executable
        for args in (["test"], ["test", "p", "--update"], ["migrate"], ["reset-defaults"]):
            with self.subTest(args=args):
                code, lines = cli.run(args, self.env)
                self.assertEqual(code, 1, lines)
                self.assertIn("not in H7 0.6", lines[0])
