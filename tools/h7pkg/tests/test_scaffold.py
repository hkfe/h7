"""Plugin authoring commands, using a temporary project and H7 home."""

from __future__ import annotations

import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr
from pathlib import Path

from h7pkg import cli

try:
    import tomllib
except ImportError:  # Python 3.9 and 3.10
    tomllib = None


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

    def test_templates(self):
        parent = self.root / "my plugins"
        for template, features in {
            "minimal": ["ctx.notify("],
            "ui": ["ctx.list("],
            "hook": ["h7.approvals.on_request(", "return nil", 'h7.on("tool_call",'],
        }.items():
            with self.subTest(template=template):
                name = f"my-{template}2"
                self.ok("new", name, "--template", template, "--dir", str(parent), "--editor", "vscode")
                folder = parent / name
                files = {
                    p.relative_to(folder).as_posix(): p.read_text(encoding="utf-8")
                    for p in folder.rglob("*") if p.is_file()
                }
                self.assertEqual(set(files), {
                    "plugin.toml", "init.luau", "tests/init.spec.luau", ".luaurc",
                    ".gitignore", "README.md", "CHANGELOG.md", ".vscode/settings.json",
                })
                if tomllib is not None:
                    manifest = tomllib.loads(files["plugin.toml"])
                    self.assertEqual(manifest["schema"], 2)
                    self.assertEqual(manifest["name"], name)
                    self.assertEqual(manifest["version"], "0.1.0")
                    self.assertTrue(manifest["description"])
                    self.assertEqual(manifest["h7"]["api"], "^1.0")
                    self.assertIn(name, manifest["commands"])
                    self.assertFalse(manifest.get("permissions"))
                init = files["init.luau"]
                self.assertTrue(init.startswith("--!strict\n"))
                self.assertIn(f'h7.command("{name}",', init)
                for feature in features:
                    self.assertIn(feature, init)
                spec = files["tests/init.spec.luau"]
                self.assertIn("h7test.describe(", spec)
                self.assertIn("h7test.it(", spec)
                self.assertIn(f'h7test.command("{name}", "")', spec)
                self.assertIn("h7test.expect(", spec)
                self.assertIn(":to_equal(", spec)
                self.assertIn("h7test", json.loads(files[".luaurc"])["globals"])
                settings = json.loads(files[".vscode/settings.json"])
                self.assertEqual(settings["luau-lsp.types.definitionFiles"]["h7"], ".h7-types/h7.d.luau")
                self.assertIn(".h7-types/", files[".gitignore"].splitlines())
                self.assertIn(name, files["README.md"])
                self.assertIn("## 0.1.0", files["CHANGELOG.md"])
        self.assertFalse(self.home.exists())

    def test_default_is_minimal_in_cwd_without_editor_settings(self):
        self.ok("new", "a")
        self.assertIn("ctx.notify(", Path("a/init.luau").read_text(encoding="utf-8"))
        self.assertFalse(Path("a/.vscode").exists())

    def test_only_empty_folders_are_reused(self):
        name = "a" * 40
        folder = Path(name)
        folder.mkdir()
        self.ok("new", name)
        (folder / "init.luau").write_text("-- mine")
        self.assertIn("not empty", self.fails("new", name, "--force"))
        self.assertEqual((folder / "init.luau").read_text(), "-- mine")

    def test_bad_and_reserved_names_are_refused_before_creating_anything(self):
        for name in ("", "Hello", "1a", "a_b", "a.b", "a/b", "..", "a\n", "a" * 41, "café"):
            with self.subTest(name=name):
                self.assertIn("invalid plugin name", self.fails("new", name))
        for name in ("allowed", "disabled", "dev", "h7", "core", "plugins", "registry",
                     "settings", "lock", "builtin", "channel", "manager-core", "claude"):
            with self.subTest(name=name):
                self.assertIn("reserved", self.fails("new", name))
        self.assertEqual(list(self.root.iterdir()), [])

    def test_bad_arguments(self):
        for args in (["new"], ["new", "a", "b"], ["test", "a", "b"], ["types", "a", "b"],
                     ["new", "a", "--template", "http"], ["new", "a", "--editor", "unknown"],
                     # Options of new only: test and types take a path.
                     ["types", "--dir", "elsewhere"], ["test", "--editor", "vscode"],
                     ["types", "--template", "ui"]):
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
