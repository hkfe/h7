"""The ignored-test check, .github/scripts/check_ignores.py, on made-up
source trees."""

import importlib.util
import io
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "check_ignores.py"

spec = importlib.util.spec_from_file_location("check_ignores", SCRIPT)
check_ignores = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_ignores)


class ProblemsTest(unittest.TestCase):
    def test_only_the_exact_nightly_reason_passes(self):
        cases = [
            ('#[ignore = "nightly"]', False),
            ('#[ignore="nightly"]', False),
            ('#[ ignore = "nightly" ]', False),
            ("#[ignore]", True),
            ('#[ignore = "Nightly"]', True),
            ('#[ignore = "nightly: big"]', True),
            ('#[ignore = "flaky"]', True),
            ('#[ignore = "run by hand on the devbox"]', True),
        ]
        for attribute, bad in cases:
            with self.subTest(attribute):
                text = f"{attribute}\n#[test]\nfn t() {{}}\n"
                self.assertEqual(bool(check_ignores.problems_in(text)), bad)

    def test_an_attribute_over_several_lines_is_read_whole(self):
        text = '#[test]\n#[ignore =\n    "slow"]\nfn t() {}\n#[ignore =\n    "nightly"]\nfn u() {}\n'
        self.assertEqual(check_ignores.problems_in(text), [(2, '#[ignore = "slow"]')])

    def test_an_ignore_behind_cfg_attr_passes_only_for_miri(self):
        cases = [
            ('#[cfg_attr(miri, ignore = "too slow under miri")]', False),
            ('#[cfg_attr(miri, ignore)]', False),
            ('#[cfg_attr(windows, ignore)]', True),
            ('#[cfg_attr(not(unix), ignore = "nightly")]', True),
            ('#[cfg_attr(all(windows, target_env = "msvc"), allow(dead_code), ignore)]', True),
            ('#[cfg_attr(windows, allow(dead_code))]', False),
            ('#![cfg_attr(not(feature = "nightly"), allow(unused))]', True),
            ('#![cfg_attr(not(test), allow(unused))]', False),
        ]
        for attribute, bad in cases:
            with self.subTest(attribute):
                text = f"{attribute}\n#[test]\nfn t() {{}}\n"
                self.assertEqual(bool(check_ignores.problems_in(text)), bad)

    def test_comment_lines_and_other_attributes_are_not_ignores(self):
        text = '// #[ignore = "old"]\n    /// #[ignore]\n#[ignored_by_nothing]\n#[test]\nfn t() {}\n'
        self.assertEqual(check_ignores.problems_in(text), [])


class TreeTest(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.root = Path(self.dir.name)
        (self.root / "Cargo.toml").write_text('[workspace]\nmembers = ["a"]\nexclude = ["spike", "devtools/fuzz"]\n')

    def put(self, rel, text):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def test_files_outside_the_workspace_and_build_output_are_skipped(self):
        for rel in ["spike/x/tests/a.rs", "devtools/fuzz/t.rs", "target/debug/b.rs", "a/node_modules/c.rs"]:
            self.put(rel, "#[ignore]\nfn t() {}\n")
        self.put("devtools/fuzzy/t.rs", "#[ignore]\nfn t() {}\n")
        self.put("a/tests/ok.rs", '#[ignore = "nightly"]\nfn t() {}\n')
        self.assertEqual(check_ignores.check(self.root), [("devtools/fuzzy/t.rs", 1, "#[ignore]")])

    def test_the_command_fails_with_each_problem_and_passes_on_a_clean_tree(self):
        self.put("a/tests/ok.rs", '#[ignore = "nightly"]\nfn t() {}\n')
        with redirect_stdout(io.StringIO()):
            self.assertEqual(check_ignores.main(["--root", str(self.root)]), 0)
        self.put("a/src/lib.rs", "\n\n#[ignore]\nfn t() {}\n")
        out = io.StringIO()
        with redirect_stdout(out), redirect_stderr(io.StringIO()):
            self.assertEqual(check_ignores.main(["--root", str(self.root)]), 1)
        self.assertIn("a/src/lib.rs:3:", out.getvalue())


if __name__ == "__main__":
    unittest.main()
