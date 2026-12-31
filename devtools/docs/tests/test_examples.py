"""The plugin docs' examples (devtools/docs/examples.py): which blocks are
taken, the files written, and how they are checked. Python 3.9, standard
library only; the toolchain test needs 3.11 (tomllib)."""

import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

DOCS = Path(__file__).resolve().parents[1]
ROOT = DOCS.parents[1]
sys.path.insert(0, str(DOCS))

import examples  # noqa: E402

PAGE = """---
title: X
---

Some text.

```luau
--!strict
local UI = h7:GetService("UI")
```

Real Lua, skipped:

```lua
vim.opt.number = true
```

```luau
--!strict
print("two")
```

```luau-fragment
UI:Toast(nil, "hi")
```

```luau
--!strict
-- tests/x.spec.luau
local F = require("../src/format")
expect(F.duration(1)):toBe("0:01")
```
"""


class ExtractTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.guide = self.root / "docs" / "plugins" / "guide"
        self.guide.mkdir(parents=True)
        (self.guide / "x.md").write_text(PAGE, encoding="utf-8")

    def test_luau_blocks_and_fragments_are_taken_with_their_line(self):
        found = examples.find(self.root)
        self.assertEqual(
            [(e.line, e.kind, e.spec) for e in found],
            [(8, "luau", False), (19, "luau", False), (24, "luau-fragment", False), (28, "luau", True)],
        )
        self.assertEqual(found[0].code, '--!strict\nlocal UI = h7:GetService("UI")\n')

    def test_a_fence_with_more_after_the_language_still_opens(self):
        (self.guide / "x.md").write_text(
            "```luau title\n--!strict\na()\n```\n\n```text x\nb\n```\n\n```luau\n--!strict\nc()\n```\n", encoding="utf-8"
        )
        self.assertEqual([e.code for e in examples.find(self.root)], ["--!strict\na()\n", "--!strict\nc()\n"])

    def test_the_reference_pages_are_not_examples(self):
        # apigen's pages show declarations (`Id: string`) that do not parse.
        api = self.root / "docs" / "plugins" / "api"
        shutil.copytree(Path(__file__).resolve().parent / "fixtures" / "apigen-api", api)
        self.assertEqual({e.source for e in examples.find(self.root)}, {"docs/plugins/guide/x.md"})

    def test_an_unclosed_fence_fails(self):
        (self.guide / "x.md").write_text("```luau\na()\n", encoding="utf-8")
        with self.assertRaisesRegex(examples.ExamplesError, r"x\.md:1: .*never closed"):
            examples.find(self.root)

    def test_a_whole_file_without_strict_on_line_1_fails(self):
        # `h7 plugin check` refuses such a file, so an author who copies the
        # block would fail their first check.
        for code in ['local UI = h7:GetService("UI")\n', "-- tests/x.spec.luau\n--!strict\nx()\n", "\n--!strict\nx()\n"]:
            (self.guide / "x.md").write_text(f"text\n\n```luau\n{code}```\n", encoding="utf-8")
            with self.assertRaisesRegex(examples.ExamplesError, r"x\.md:4: .*first line must be --!strict"):
                examples.find(self.root)

    def test_a_fragment_needs_no_strict(self):
        (self.guide / "x.md").write_text("```luau-fragment\nx()\n```\n", encoding="utf-8")
        self.assertEqual([e.code for e in examples.find(self.root)], ["x()\n"])

    def test_the_spec_marker_is_on_line_2(self):
        self.assertTrue(examples.Example("p.md", 1, "--!strict\n-- tests/a.spec.luau\nx()\n").spec)
        self.assertFalse(examples.Example("p.md", 1, "--!strict\nx()\n-- tests/a.spec.luau\n").spec)
        self.assertFalse(examples.Example("p.md", 1, "--!strict\n").spec)
        self.assertFalse(examples.Example("p.md", 1, "--!strict\n-- tests/a.spec.luau\n", "luau-fragment").spec)

    def test_files_are_strict_and_name_their_source(self):
        out = self.root / "out"
        written = examples.extract(self.root, out)
        self.assertEqual(
            [w.path.relative_to(out).as_posix() for w in written],
            ["x-1.luau", "x-2.luau", "fragments/x-3.luau", "tests/x-4.luau"],
        )
        first = written[0].path.read_text(encoding="utf-8").splitlines()
        self.assertEqual(first[0], "--!strict")
        self.assertEqual(first[1], "-- docs/plugins/guide/x.md:8")
        self.assertEqual(first[2], 'local UI = h7:GetService("UI")')
        # The block's own --!strict, said once.
        for w in written:
            if w.example.kind == "luau":
                self.assertEqual(w.path.read_text(encoding="utf-8").count("--!strict"), 1, w.path)
        spec = written[3].path.read_text(encoding="utf-8").splitlines()
        self.assertEqual(spec[:3], ["--!strict", "-- docs/plugins/guide/x.md:28", "-- tests/x.spec.luau"])

    def test_a_fragment_is_wrapped_in_a_function(self):
        written = examples.extract(self.root, self.root / "out")
        text = written[2].path.read_text(encoding="utf-8")
        self.assertEqual(
            text,
            '-- docs/plugins/guide/x.md:24, a fragment: parsed inside a function\nreturn function(...)\nUI:Toast(nil, "hi")\nend\n',
        )

    def test_a_relative_require_gets_a_stand_in_module(self):
        out = self.root / "out"
        examples.extract(self.root, out)
        self.assertEqual((out / "src" / "format.luau").read_text(encoding="utf-8"), "return {} :: any\n")

    def test_extract_empties_the_folder(self):
        out = self.root / "out"
        out.mkdir()
        (out / "stale.luau").write_text("x", encoding="utf-8")
        examples.extract(self.root, out)
        self.assertFalse((out / "stale.luau").exists())


