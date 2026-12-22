"""The plugin docs' examples (devtools/docs/examples.py): which blocks are
taken, the files written, and how they are checked. Python 3.9, standard
library only; the toolchain test needs 3.11 (tomllib)."""

import shutil
import sys
import tempfile
import unittest
from pathlib import Path

DOCS = Path(__file__).resolve().parents[1]
ROOT = DOCS.parents[1]
sys.path.insert(0, str(DOCS))

import examples  # noqa: E402

PAGE = """---
title: X
---

Some text.

```luau
local UI = h7:GetService("UI")
```

A fragment:

```lua
UI:Toast(nil, "hi")
```

```luau
--!strict
print("two")
```
"""


class ExtractTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root)
        guide = self.root / "docs" / "plugins" / "guide"
        guide.mkdir(parents=True)
        (guide / "x.md").write_text(PAGE, encoding="utf-8")

    def test_only_luau_blocks_are_taken_with_their_line(self):
        found = examples.find(self.root)
        self.assertEqual([(e.source, e.line) for e in found], [("docs/plugins/guide/x.md", 8), ("docs/plugins/guide/x.md", 18)])
        self.assertEqual(found[0].code, 'local UI = h7:GetService("UI")\n')

    def test_files_are_strict_and_name_their_source(self):
        out = self.root / "out"
        files = examples.extract(self.root, out)
        self.assertEqual([f.name for f in files], ["x-1.luau", "x-2.luau"])
        first = files[0].read_text(encoding="utf-8").splitlines()
        self.assertEqual(first[0], "--!strict")
        self.assertEqual(first[1], "-- docs/plugins/guide/x.md:8")
        # A block that already says --!strict does not say it twice.
        self.assertEqual(files[1].read_text(encoding="utf-8").count("--!strict"), 1)

    def test_extract_empties_the_folder(self):
        out = self.root / "out"
        out.mkdir()
        (out / "stale.luau").write_text("x", encoding="utf-8")
        examples.extract(self.root, out)
        self.assertFalse((out / "stale.luau").exists())


class CommandTest(unittest.TestCase):
    def test_without_the_bundle_the_examples_are_parsed(self):
        tools = Path("t")
        cmd = examples.command(tools, None, [Path("a.luau")])
        self.assertEqual(cmd, [str(tools / examples.exe("luau-compile")), "--null", "a.luau"])

    def test_with_the_bundle_they_are_type_checked(self):
        tools = Path("t")
        bundle = (Path("h7.d.luau"), Path("h7-test.d.luau"))
        cmd = examples.command(tools, bundle, [Path("a.luau")])
        self.assertEqual(
            cmd,
            [
                str(tools / examples.exe("luau-lsp")),
                "analyze",
                "--platform=standard",
                "--definitions=@h7=h7.d.luau",
                "--definitions=@h7test=h7-test.d.luau",
                "a.luau",
            ],
        )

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


class RepoTest(unittest.TestCase):
    def test_the_code_guides_have_examples(self):
        sources = {e.source for e in examples.find(ROOT)}
        for slug in ["first-plugin", "reactive-ui", "testing"]:
            self.assertIn(f"docs/plugins/guide/{slug}.md", sources)

    @unittest.skipIf(sys.version_info < (3, 11), "tomllib")
    def test_the_tools_are_pinned_for_linux(self):
        pins = examples.pins(ROOT, "linux-x86_64")
        self.assertEqual(set(pins), {"luau-analyze", "luau-lsp"})
        for url, sha in pins.values():
            self.assertTrue(url.startswith("https://github.com/"), url)
            self.assertRegex(sha, r"^[0-9a-f]{64}$")


if __name__ == "__main__":
    unittest.main()
