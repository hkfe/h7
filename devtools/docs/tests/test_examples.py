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
        types = root / "server" / "h7-api" / "types"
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