PLUGIN_PAGE = """A plugin.

```toml
# plugin.toml
schema = 4
name = "tally"
version = "0.2.0"
description = "Counts"

[commands.tally]
description = "Adds one"

[keys.jump]
description = "Jumps"
```

```luau
--!strict
-- src/init.luau
local Input = h7:GetService("Input")
```

```luau
--!strict
-- tests/tally.spec.luau
expect(1):toBe(1)
```
"""


class PluginPageTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.guide = self.root / "docs" / "plugins" / "guide"
        self.guide.mkdir(parents=True)
        (self.guide / "tally.md").write_text(PLUGIN_PAGE, encoding="utf-8")
        (self.guide / "x.md").write_text(PAGE, encoding="utf-8")

    def test_a_page_with_a_manifest_block_builds_a_plugin(self):
        [plugin] = examples.plugins(self.root)
        self.assertEqual(plugin.source, "docs/plugins/guide/tally.md")
        self.assertTrue(plugin.manifest.startswith("# plugin.toml\nschema = 4\n"))
        self.assertEqual(sorted(plugin.files), ["src/init.luau", "tests/tally.spec.luau"])
        self.assertEqual(plugin.files["src/init.luau"], '--!strict\n-- src/init.luau\nlocal Input = h7:GetService("Input")\n')
        # Its blocks are plugin API 3; the other page's are not.
        by_page = {(e.source, e.plugin) for e in examples.find(self.root)}
        self.assertEqual(by_page, {("docs/plugins/guide/tally.md", True), ("docs/plugins/guide/x.md", False)})

    def test_a_plugin_pages_luau_block_names_its_file(self):
        (self.guide / "tally.md").write_text(PLUGIN_PAGE.replace("-- src/init.luau\n", ""), encoding="utf-8")
        with self.assertRaisesRegex(examples.ExamplesError, r"tally\.md:\d+: .*names its file on line 2"):
            examples.plugins(self.root)

    def test_a_file_named_twice_fails(self):
        (self.guide / "tally.md").write_text(PLUGIN_PAGE.replace("tests/tally.spec.luau", "src/init.luau"), encoding="utf-8")
        with self.assertRaisesRegex(examples.ExamplesError, r"src/init\.luau is on this page twice"):
            examples.plugins(self.root)

    @unittest.skipIf(sys.version_info < (3, 11), "needs tomllib")
    def test_the_folder_has_what_plugin_check_asks_for(self):
        out = self.root / "out"
        [folder] = examples.write_plugins(self.root, out)
        self.assertEqual(folder, out / "tally")
        files = sorted(p.relative_to(folder).as_posix() for p in folder.rglob("*") if p.is_file())
        self.assertEqual(files, ["CHANGELOG.md", "README.md", "plugin.toml", "src/init.luau", "tests/tally.spec.luau"])
        readme = (folder / "README.md").read_text(encoding="utf-8")
        self.assertIn("- `/tally`\n", readme)
        self.assertIn("- `jump`\n", readme)
        self.assertIn("## 0.2.0\n", (folder / "CHANGELOG.md").read_text(encoding="utf-8"))

    @unittest.skipIf(sys.version_info < (3, 11), "needs tomllib")
    def test_a_ui_plugin_gets_a_screenshot_and_its_manifests_name(self):
        page = PLUGIN_PAGE.replace('description = "Counts"\n', 'description = "Counts"\n\n[services]\nui = "^3.0"\n')
        (self.guide / "tally.md").unlink()
        (self.guide / "counter.md").write_text(page, encoding="utf-8")
        out = self.root / "out"
        [folder] = examples.write_plugins(self.root, out)
        self.assertEqual(folder, out / "tally")
        png = (folder / "assets" / "screenshot.png").read_bytes()
        self.assertTrue(png.startswith(b"\x89PNG\r\n\x1a\n"))


