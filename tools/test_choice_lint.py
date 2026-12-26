"""tools/choice_lint.py: hard-coded choice lists in client code are flagged.

Each test writes a small repo tree in a temp dir and runs the `check`
command over it, asserting the exit code and the reported file:line and
category.
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import re
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "choice_lint.py"
spec = importlib.util.spec_from_file_location("choice_lint", SCRIPT)
choice_lint = importlib.util.module_from_spec(spec)
spec.loader.exec_module(choice_lint)

HIT = re.compile(r"^(\S+):(\d+): (\w+) list ")
SRC = "clients/app/src/view.ts"


class Run:
    def __init__(self, code: int, out: str, err: str):
        self.code = code
        self.out = out
        self.err = err

    @property
    def hits(self) -> set[tuple[str, int, str]]:
        found = set()
        for line in self.out.splitlines():
            m = HIT.match(line)
            if m:
                found.add((m.group(1), int(m.group(2)), m.group(3)))
        return found

    @property
    def categories(self) -> set[str]:
        return {category for _, _, category in self.hits}


def run(files: dict[str, str]) -> Run:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        for rel, text in files.items():
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = choice_lint.main(["check", "--root", str(root)])
        return Run(code, out.getvalue(), err.getvalue())


class ChoiceLintTest(unittest.TestCase):
    def test_snippets_are_flagged_by_category(self):
        table = [
            ("effort array", 'const efforts = ["low", "medium", "high"]\n', {"effort"}),
            ("effort in a Set", 'const e = new Set(["minimal", "low", "xhigh", "max"])\n', {"effort"}),
            ("effort union", 'type Effort = "low" | "medium" | "high" | "xhigh"\n', {"effort"}),
            ("model ids", 'const models = ["claude-sonnet-4", "gpt-5", "o3-mini"]\n', {"model"}),
            (
                "mode label map with bare keys",
                'const names = {\n  acceptEdits: "accept edits",\n  plan: "plan mode",\n  bypassPermissions: "bypass",\n}\n',
                {"mode"},
            ),
            ("quoted mode keys", 'const m = { "read-only": 1, "workspace-write": 2 }\n', {"mode"}),
            ("command array", 'const commands = ["/help", "/model", "/clear"]\n', {"command"}),
            ("two efforts only", 'const priority = ["low", "high"]\n', set()),
            (
                "tool kind union with plan",
                'type ToolKind = "run" | "look" | "edit" | "agent" | "plan" | "other"\n',
                set(),
            ),
            ("plain modes only", 'const m = ["default", "plan", "auto"]\n', set()),
            ("words in a line comment", '// ["low", "medium", "high"]\nconst x = 1\n', set()),
            ("words in a block comment", '/* ["acceptEdits", "dontAsk"] */\nconst x = 1\n', set()),
            ("words in a template literal", 'const t = `["low", "medium", "high"] ${["/a", "/b"]}`\n', set()),
            ("a path alone", 'const dir = ["/tmp"]\n', set()),
            ("one model id alone", 'const m = ["claude-opus-4"]\n', set()),
            ("object values are not keys", 'const x = { a: "low", b: "medium", c: "high" }\n', set()),
        ]
        for name, source, expected in table:
            with self.subTest(name):
                result = run({SRC: source})
                self.assertEqual(result.categories, expected, result.out)
                self.assertEqual(result.code, 1 if expected else 0)

    def test_hit_names_the_file_and_the_groups_first_line(self):
        result = run({SRC: 'const a = 1\nconst efforts = [\n  "low",\n  "medium",\n  "high",\n]\n'})
        self.assertEqual(result.hits, {(SRC, 2, "effort")})

    def test_escape_with_a_reason_suppresses(self):
        for name, source in [
            ("line above", '// choice-lint: allow the wire spec fixes these\nconst e = ["low", "medium", "high"]\n'),
            ("same line", 'const e = ["low", "medium", "high"] // choice-lint: allow wire spec\n'),
        ]:
            with self.subTest(name):
                result = run({SRC: source})
                self.assertEqual(result.code, 0, result.out)
                self.assertEqual(result.hits, set())

    def test_escape_without_a_reason_fails(self):
        result = run({SRC: 'const a = 1\n// choice-lint: allow\nconst e = ["low", "medium", "high"]\n'})
        self.assertEqual(result.code, 1)
        self.assertIn(f"{SRC}:2:", result.out)
        self.assertIn("needs a reason", result.out)

    def test_allow_entry_suppresses(self):
        allow = f'[[allow]]\nfile = "{SRC}"\ncategory = "mode"\nreason = "old code"\n'
        result = run({SRC: 'const m = { acceptEdits: 1, dontAsk: 2 }\n', "clients/choice-lint.toml": allow})
        self.assertEqual(result.code, 0, result.out)
        self.assertEqual(result.hits, set())

    def test_allow_entry_for_another_category_does_not_suppress(self):
        allow = f'[[allow]]\nfile = "{SRC}"\ncategory = "effort"\nreason = "old code"\n'
        result = run({SRC: 'const m = { acceptEdits: 1, dontAsk: 2 }\n', "clients/choice-lint.toml": allow})
        self.assertEqual(result.code, 1)
        self.assertEqual(result.hits, {(SRC, 1, "mode")})

    def test_stale_allow_entry_warns_and_passes(self):
        allow = '[[allow]]\nfile = "clients/app/src/gone.ts"\ncategory = "mode"\nreason = "old code"\n'
        result = run({SRC: "const x = 1\n", "clients/choice-lint.toml": allow})
        self.assertEqual(result.code, 0)
        self.assertIn("WARNING", result.err)
        self.assertIn("clients/app/src/gone.ts", result.err)

    def test_allow_entry_without_a_reason_fails(self):
        allow = f'[[allow]]\nfile = "{SRC}"\ncategory = "mode"\nreason = ""\n'
        result = run({SRC: "const x = 1\n", "clients/choice-lint.toml": allow})
        self.assertEqual(result.code, 1)
        self.assertIn("needs a `reason`", result.out)

    def test_excluded_paths_are_skipped(self):
        effort = 'export const e = ["low", "medium", "high"]\n'
        for rel in [
            "sdk/ts/src/gen/catalog.ts",
            "clients/app/src/view.test.ts",
            "clients/app/src/view_spec.tsx",
            "clients/app/src/test/fixtures.ts",
            "clients/app/src/node_modules/pkg/index.js",
            "clients/app/test/view.ts",
            "clients/app/src/notes.md",
        ]:
            with self.subTest(rel):
                result = run({rel: effort})
                self.assertEqual(result.code, 0, result.out)

    def test_sdk_source_is_scanned(self):
        result = run({"sdk/ts/src/catalog.ts": 'export const e = ["low", "medium", "high"]\n'})
        self.assertEqual(result.hits, {("sdk/ts/src/catalog.ts", 1, "effort")})

    def test_clean_tree_exits_zero(self):
        result = run({SRC: 'import { effortOptions } from "@h7/client"\nexport const kinds = ["run", "look"]\n'})
        self.assertEqual(result.code, 0, result.out)
        self.assertEqual(result.hits, set())


if __name__ == "__main__":
    unittest.main()