class Api3BundleTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        self.runtime = self.root / examples.RUNTIME_TYPES
        self.services = self.root / examples.SERVICE_TYPES
        self.runtime.mkdir(parents=True)
        self.services.mkdir(parents=True)

    def write(self, folder, name, text):
        (folder / name).write_text(text, encoding="utf-8")

    def test_runtime_types_wrap_the_generated_ones(self):
        self.write(self.runtime, "Core.d.luau", "-- core\n")
        self.write(self.runtime, "Global.d.luau", "-- global\n")
        self.write(self.runtime, "Net.d.luau", "-- runtime net\n")
        self.write(self.services, "Git.d.luau", "declare extern type Git with\nend\n")
        net = "export type NetReply = {}\n\ndeclare extern type Net with\n\tfunction Request(self): ()\nend\n"
        self.write(self.services, "Net.d.luau", net)
        text = examples.api3_bundle(self.root)
        self.assertEqual(
            text,
            "\n".join(
                [
                    "-- core\n",
                    # The generated types stay; the runtime's Net replaces its declaration.
                    "declare extern type Git with\nend\n",
                    "export type NetReply = {}\n\n",
                    "-- runtime net\n",
                    "-- global\n",
                ]
            ),
        )

    def test_none_without_the_runtime_types(self):
        self.assertIsNone(examples.api3_bundle(self.root))

    def test_the_repo_bundle_declares_each_type_once(self):
        # luau-lsp refuses a definitions file that declares a type twice.
        import re

        text = examples.api3_bundle(ROOT)
        self.assertIsNotNone(text)
        names = re.findall(r"^(?:export type|declare extern type) (\w+)", text, re.M)
        twice = sorted({n for n in names if names.count(n) > 1})
        self.assertEqual(twice, [])
        self.assertIn("ErrorClass", names)


class CommandTest(unittest.TestCase):
    def setUp(self):
        self.tools = Path("t")
        self.compile = str(self.tools / examples.exe("luau-compile"))
        self.lsp = str(self.tools / examples.exe("luau-lsp"))
        self.written = [
            examples.Written(Path("a.luau"), examples.Example("p.md", 1, "x()\n")),
            examples.Written(Path("f.luau"), examples.Example("p.md", 5, "y()\n", "luau-fragment")),
            examples.Written(Path("s.luau"), examples.Example("p.md", 9, "--!strict\n-- tests/s.spec.luau\nz()\n")),
        ]

    def test_without_the_bundle_every_example_is_parsed(self):
        cmds = examples.commands(self.tools, None, self.written)
        self.assertEqual(cmds, [[self.compile, "--null", "a.luau", "f.luau", "s.luau"]])

    def test_with_the_bundle_they_are_parsed_then_type_checked(self):
        bundle = (Path("h7.d.luau"), Path("h7-test.d.luau"))
        cmds = examples.commands(self.tools, bundle, self.written)
        self.assertEqual(
            cmds,
            [
                # 0.748 parses everything first, fragments included.
                [self.compile, "--null", "a.luau", "f.luau", "s.luau"],
                # Plugin code gets no test globals.
                [self.lsp, "analyze", "--platform=standard", "--definitions=@h7=h7.d.luau", "a.luau"],
                [
                    self.lsp,
                    "analyze",
                    "--platform=standard",
                    "--definitions=@h7=h7.d.luau",
                    "--definitions=@h7test=h7-test.d.luau",
                    "s.luau",
                ],
            ],
        )

    def test_a_plugin_pages_code_is_checked_against_api_3_and_its_specs_parsed(self):
        written = [
            examples.Written(Path("a.luau"), examples.Example("p.md", 1, "x()\n")),
            examples.Written(Path("p.luau"), examples.Example("q.md", 1, "--!strict\n-- src/init.luau\n", plugin=True)),
            examples.Written(Path("ps.luau"), examples.Example("q.md", 5, "--!strict\n-- tests/q.spec.luau\n", plugin=True)),
        ]
        bundle = (Path("h7.d.luau"), Path("h7-test.d.luau"))
        cmds = examples.commands(self.tools, bundle, written, Path("h7-api3.d.luau"))
        self.assertEqual(
            cmds,
            [
                [self.compile, "--null", "a.luau", "p.luau", "ps.luau"],
                [self.lsp, "analyze", "--platform=standard", "--definitions=@h7=h7.d.luau", "a.luau"],
                [self.lsp, "analyze", "--platform=standard", "--definitions=@h7=h7-api3.d.luau", "p.luau"],
            ],
        )

    def test_a_failing_command_does_not_skip_the_rest(self):
        cmds = [["parse"], ["code"], ["specs"]]
        seen = []

        def fake_run(cmd, _cwd):
            seen.append(cmd)
            return cmd != ["code"], ""

        with mock.patch.object(examples, "selftest", return_value=[]), mock.patch.object(
            examples, "extract", return_value=self.written
        ), mock.patch.object(examples, "bundle", return_value=None), mock.patch.object(
            examples, "commands", return_value=cmds
        ), mock.patch.object(examples, "run", side_effect=fake_run):
            self.assertEqual(examples.check(Path("."), self.tools), 1)
        self.assertEqual(seen, cmds)

    def test_no_examples_fails_the_check(self):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        with mock.patch.object(examples, "selftest", return_value=[]):
            self.assertEqual(examples.check(root, self.tools), 1)

    def test_a_definitions_file_that_fails_to_load_fails_the_check(self):
        # luau-lsp exits 0 when it cannot read a definitions file.
        self.assertFalse(examples.passed(0, "[ERROR] Failed to read definitions file h7.d.luau."))
        self.assertFalse(examples.passed(1, ""))
        self.assertTrue(examples.passed(0, "[INFO] Loading definitions file: @h7 - h7.d.luau"))

    def test_the_bundle_is_used_once_it_exists(self):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        self.assertIsNone(examples.bundle(root))
        types = root / "devtools" / "docs" / "types"
        types.mkdir(parents=True)
        (types / "h7.d.luau").write_text("", encoding="utf-8")
        (types / "h7-test.d.luau").write_text("", encoding="utf-8")
        self.assertEqual(examples.bundle(root), (types / "h7.d.luau", types / "h7-test.d.luau"))


# CI runs the real tools through `check`; set H7_LUAU_TOOLS to a folder
# that `examples.py fetch` filled to run them here too.
TOOLS = os.environ.get("H7_LUAU_TOOLS")


@unittest.skipUnless(TOOLS, "H7_LUAU_TOOLS is not set")
class ToolsTest(unittest.TestCase):
    def test_the_stand_in_self_test_passes(self):
        self.assertEqual(examples.selftest(Path(TOOLS)), [])

    def test_the_repo_examples_pass(self):
        self.assertEqual(examples.check(ROOT, Path(TOOLS)), 0)


class RepoTest(unittest.TestCase):
    def test_the_first_plugin_guide_builds_a_plugin_api_3_plugin(self):
        [plugin] = [p for p in examples.plugins(ROOT) if p.source == "docs/plugins/guide/first-plugin.md"]
        self.assertIn("schema = 4\n", plugin.manifest)
        self.assertEqual(sorted(plugin.files), ["src/init.luau", "tests/tally.spec.luau"])

    def test_the_code_guides_have_examples(self):
        sources = {e.source for e in examples.find(ROOT)}
        for slug in ["first-plugin", "reactive-ui", "testing"]:
            self.assertIn(f"docs/plugins/guide/{slug}.md", sources)

    def test_luau_in_the_guides_is_never_tagged_lua(self):
        # ```lua is only for real Lua (the Neovim config in editors.md).
        for path in sorted((ROOT / "docs" / "plugins" / "guide").glob("*.md")):
            lines = path.read_text(encoding="utf-8").splitlines()
            lua = [i + 1 for i, line in enumerate(lines) if line.strip() == "```lua"]
            self.assertEqual(bool(lua), path.name == "editors.md", path.name)

    def test_every_whole_file_in_the_guides_starts_with_strict(self):
        files = [e for e in examples.find(ROOT) if e.kind == "luau"]
        self.assertTrue(files)
        for e in files:
            self.assertTrue(e.code.startswith("--!strict\n"), f"{e.source}:{e.line}")

    def test_the_specs_are_marked(self):
        specs = [e.source for e in examples.find(ROOT) if e.spec]
        self.assertEqual(
            specs,
            ["docs/plugins/guide/first-plugin.md", "docs/plugins/guide/testing.md", "docs/plugins/guide/testing.md"],
        )

    @unittest.skipIf(sys.version_info < (3, 11), "tomllib")
    def test_the_tools_are_pinned_for_linux(self):
        pins = examples.pins(ROOT, "linux-x86_64")
        self.assertEqual(set(pins), {"luau-analyze", "luau-lsp"})
        for url, sha in pins.values():
            self.assertTrue(url.startswith("https://github.com/"), url)
            self.assertRegex(sha, r"^[0-9a-f]{64}$")

    @unittest.skipIf(sys.version_info < (3, 11), "tomllib")
    def test_fetch_defaults_to_a_pinned_build_for_this_machine(self):
        self.assertEqual(set(examples.pins(ROOT, examples.host_platform())), {"luau-analyze", "luau-lsp"})

    def test_host_platform_names_the_os_and_arch(self):
        with mock.patch.object(examples.host, "system", return_value="Windows"), mock.patch.object(examples.host, "machine", return_value="AMD64"):
            self.assertEqual(examples.host_platform(), "windows-x86_64")
        with mock.patch.object(examples.host, "system", return_value="Darwin"), mock.patch.object(examples.host, "machine", return_value="arm64"):
            self.assertEqual(examples.host_platform(), "macos-aarch64")
        with mock.patch.object(examples.host, "system", return_value="Linux"), mock.patch.object(examples.host, "machine", return_value="x86_64"):
            self.assertEqual(examples.host_platform(), "linux-x86_64")


if __name__ == "__main__":
    unittest.main()
