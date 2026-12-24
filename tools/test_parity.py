"""The parity ledger and its coverage gate, qa/parity/coverage.py (no network;
git only in temporary folders). Fake repositories live in temporary folders."""

import contextlib
import importlib.util
import io
import os
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import tomllib
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "qa" / "parity" / "coverage.py"

spec = importlib.util.spec_from_file_location("coverage", SCRIPT)
coverage = importlib.util.module_from_spec(spec)
spec.loader.exec_module(coverage)

# Built in pieces so this file never counts as a test for a real row.
MARK = "par" + "ity:"
CRATE = '[package]\nname = "x"\n'

LEDGER = """
[areas.git]
v1 = ["plugin-registry/git/"]

[areas.saver]
v1 = ["plugin-registry/saver/"]

[[rows]]
id = "P-GIT-01"
area = "git"
given = "a repo on main"
when = "a window shows it"
then = "the segment says main"
status = "open"
prs = []

[[rows]]
id = "P-GIT-02"
area = "git"
new = true
given = "a worktree"
when = "open"
then = "the worktree's branch"
status = "open"
prs = []

[[rows]]
id = "P-SAVER-01"
area = "saver"
given = "5 idle minutes"
when = ""
then = "the Game of Life screen"
status = "open"
prs = []
"""


# The fake repositories' Cargo workspace.
WORKSPACE = '[workspace]\nmembers = ["server/h7-api", "server/h7-core", "server/h7-server"]\n'
# A test case, added to the end of each fixture file (cases=True), so a
# marker in it counts.
JS_CASE = '\ntest("works", () => {});\n'
CASE = {
    ".luau": '\nh7test.it("works", function() end)\n',
    ".py": "\nclass T(unittest.TestCase):\n    def test_works(self):\n        pass\n",
    ".rs": "\n#[test]\nfn works() {}\n",
    ".ts": JS_CASE, ".tsx": JS_CASE, ".js": JS_CASE, ".mjs": JS_CASE,
}
# A scenario's step (not added to manifests and other TOML files).
STEP = '\n[[step]]\nsend = { type = "hello" }\n'


def case_for(path):
    if path.endswith(".toml"):
        return STEP if path.startswith(coverage.SCENARIOS) else ""
    return CASE.get(Path(path).suffix, "")


class Repo:
    """A fake repository: a ledger, a Cargo workspace and some test files,
    each with a test case unless `cases` is false."""

    def __init__(self, ledger=LEDGER, files=None, cases=True):
        self._dir = tempfile.TemporaryDirectory()
        self.root = Path(self._dir.name)
        (self.root / "qa" / "parity").mkdir(parents=True)
        (self.root / "qa" / "parity" / "ledger.toml").write_text(textwrap.dedent(ledger), encoding="utf-8")
        files = {"Cargo.toml": WORKSPACE, **(files or {})}
        for path, text in files.items():
            self.write(path, text + (case_for(path) if cases else ""))

    def write(self, path, text):
        p = self.root / path
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")

    def ledger(self):
        return coverage.load_ledger(self.root)

    def tests(self):
        return coverage.find_tests(self.root)

    def close(self):
        self._dir.cleanup()


class RepoCase(unittest.TestCase):
    def repo(self, ledger=LEDGER, files=None, cases=True):
        repo = Repo(ledger, files, cases)
        self.addCleanup(repo.close)
        return repo


class FindTestsTest(RepoCase):
    def test_finds_comment_markers_in_each_language(self):
        repo = self.repo(files={
            "plugins/git/tests/branch.spec.luau": f"-- {MARK} P-GIT-01\nreturn {{}}\n",
            "server/h7-api/Cargo.toml": CRATE,
            "server/h7-api/tests/git.rs": f"// {MARK} P-GIT-02, P-SAVER-01\nfn t() {{}}\n",
            "tools/test_x.py": f"# {MARK} P-NOTIFY-04\n",
        })
        tests = repo.tests()
        self.assertEqual(tests["P-GIT-01"], ["plugins/git/tests/branch.spec.luau"])
        self.assertEqual(tests["P-GIT-02"], ["server/h7-api/tests/git.rs"])
        self.assertEqual(tests["P-SAVER-01"], ["server/h7-api/tests/git.rs"])
        self.assertEqual(tests["P-NOTIFY-04"], ["tools/test_x.py"])

    def test_skips_the_ledger_build_output_and_dependencies(self):
        repo = self.repo(files={
            "qa/parity/notes.toml": f"# {MARK} P-GIT-01\n",
            "target/debug/x.rs": f"// {MARK} P-GIT-01\n",
            "clients/tui/node_modules/x/index.ts": f"// {MARK} P-GIT-01\n",
            "docs/plugins/git.md": f"-- {MARK} P-GIT-01\n",
        })
        self.assertEqual(repo.tests(), {})

    def test_a_marker_needs_a_comment(self):
        repo = self.repo(files={"plugins/git/tests/a.spec.luau": f'local s = "{MARK} P-GIT-01"\n'})
        self.assertEqual(repo.tests(), {})

    def test_a_marker_in_a_string_does_not_count(self):
        repo = self.repo(files={
            "clients/tui/a.test.ts": f'let s = "// {MARK} P-GIT-01";\n',
            "plugins/git/tests/b.spec.luau": f'local s = "-- {MARK} P-GIT-02" -- {MARK} P-SAVER-01\n',
        })
        self.assertEqual(repo.tests(), {})

    def test_a_marker_in_production_code_does_not_count(self):
        repo = self.repo(files={
            "plugin-registry/git/init.lua": f"-- {MARK} P-GIT-01\nreturn {{}}\n",
            "server/h7-api/src/git.rs": f"// {MARK} P-GIT-02\nfn f() {{}}\n",
            "tools/helper.py": f"# {MARK} P-SAVER-01\n",
        })
        self.assertEqual(repo.tests(), {})

    def test_test_files_by_name_and_rust_test_modules(self):
        repo = self.repo(files={
            "clients/tui/src/git.test.ts": f"// {MARK} P-GIT-01\n",
            "plugins/git/tests/branch.spec.luau": f"  -- {MARK} P-GIT-02\n",
            "qa/scenarios/smoke/git/branch.toml": f"# {MARK} P-SAVER-01\n",
            "server/h7-api/src/lib.rs": f"mod net;\n// {MARK} P-NOTIFY-01\n#[cfg(test)]\nfn helper() {{}}\n"
                                        f"#[cfg(test)]\nmod tests {{\n    #[test]\n    fn t() {{\n        // {MARK} P-NOTIFY-02\n"
                                        f"    }}\n}}\n// {MARK} P-NOTIFY-03\n",
            "server/h7-api/src/net.rs": f"#[cfg(test)]\nmod tests;\n// {MARK} P-NOTIFY-04\n",
            "server/h7-api/src/net/tests.rs": f"// {MARK} P-NOTIFY-05\n",
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-01": ["clients/tui/src/git.test.ts"],
            "P-GIT-02": ["plugins/git/tests/branch.spec.luau"],
            "P-SAVER-01": ["qa/scenarios/smoke/git/branch.toml"],
            "P-NOTIFY-02": ["server/h7-api/src/lib.rs"],
            "P-NOTIFY-05": ["server/h7-api/src/net/tests.rs"],
        })

    def test_only_files_a_runner_runs_count(self):
        # The plugin runner runs *.spec.luau only; a crate's tests/ folder
        # holds Rust tests, but src/plugin_test.rs is production code.
        repo = self.repo(files={
            "plugins/git/tests/branch.luau": f"-- {MARK} P-GIT-01\n",
            "plugins/git/tests/branch.lua": f"-- {MARK} P-GIT-01\n",
            "server/h7-server/Cargo.toml": CRATE,
            "server/h7-server/src/plugin_test.rs": f"// {MARK} P-GIT-02\n",
            "server/h7-server/src/tests/helpers.rs": f"// {MARK} P-GIT-02\n",
            "docs/tests/x.py": f"# {MARK} P-SAVER-01\n",
            "clients/tui/test/helpers.ts": f"// {MARK} P-SAVER-01\n",
            "qa/fixtures/x.toml": f"# {MARK} P-SAVER-01\n",
            "tests/a.rs": f"// {MARK} P-SAVER-01\n",
        })
        self.assertEqual(repo.tests(), {})
        self.assertFalse(coverage.is_test_file("server/h7-server/src/plugin_test.rs", {"server/h7-server"}))
        self.assertTrue(coverage.is_test_file("server/h7-server/tests/registry.rs", {"server/h7-server"}))
        self.assertFalse(coverage.is_test_file("plugins/git/tests/branch.luau"))
        self.assertTrue(coverage.is_test_file("plugins/git/tests/branch.spec.luau"))

    def test_only_the_folders_ci_runs_count(self):
        # h7-server plugin-test runs <plugin>/tests/*.spec.luau, not deeper;
        # CI's h7-qa runs protocol/conformance and qa/scenarios/smoke.
        repo = self.repo(files={
            "plugins/git/branch.spec.luau": f"-- {MARK} P-GIT-01\n",
            "plugins/git/tests/deep/branch.spec.luau": f"-- {MARK} P-GIT-01\n",
            "qa/scenarios/git/branch.toml": f"# {MARK} P-GIT-01\n",
            "qa/scenarios/regressions/x.toml": f"# {MARK} P-GIT-01\n",
            "protocol/conformance/hello.toml": f"# {MARK} P-GIT-02\n",
            "qa/scenarios/smoke/deep/x.toml": f"# {MARK} P-SAVER-01\n",
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-02": ["protocol/conformance/hello.toml"],
            "P-SAVER-01": ["qa/scenarios/smoke/deep/x.toml"],
        })

    def test_only_files_a_ci_job_runs_count(self):
        repo = self.repo(files={
            # unittest discover: tools/ (test*.py) and its packages, and
            # devtools/drift with test_*.py; nothing else.
            "tools/test_a.py": f"# {MARK} P-GIT-01\n",
            "tools/pkg/__init__.py": "",
            "tools/pkg/tests/__init__.py": "",
            "tools/pkg/tests/test_b.py": f"# {MARK} P-GIT-02\n",
            "tools/loose/test_c.py": f"# {MARK} P-SAVER-01\n",
            "devtools/drift/testc.py": f"# {MARK} P-SAVER-01\n",
            "tools/test-c.py": f"# {MARK} P-SAVER-01\n",
            "packaging/install/tests/test_install.py": f"# {MARK} P-SAVER-01\n",
            # bun test runs in clients/tui only.
            "clients/tui/src/a.test.ts": f"// {MARK} P-NOTIFY-01\n",
            "devtools/site/a.test.ts": f"// {MARK} P-SAVER-01\n",
            # Cargo's test targets, the modules they declare, and nothing
            # outside the workspace.
            "server/h7-api/tests/a.rs": f"mod support;\n// {MARK} P-NOTIFY-02\n",
            "server/h7-api/tests/support/mod.rs": f"// {MARK} P-NOTIFY-03\n",
            "server/h7-api/tests/b/main.rs": f'#[path = "../shared/check.rs"]\nmod check;\n// {MARK} P-NOTIFY-04\n',
            "server/h7-api/tests/shared/check.rs": f"// {MARK} P-NOTIFY-06\n",
            "server/h7-api/tests/loose/x.rs": f"// {MARK} P-SAVER-01\n",
            "devtools/fuzz/Cargo.toml": CRATE,
            "devtools/fuzz/tests/x.rs": f"// {MARK} P-SAVER-01\n",
            # The luau job runs the specs of plugins/ only, not of the old
            # plugin-registry/ folder.
            "plugins/git/tests/a.spec.luau": f"-- {MARK} P-NOTIFY-05\n",
            "plugin-registry/git/tests/a.spec.luau": f"-- {MARK} P-SAVER-01\n",
            "server/h7-lua/tests/testkit/a.spec.luau": f"-- {MARK} P-SAVER-01\n",
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-01": ["tools/test_a.py"],
            "P-GIT-02": ["tools/pkg/tests/test_b.py"],
            "P-NOTIFY-01": ["clients/tui/src/a.test.ts"],
            "P-NOTIFY-02": ["server/h7-api/tests/a.rs"],
            "P-NOTIFY-03": ["server/h7-api/tests/support/mod.rs"],
            "P-NOTIFY-04": ["server/h7-api/tests/b/main.rs"],
            "P-NOTIFY-05": ["plugins/git/tests/a.spec.luau"],
            "P-NOTIFY-06": ["server/h7-api/tests/shared/check.rs"],
        })

    def test_the_folders_match_what_ci_runs(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        # Every unittest discover run of the python job lies in a suite
        # the gate knows, and every suite is one of those runs.
        job = ci[ci.index("\n  python:\n"):ci.index("\n  actionlint:\n")]
        runs = set()
        for line in job.splitlines():
            if "unittest discover" in line:
                start = line.split(" -s ", 1)[1].split()[0]
                pattern = line.split(' -p "', 1)[1].split('"')[0] if ' -p "' in line else "test*.py"
                runs.add((start, pattern))
        self.assertLessEqual(set(coverage.PY_SUITES), runs)
        for start, _ in runs:
            self.assertTrue(any(start == s or start.startswith(f"{s}/") for s, _ in coverage.PY_SUITES), start)
        # bun test runs in clients/tui (the tui and e2e jobs). The desktop
        # job's tests are another client's: the ledger's marks are not there.
        self.assertEqual(coverage.BUN_DIRS, ("clients/tui/",))
        desktop = ci[ci.index("\n  desktop:\n"):ci.index("\n  qa:\n")]
        self.assertIn("working-directory: clients/desktop", desktop)
        lines = ci.replace(desktop, "").splitlines()
        steps = [i for i, line in enumerate(lines) if "bun-test.sh" in line]
        self.assertTrue(steps)
        for i in steps:
            self.assertIn("working-directory: clients/tui", "\n".join(lines[max(0, i - 10):i]))
        # The luau job runs each plugin's specs in these folders.
        luau = ci[ci.index("\n  luau:\n"):ci.index("\n  build:\n")]
        for folder in coverage.PLUGIN_DIRS:
            self.assertIn(f"for dir in {folder}/*/; do", luau)
        self.assertIn('h7-server plugin-test "$dir"', luau)

    def test_a_comment_alone_is_not_a_test(self):
        # A file with a marker but no test case: the runner runs nothing.
        files = {
            "plugins/git/tests/a.spec.luau": f"-- {MARK} P-GIT-01\n-- t.it(\"x\")\nlocal s = 'it('\n",
            "clients/tui/src/a.test.ts": f"// {MARK} P-GIT-01\n// test(\nconst s = \"it(\";\n",
            "tools/test_a.py": f"# {MARK} P-GIT-01\n# def test_x(self):\ndef test_top():\n    pass\n",
            "server/h7-api/tests/a.rs": f"// {MARK} P-GIT-01\n// #[test]\nconst S: &str = \"#[test]\";\n",
            "server/h7-api/src/lib.rs": f"#[cfg(test)]\nmod tests {{\n    // {MARK} P-GIT-01\n}}\n#[test]\nfn t() {{}}\n",
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        # A method of a class that is no TestCase, a regex's .test(), an
        # empty test module beside one with a test, and a test module in
        # a tests/ file that no test target declares.
        files = {
            "tools/test_a.py": f"# {MARK} P-GIT-01\nclass T:\n    def test_x(self):\n        pass\n",
            "clients/tui/src/a.test.ts": f"// {MARK} P-GIT-01\nconst ok = /x/.test(\"x\");\n",
            "server/h7-api/src/lib.rs": f"#[cfg(test)]\nmod a {{\n    // {MARK} P-GIT-01\n}}\n"
                                        "#[cfg(test)]\nmod b {\n    #[test]\n    fn t() {}\n}\n",
            "server/h7-api/tests/loose/x.rs": f"#[cfg(test)]\nmod t {{\n    // {MARK} P-GIT-01\n"
                                              "    #[test]\n    fn t() {}\n}\n",
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        # A scenario is a test when it has a step: h7-qa runs one with
        # none green, checking nothing.
        files = {
            "qa/scenarios/smoke/a.toml": f'# {MARK} P-GIT-01\nname = "pending"\n',
            "qa/scenarios/smoke/b.toml": f'# {MARK} P-GIT-01\nname = "pending"\nstep = []\n',
            "qa/scenarios/smoke/c.toml": f'# {MARK} P-GIT-01\nname = "x"\n[[step]]\n',
            "qa/scenarios/smoke/d.toml": f'# {MARK} P-GIT-01\nname = \n',
            # Steps that check nothing.
            "qa/scenarios/smoke/e.toml": f'# {MARK} P-GIT-01\nname = "x"\n[[step]]\nclient = "a"\n'
                                         "[[step]]\nwithin_ms = 1\nsleep_ms = 5\n[[step]]\nexpect_closed = false\n",
            "qa/scenarios/smoke/f.toml": f'# {MARK} P-GIT-01\nname = "x"\n[assert]\nnever = []\n',
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        # A step that checks something, or an `assert.never` alone (the
        # runner checks it once the steps ran).
        repo = self.repo(files={
            "qa/scenarios/smoke/a.toml": f"# {MARK} P-GIT-01\n{STEP}",
            "qa/scenarios/smoke/b.toml": f'# {MARK} P-GIT-01\nname = "x"\n[assert]\nnever = [{{ type = "x" }}]\n',
            "qa/scenarios/smoke/c.toml": f'# {MARK} P-GIT-01\nname = "x"\n[[step]]\nexpect_closed = true\n',
        }, cases=False)
        self.assertEqual(repo.tests(), {"P-GIT-01": ["qa/scenarios/smoke/a.toml", "qa/scenarios/smoke/b.toml",
                                                     "qa/scenarios/smoke/c.toml"]})

    def test_a_skipped_test_is_not_a_test(self):
        # A case that never runs does not cover a row.
        files = {
            "clients/tui/src/a.test.ts": f"// {MARK} P-GIT-01\ntest.skip(\"x\", () => {{}});\nit.todo(\"y\");\n",
            "server/h7-api/tests/a.rs": f"// {MARK} P-GIT-01\n#[test]\n#[ignore]\nfn t() {{}}\n",
            "server/h7-api/tests/b.rs": f"// {MARK} P-GIT-01\n#[ignore = \"slow\"]\n#[tokio::test]\nasync fn t() {{}}\n",
            # A test function outside the TestCase class, skipped methods
            # and a skipped class.
            "tools/test_a.py": f"# {MARK} P-GIT-01\nclass T(unittest.TestCase):\n    pass\n\n\ndef test_top():\n    pass\n",
            "tools/test_b.py": f"# {MARK} P-GIT-01\nclass T(unittest.TestCase):\n    @unittest.skip(\"later\")\n"
                               "    def test_x(self):\n        pass\n",
            "tools/test_c.py": f"# {MARK} P-GIT-01\n@unittest.skip(\"later\")\nclass T(unittest.TestCase):\n"
                               "    def test_x(self):\n        pass\n",
            # Decorators over several lines, and skips by a constant.
            "tools/test_d.py": f"# {MARK} P-GIT-01\n@unittest.skip(\n    'later'\n)\nclass T(unittest.TestCase):\n"
                               "    def test_x(self):\n        pass\n",
            "tools/test_e.py": f"# {MARK} P-GIT-01\nclass T(unittest.TestCase):\n    @unittest.skipIf(\n        True, ''\n"
                               "    )\n    def test_x(self):\n        pass\n\n    @skipUnless(False, '')\n"
                               "    def test_y(self):\n        pass\n",
            # Skips by a constant that is not True or False, and a module
            # whose setUpModule (or own code) always skips.
            "tools/test_g.py": f"# {MARK} P-GIT-01\nclass T(unittest.TestCase):\n    @unittest.skipUnless(0, '')\n"
                               "    def test_x(self):\n        pass\n\n    @unittest.skipIf(1, '')\n"
                               "    def test_y(self):\n        pass\n",
            "tools/test_h.py": "import unittest\n\n\ndef setUpModule():\n    raise unittest.SkipTest('later')\n\n\n"
                               f"# {MARK} P-GIT-01\nclass T(unittest.TestCase):\n    def test_x(self):\n        pass\n",
            "tools/test_i.py": "import unittest\n\nraise unittest.SkipTest('later')\n\n\n"
                               f"# {MARK} P-GIT-01\nclass T(unittest.TestCase):\n    def test_x(self):\n        pass\n",
            # Not Python: unittest cannot load it.
            "tools/test_f.py": f"# {MARK} P-GIT-01\nclass T(unittest.TestCase):\n    def test_x(self):\n        pass\n)\n",
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        # JavaScript suites and cases skipped as a whole.
        for body in ['describe.skip("s", () => {\n  test("x", () => {});\n});\n',
                     'describe.todo("s", () => { it("x", () => {}); });\n',
                     'test.if(false)("x", () => {});\n',
                     'describe.if( false )("s", () => { test("x", () => {}); });\n',
                     'it.skipIf(true)("x", () => {});\n',
                     'it.skipIf(f(1))("x", () => {});\n',
                     'describe.skip.each([1])("s %d", () => { test("x", () => {}); });\n',
                     # Across lines, or with a comment before the dot.
                     'describe\n  .skip("s", () => {\n  test("x", () => {});\n});\n',
                     'test // later\n  .skip("x", () => {});\n',
                     'describe /* off */ . if(false)("s", () => { it("x", () => {}); });\n',
                     'it\n  .skipIf(true)\n  ("x", () => {});\n',
                     # bun's xdescribe, xtest and xit (also with .each).
                     'xdescribe("s", () => {\n  test("x", () => {});\n});\n',
                     'xdescribe.each([1])("s %d", () => { it("x", () => {}); });\n',
                     'xdescribe\n  ("s", () => { test("x", () => {}); });\n',
                     'xtest("x", () => {});\n',
                     'xit("x", () => {});\n',
                     # A plain `if` the file runs as it loads: only a
                     # literal condition is known.
                     'if (process.env.H7_SERVER) {\n  test("x", () => {});\n}\n',
                     'if (SERVER) test("x", () => {});\n',
                     'if (false) {\n  test("x", () => {});\n}\n',
                     'if (SERVER) {\n} else {\n  describe("s", () => { it("x", () => {}); });\n}\n',
                     'if (true) {\n} else test("x", () => {});\n']:
            with self.subTest(body=body):
                files = {"clients/tui/src/a.test.ts": f"// {MARK} P-GIT-01\n{body}"}
                self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        # A conditional skip: the tui job runs every file without
        # H7_SERVER, the e2e job only *e2e.test* files (with it, and no
        # skip allowed).
        for body in ['test.skipIf(!SERVER)("x", () => {});\n', 'test.if(!!SERVER)("x", () => {});\n',
                     'describe.todoIf(SLOW)("s", () => { test("x", () => {}); });\n']:
            with self.subTest(body=body):
                files = {"clients/tui/test/server.test.ts": f"// {MARK} P-GIT-01\n{body}",
                         "clients/tui/test/server.e2e.test.ts": f"// {MARK} P-GIT-02\n{body}"}
                self.assertEqual(self.repo(files=files, cases=False).tests(),
                                 {"P-GIT-02": ["clients/tui/test/server.e2e.test.ts"]})
        # The forms that run.
        files = {
            "clients/tui/src/a.test.ts": f"// {MARK} P-GIT-01\ntest.each([1])(\"x %d\", () => {{}});\n",
            "server/h7-api/tests/a.rs": f"// {MARK} P-GIT-01\n#[tokio::test]\n#[should_panic]\nasync fn t() {{}}\n",
            "tools/test_a.py": f"# {MARK} P-GIT-01\nclass T(\n    unittest.TestCase,\n):\n    @unittest.skipIf(False, \"\")\n"
                               "    def test_x(self):\n        pass\n",
            # A skipped suite beside one that runs.
            "clients/tui/src/b.test.ts": f"describe.skip(\"s\", () => {{ test(\"x\", () => {{}}); }});\n"
                                         f"// {MARK} P-GIT-01\n"
                                         "describe(\"t\", () => {\n  test.if(true)(\"y\", () => {});\n"
                                         "  it.skipIf( false )(\"z\", () => {});\n});\n",
            # A literal `if`, and an `if` inside a case.
            "clients/tui/src/c.test.ts": f"// {MARK} P-GIT-01\nif (true) {{\n  test(\"x\", () => {{}});\n}}\n"
                                         "if (false) {} else test(\"y\", () => {});\n"
                                         "test(\"z\", () => {\n  if (SERVER) { expect(1).toBe(1); }\n});\n",
        }
        self.assertEqual(sorted(self.repo(files=files, cases=False).tests()["P-GIT-01"]),
                         ["clients/tui/src/a.test.ts", "clients/tui/src/b.test.ts", "clients/tui/src/c.test.ts",
                          "server/h7-api/tests/a.rs",
                          "tools/test_a.py"])

    def test_a_luau_case_under_an_if_counts_only_on_a_literal(self):
        # The luau job loads each spec without H7_SLOW: an `if` branch
        # runs only when its condition is a literal that runs it.
        spec = "plugins/x/tests/a.spec.luau"
        files = {spec: "kit.it(\"runs\", function() end)\n\n"
                       f"if os.getenv(\"H7_SLOW\") then\n  -- {MARK} P-GIT-02\n  kit.it(\"x\", function() end)\nend\n"
                       f"if false then\n  -- {MARK} P-GIT-03\n  kit.it(\"y\", function() end)\n"
                       f"else\n  -- {MARK} P-GIT-01\n  kit.it(\"w\", function() end)\nend\n"
                       f"if false then\nelseif SLOW then\n  -- {MARK} P-SAVER-01\n  kit.it(\"z\", function() end)\n"
                       f"else\n  -- {MARK} P-SAVER-02\n  kit.it(\"r\", function() end)\nend\n"
                       f"if true then\n  -- {MARK} P-NOTIFY-01\n  kit.it(\"v\", function() end)\n"
                       f"else\n  -- {MARK} P-NOTIFY-02\n  kit.it(\"u\", function() end)\nend\n"
                       f"local slow = if SLOW then\n  -- {MARK} P-NOTIFY-03\n  kit.it(\"t\", function() end)\n"
                       f"  else nil\n-- {MARK} P-NOTIFY-05\nkit.it(\"s\", function()\n"
                       "  if SLOW then return end\nend)\n"}
        self.assertEqual(self.repo(files=files, cases=False).tests(),
                         {"P-GIT-01": [spec], "P-NOTIFY-01": [spec], "P-NOTIFY-05": [spec]})
        # A spec whose only case is under an `if` has no case.
        for body in ["if os.getenv(\"H7_SLOW\") then\n  kit.it(\"x\", function() end)\nend\n",
                     "if false then\n  kit.it(\"x\", function() end)\nend\n",
                     "local _ = if SLOW then kit.it(\"x\", function() end) else nil\n",
                     "while false do\n  kit.it(\"x\", function() end)\nend\n",
                     "while SLOW do\n  kit.it(\"x\", function() end)\n  break\nend\n"]:
            with self.subTest(body=body):
                files = {spec: f"-- {MARK} P-GIT-01\n{body}"}
                self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        # A line that ends in a string does not make the next `if` an
        # expression; a `while true` body runs, a `for` body runs.
        files = {spec: "local mode = \"fast\"\n"
                       f"if os.getenv(\"H7_SLOW\") then\nelse\n  local x = 1\n  -- {MARK} P-GIT-04\n"
                       "  kit.it(\"x\", function() end)\nend\n"
                       f"-- {MARK} P-GIT-01\nkit.it(\"y\", function() end)\n"
                       f"while false do\n  -- {MARK} P-GIT-03\n  kit.it(\"z\", function() end)\nend\n"
                       f"while true do\n  -- {MARK} P-GIT-02\n  kit.it(\"w\", function() end)\n  break\nend\n"
                       f"for _, n in {{1}} do\n  -- {MARK} P-SAVER-01\n  kit.it(\"v\" .. n, function() end)\nend\n"
                       "local tail = 'x'\n"
                       f"if false then\nend\n-- {MARK} P-SAVER-02\nkit.it(\"u\", function() end)\n"}
        self.assertEqual(self.repo(files=files, cases=False).tests(),
                         {"P-GIT-01": [spec], "P-GIT-02": [spec], "P-SAVER-01": [spec], "P-SAVER-02": [spec]})

    def test_a_marker_on_a_skipped_test_does_not_count(self):
        # A marker inside a skipped case, or in the comments right above
        # it, names that case, even when the file has another that runs.
        files = {
            "clients/tui/src/a.test.ts": "test(\"runs\", () => {});\n\n"
                                         f"describe.skip(\"s\", () => {{\n  // {MARK} P-GIT-01\n  test(\"x\", () => {{}});\n}});\n"
                                         f"// {MARK} P-GIT-02\n// why\ntest.skip(\"y\", () => {{}});\n",
            "server/h7-api/tests/a.rs": "#[test]\nfn runs() {}\n\n"
                                        f"// {MARK} P-GIT-01\n#[test]\n#[ignore]\nfn later() {{}}\n\n"
                                        f"#[test]\n#[ignore = \"slow\"]\nfn slow() {{\n    // {MARK} P-GIT-02\n}}\n",
            "server/h7-api/src/lib.rs": "#[cfg(test)]\nmod tests {\n    #[test]\n    fn runs() {}\n\n"
                                        f"    /// Later.\n    // {MARK} P-GIT-01\n    #[ignore]\n    #[test]\n    fn t() {{}}\n}}\n",
            "tools/test_a.py": "import unittest\n\n\nclass A(unittest.TestCase):\n    def test_runs(self):\n        pass\n\n"
                               f"    # {MARK} P-GIT-01\n    @unittest.skip(\"later\")\n    def test_x(self):\n        pass\n\n\n"
                               f"@unittest.skip(\"later\")\nclass B(unittest.TestCase):\n    def test_y(self):\n"
                               f"        # {MARK} P-GIT-02\n        pass\n\n\n"
                               f"if __name__ == \"__main__\":\n    # {MARK} P-SAVER-01\n    unittest.main()\n",
            # A skip on a local base reaches its subclasses; a setUp or a
            # test that always skips; a class under `if False:`.
            "tools/test_b.py": "import unittest\n\n\nclass A(unittest.TestCase):\n    def test_runs(self):\n        pass\n\n\n"
                               "@unittest.skip(\"later\")\nclass Base(unittest.TestCase):\n    pass\n\n\n"
                               f"# {MARK} P-GIT-01\nclass B(Base):\n    def test_x(self):\n        pass\n\n\n"
                               "class C(unittest.TestCase):\n    def setUp(self):\n        self.skipTest(\"later\")\n\n"
                               f"    # {MARK} P-GIT-02\n    def test_x(self):\n        pass\n\n\n"
                               "class D(unittest.TestCase):\n    def test_x(self):\n"
                               f"        # {MARK} P-SAVER-01\n        self.skipTest(\"later\")\n\n"
                               f"    def test_y(self):\n        # {MARK} P-NOTIFY-01\n        raise unittest.SkipTest(\"x\")\n\n\n"
                               f"if False:\n    # {MARK} P-NOTIFY-02\n    class E(unittest.TestCase):\n"
                               "        def test_x(self):\n            pass\n",
            "tools/test_c.py": f"# {MARK} P-GIT-01\nimport unittest\n\nif 0:\n    class T(unittest.TestCase):\n"
                               "        def test_x(self):\n            pass\n",
            "clients/tui/src/b.test.ts": "test(\"runs\", () => {});\n\n"
                                         f"describe\n  .skip(\"s\", () => {{\n  // {MARK} P-GIT-01\n  test(\"x\", () => {{}});\n}});\n",
            "clients/tui/src/c.test.ts": "test(\"runs\", () => {});\n\n"
                                         f"xdescribe(\"s\", () => {{\n  // {MARK} P-GIT-01\n  test(\"x\", () => {{}});\n}});\n",
            "server/h7-api/Cargo.toml": CRATE,
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        # A skip that depends on something, and a test under a branch
        # that runs, still count.
        files = {"tools/test_a.py": "import unittest\n\nif True:\n    class T(unittest.TestCase):\n"
                                    f"        # {MARK} P-GIT-01\n        def test_x(self):\n"
                                    "            if SLOW:\n                self.skipTest(\"slow\")\n\n"
                                    "else:\n    class U(unittest.TestCase):\n"
                                    f"        # {MARK} P-GIT-02\n        def test_y(self):\n            pass\n"}
        self.assertEqual(self.repo(files=files, cases=False).tests(), {"P-GIT-01": ["tools/test_a.py"]})
        # A marker for the file, or above a case that runs, still counts.
        files = {
            "clients/tui/src/a.test.ts": f"// {MARK} P-GIT-01\n\ntest.skip(\"x\", () => {{}});\n"
                                         f"// {MARK} P-GIT-02\ntest(\"y\", () => {{}});\n",
            "server/h7-api/tests/a.rs": f"// {MARK} P-GIT-01\n\n#[test]\n#[ignore]\nfn later() {{}}\n\n"
                                        f"// {MARK} P-GIT-02\n#[test]\nfn runs() {{}}\n",
            "tools/test_a.py": f"# {MARK} P-GIT-01\nimport unittest\n\n\nclass A(unittest.TestCase):\n"
                               f"    @unittest.skip(\"later\")\n    def test_x(self):\n        pass\n\n"
                               f"    # {MARK} P-GIT-02\n    def test_y(self):\n        pass\n",
            "server/h7-api/Cargo.toml": CRATE,
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {
            "P-GIT-01": ["clients/tui/src/a.test.ts", "server/h7-api/tests/a.rs", "tools/test_a.py"],
            "P-GIT-02": ["clients/tui/src/a.test.ts", "server/h7-api/tests/a.rs", "tools/test_a.py"],
        })

    def test_python_classes_as_unittest_finds_them(self):
        # A class in the `if __name__ == "__main__":` block is never
        # loaded; one that inherits TestCase through a class of the same
        # module is.
        files = {"tools/test_a.py": f"# {MARK} P-GIT-01\nimport unittest\n\nif __name__ == \"__main__\":\n"
                                    "    class T(unittest.TestCase):\n        def test_x(self):\n            pass\n"
                                    "else:\n    pass\n"}
        self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        files = {
            "tools/test_a.py": f"# {MARK} P-GIT-01\nimport unittest\n\n\nclass Base(unittest.TestCase):\n    pass\n\n\n"
                               "class Mid(Base):\n    pass\n\n\nclass T(Mid):\n    def test_x(self):\n        pass\n",
            # A main guard written the other way round, a class in its else.
            "tools/test_b.py": f"# {MARK} P-GIT-01\nimport unittest\n\nif \"__main__\" == __name__:\n    unittest.main()\n"
                               "else:\n    class T(unittest.TestCase):\n        def test_x(self):\n            pass\n",
            # Bases that loop do not hang it.
            "tools/test_c.py": f"# {MARK} P-GIT-02\nclass A(B):\n    def test_x(self):\n        pass\n\n\n"
                               "class B(A):\n    pass\n",
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(),
                         {"P-GIT-01": ["tools/test_a.py", "tools/test_b.py"]})

    def test_python_test_cases_unittest_runs(self):
        # A base whose name only contains TestCase loads no tests, and a
        # plain TestCase never awaits an `async def` test (it passes
        # without running its body).
        files = {
            "tools/test_a.py": f"# {MARK} P-GIT-01\nclass TestCaseMixin:\n    pass\n\n\n"
                               "class T(TestCaseMixin):\n    def test_x(self):\n        pass\n",
            "tools/test_b.py": f"# {MARK} P-GIT-01\nimport unittest\n\n\nclass T(unittest.TestCase):\n"
                               "    async def test_x(self):\n        assert False\n",
            # Its marker does not count beside a test that runs either.
            "tools/test_c.py": "import unittest\n\n\nclass T(unittest.TestCase):\n    def test_runs(self):\n"
                               f"        pass\n\n    # {MARK} P-GIT-02\n    async def test_x(self):\n        pass\n",
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        files = {
            "tools/test_a.py": f"# {MARK} P-GIT-01\nimport unittest\n\n\nclass Base(unittest.IsolatedAsyncioTestCase):\n"
                               "    pass\n\n\nclass T(Base):\n    async def test_x(self):\n        pass\n",
            "tools/test_b.py": f"# {MARK} P-GIT-01\nfrom unittest import TestCase\n\n\nclass T(TestCase):\n"
                               "    def test_x(self):\n        pass\n",
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(),
                         {"P-GIT-01": ["tools/test_a.py", "tools/test_b.py"]})

    def test_rust_tests_a_cfg_removes_do_not_count(self):
        # Features: the crate's default ones are on in CI's test builds,
        # others are off. A platform cfg is on for some runner.
        manifest = CRATE + '\n[features]\ndefault = ["discord"]\ndiscord = ["dep:d", "rich"]\nrich = []\nslow = []\n'
        files = {
            "server/h7-api/Cargo.toml": manifest,
            "server/h7-api/tests/presence.rs": f'#![cfg(feature = "discord")]\n// {MARK} P-GIT-01\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/rich.rs": f'#![cfg(all(feature = "rich", unix))]\n// {MARK} P-GIT-02\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/os.rs": f'// {MARK} P-SAVER-01\n#[cfg(any(windows, target_os = "macos"))]\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/slow.rs": f'#![cfg(feature = "slow")]\n// {MARK} P-NOTIFY-01\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/fns.rs": "#[test]\nfn runs() {}\n\n"
                                          f'// {MARK} P-NOTIFY-02\n#[cfg(feature = "slow")]\n#[test]\nfn t() {{}}\n\n'
                                          f'#[cfg(not(feature = "discord"))]\n#[test]\nfn u() {{\n    // {MARK} P-NOTIFY-03\n}}\n',
            "server/h7-api/tests/mods.rs": f'mod off;\n#[cfg(feature = "slow")]\nmod gated;\nmod inner {{\n'
                                           f'    #![cfg(feature = "slow")]\n    // {MARK} P-NOTIFY-04\n    #[test]\n    fn t() {{}}\n}}\n'
                                           "#[test]\nfn runs() {}\n",
            "server/h7-api/tests/mods/off.rs": f'#![cfg(feature = "slow")]\n// {MARK} P-NOTIFY-05\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/mods/gated.rs": f'// {MARK} P-NOTIFY-06\n#[test]\nfn t() {{}}\n',
            "server/h7-api/src/lib.rs": '#[cfg(test)]\n#[cfg(feature = "slow")]\nmod tests {\n'
                                        f'    // {MARK} P-NOTIFY-07\n    #[test]\n    fn t() {{}}\n}}\n'
                                        '#[cfg(test)]\nmod more {\n    #[test]\n    fn runs() {}\n}\n',
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {
            "P-GIT-01": ["server/h7-api/tests/presence.rs"],
            "P-GIT-02": ["server/h7-api/tests/rich.rs"],
            "P-SAVER-01": ["server/h7-api/tests/os.rs"],
        })
        # No runner is both Windows and Unix; `default` is a feature that
        # is on; a cfg_attr ignore whose feature is on ignores; an unset
        # --cfg name is off.
        files = {
            "server/h7-api/Cargo.toml": manifest,
            "server/h7-api/tests/os.rs": f'#![cfg(windows)]\n// {MARK} P-GIT-01\n#[cfg(unix)]\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/arm.rs": f'#![cfg(target_os = "linux")]\n// {MARK} P-GIT-01\n'
                                          '#[cfg(target_arch = "aarch64")]\n#[test]\nfn t() {}\n',
            "server/h7-api/tests/default.rs": f'// {MARK} P-GIT-01\n#[cfg(not(feature = "default"))]\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/ignored.rs": f'// {MARK} P-GIT-01\n#[cfg_attr(feature = "discord", ignore)]\n'
                                              "#[test]\nfn t() {}\n",
            "server/h7-api/tests/os_ignored.rs": f'// {MARK} P-GIT-01\n#[test]\n#[cfg_attr(any(unix, windows), ignore = "flaky")]\n'
                                                 "fn t() {}\n",
            "server/h7-api/tests/miri.rs": f'#![cfg(miri)]\n// {MARK} P-GIT-01\n#[test]\nfn t() {{}}\n',
            # 128-bit atomics differ between targets, so a cfg on them
            # fails closed; a trailing comma still parses; a cfg that a
            # cfg_attr adds removes the item.
            "server/h7-api/tests/atomic.rs": f'// {MARK} P-GIT-01\n#[cfg(target_has_atomic = "128")]\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/no_atomic.rs": f'// {MARK} P-GIT-01\n#[cfg(all(target_os = "macos", '
                                                'not(target_has_atomic = "128")))]\n#[test]\nfn t() {}\n',
            "server/h7-api/tests/android.rs": f'// {MARK} P-GIT-01\n#[cfg(target_os = "android",)]\n#[test]\nfn t() {{}}\n',
            # .cargo/config.toml turns crt-static on for Windows; a key the
            # gate does not know stays unknown under not().
            "server/h7-api/tests/crt.rs": f'// {MARK} P-GIT-01\n#[cfg(all(windows, not(target_feature = "crt-static")))]\n'
                                          "#[test]\nfn t() {}\n",
            "server/h7-api/tests/inner.rs": f'#![cfg(any(target_os = "android",),)]\n// {MARK} P-GIT-01\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/attr.rs": f'// {MARK} P-GIT-01\n#[cfg_attr(test, cfg(any()))]\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/attr_mod.rs": f'#[cfg_attr(unix, cfg_attr(test, cfg(any())), allow(dead_code))]\n'
                                               f'#[cfg_attr(windows, cfg(any()))]\nmod m {{\n    // {MARK} P-GIT-01\n'
                                               "    #[test]\n    fn t() {}\n}\n",
            "server/h7-api/tests/attr_file.rs": f'#![cfg_attr(test, cfg(any()))]\n// {MARK} P-GIT-01\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/attr_ignore.rs": f'// {MARK} P-GIT-01\n#[cfg_attr(all(), allow(x), ignore)]\n'
                                                  "#[test]\nfn t() {}\n",
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        files = {
            "server/h7-api/Cargo.toml": manifest,
            "server/h7-api/tests/mac.rs": f'#![cfg(unix)]\n// {MARK} P-GIT-01\n#[cfg(target_os = "macos")]\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/slow.rs": f'// {MARK} P-GIT-02\n#[cfg_attr(feature = "slow", ignore)]\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/default.rs": f'#![cfg(feature = "default")]\n// {MARK} P-SAVER-01\n#[test]\nfn t() {{}}\n',
            "server/h7-api/tests/comma.rs": f'// {MARK} P-GIT-01\n#[cfg(any(unix, target_has_atomic = "128"),)]\n'
                                            '#[cfg_attr(windows, cfg(any()))]\n#[cfg_attr(test, cfg(all()))]\n#[test]\nfn t() {}\n',
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {
            "P-GIT-01": ["server/h7-api/tests/comma.rs", "server/h7-api/tests/mac.rs"],
            "P-GIT-02": ["server/h7-api/tests/slow.rs"],
            "P-SAVER-01": ["server/h7-api/tests/default.rs"],
        })

    def test_testkit_tests_count_when_the_ci_testkit_run_picks_them(self):
        # The testkit feature is off in the plain runs. The ci-testkit run
        # turns it on in h7-core and h7-server and runs only the tests its
        # filter names: binaries testkit, crash and chaos_*, and tests with
        # testkit in their names.
        manifest = CRATE + '\n[features]\ntestkit = []\n'
        gated = f'#![cfg(feature = "testkit")]\n// {MARK} P-GIT-01\n#[test]\nfn t() {{}}\n'
        files = {
            "server/h7-server/Cargo.toml": manifest,
            "server/h7-core/Cargo.toml": manifest,
            "server/h7-api/Cargo.toml": manifest,
            "server/h7-server/tests/testkit.rs": gated,
            "server/h7-server/tests/crash.rs": gated,
            "server/h7-server/tests/chaos_persist/main.rs": gated,
            "server/h7-server/tests/other.rs": gated.replace("P-GIT-01", "P-GIT-02"),
            "server/h7-server/tests/named.rs": gated.replace("P-GIT-01", "P-SAVER-01").replace("fn t(", "fn testkit_t("),
            "server/h7-api/tests/testkit.rs": gated.replace("P-GIT-01", "P-NOTIFY-01"),
            "server/h7-core/src/lib.rs": "pub mod testkit;\npub mod run;\n",
            "server/h7-core/src/testkit.rs": '#[cfg(test)]\nmod tests {\n'
                                             f'    // {MARK} P-NOTIFY-02\n    #[cfg(feature = "testkit")]\n'
                                             "    #[test]\n    fn t() {}\n}\n",
            "server/h7-core/src/run.rs": '#[cfg(test)]\nmod tests {\n'
                                         f'    // {MARK} P-NOTIFY-03\n    #[cfg(feature = "testkit")]\n'
                                         "    #[test]\n    fn t() {}\n}\n",
        }
        found = self.repo(files=files, cases=False).tests()
        self.assertEqual({rid: sorted(paths) for rid, paths in found.items()}, {
            "P-GIT-01": ["server/h7-server/tests/chaos_persist/main.rs", "server/h7-server/tests/crash.rs",
                         "server/h7-server/tests/testkit.rs"],
            "P-SAVER-01": ["server/h7-server/tests/named.rs"],
            "P-NOTIFY-02": ["server/h7-core/src/testkit.rs"],
        })
        # The filter picks single tests: a picked one does not give the
        # others in its file credit. A test name is the module path in
        # its binary and the fn name, not the file name.
        files = {
            "server/h7-server/Cargo.toml": manifest,
            "server/h7-server/tests/mixed.rs": '#![cfg(feature = "testkit")]\n#[test]\nfn testkit_smoke() {}\n\n'
                                               f'// {MARK} P-GIT-01\n#[test]\nfn git_branch() {{}}\n',
            "server/h7-server/tests/testkit_more.rs": gated,
            "server/h7-server/tests/deep/main.rs": "mod testkit_util;\n",
            "server/h7-server/tests/deep/testkit_util.rs": gated.replace("#![cfg", "#![cfg(all())]\n#[cfg")
                                                                .replace("P-GIT-01", "P-SAVER-01"),
        }
        found = self.repo(files=files, cases=False).tests()
        self.assertEqual(found, {"P-SAVER-01": ["server/h7-server/tests/deep/testkit_util.rs"]})
        # The name of an inline test module, and the modules around it,
        # are part of the test name.
        files = {
            "server/h7-core/Cargo.toml": manifest,
            "server/h7-core/src/lib.rs": "mod run;\n",
            "server/h7-core/src/run.rs": '#[cfg(test)]\nmod testkit_cases {\n    #[cfg(feature = "testkit")]\n'
                                         f'    // {MARK} P-GIT-01\n    #[test]\n    fn t() {{}}\n}}\n'
                                         'mod testkit {\n    #[cfg(test)]\n    mod cases {\n'
                                         f'        // {MARK} P-GIT-02\n        #[cfg(feature = "testkit")]\n'
                                         "        #[test]\n        fn t() {}\n    }\n}\n"
                                         '#[cfg(test)]\nmod other {\n    #[cfg(feature = "testkit")]\n'
                                         f'    // {MARK} P-SAVER-01\n    #[test]\n    fn t() {{}}\n}}\n',
        }
        found = self.repo(files=files, cases=False).tests()
        self.assertEqual(found, {"P-GIT-01": ["server/h7-core/src/run.rs"], "P-GIT-02": ["server/h7-core/src/run.rs"]})

    def test_the_testkit_run_matches_ci(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        crates = " ".join(f"-p {c.rsplit('/', 1)[1]}" for c in coverage.TESTKIT_CRATES)
        self.assertIn(f"--profile ci-testkit {crates} --features h7-server/{coverage.TESTKIT_FEATURE}", ci)
        nextest = tomllib.loads((ROOT / ".config" / "nextest.toml").read_text(encoding="utf-8"))
        self.assertEqual(nextest["profile"]["ci-testkit"]["default-filter"],
                         "binary(testkit) | binary(crash) | binary(/^chaos_/) | test(testkit)")
        self.assertEqual(coverage.TESTKIT_BINARY.pattern, r"testkit|crash|chaos_\w*")
        # The rust job's runners, and the e2e job's filter.
        rust = ci.split("\n  rust:\n", 1)[1].split("\n  tui:\n", 1)[0]
        self.assertIn(f"os: [{', '.join(coverage.PLATFORMS)}]", rust)
        self.assertIn(f'bun-test.sh "$RUNNER_TEMP/junit" e2e {coverage.E2E_FILTER}\n', ci)

    def test_a_hidden_spec_is_not_run(self):
        # ci.yml's compgen -G "tests/*.spec.luau" skips dotfiles.
        repo = self.repo(files={"plugins/git/tests/.branch.spec.luau": f"-- {MARK} P-GIT-01\n"})
        self.assertEqual(repo.tests(), {})
        self.assertFalse(coverage.is_test_file("plugins/git/tests/.branch.spec.luau"))

    def test_a_marker_must_end_at_its_ids(self):
        repo = self.repo(files={"tools/test_a.py": f"# {MARK} P-GIT-01-typo\n# {MARK} P-GIT-02x\n"
                                                   f"# {MARK} P-SAVER-01, P-GIT-03_b\n# {MARK} P-NOTIFY-01.\n"
                                                   f"# {MARK} P-NOTIFY-02 (the segment)\n"
                                                   f"# {MARK} P-NOTIFY-03, P-NOTIFY-04\n"})
        self.assertEqual(repo.tests(), {
            "P-NOTIFY-02": ["tools/test_a.py"],
            "P-NOTIFY-03": ["tools/test_a.py"],
            "P-NOTIFY-04": ["tools/test_a.py"],
        })

    def test_javascript_regular_expressions(self):
        # A backtick in a regular expression starts no template, so it
        # neither hides a later marker nor exposes one in a later template.
        repo = self.repo(files={
            "clients/tui/src/a.test.ts": f"const r = /`/;\n// {MARK} P-GIT-01\n",
            "clients/tui/src/b.test.ts": f"const r = /`/g;\nconst s = `\n// {MARK} P-GIT-02\n`;\n",
            "clients/tui/src/c.test.ts": f"if (x) return /[/`]\\//.test(y);\nconst h = a / b / c;\n"
                                         f"const t = `${{a / 2}}`;\nconst u = `${{n++ / 2}}`;\n"
                                         f"// {MARK} P-SAVER-01\n",
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-01": ["clients/tui/src/a.test.ts"],
            "P-SAVER-01": ["clients/tui/src/c.test.ts"],
        })

    def test_a_marker_inside_a_multiline_string_does_not_count(self):
        line = f"# {MARK} P-GIT-01"
        repo = self.repo(files={
            "tools/test_x.py": f'S = """\n{line}\n"""\nT = \'\'\'\n{line}\n\'\'\'\n'
                               f'U = "\\"\\\n{line}"\n# {MARK} P-NOTIFY-01\n',
            "clients/tui/a.test.ts": f"const s = `\n// {MARK} P-GIT-01\n${{`\n// {MARK} P-GIT-01\n`}}\n"
                                 f"// {MARK} P-GIT-01\n`;\n/* \" */\n// {MARK} P-NOTIFY-02\n",
            "plugins/git/tests/a.spec.luau": f"local s = [[\n-- {MARK} P-GIT-01\n]]\n"
                                             f"local t = [==[\n]]\n-- {MARK} P-GIT-01\n]==]\n"
                                             f"--[[ \" ]] -- {MARK} P-GIT-01\n-- {MARK} P-NOTIFY-03\n",
            "qa/scenarios/smoke/a.toml": f'a = """\n{line}\n"""\nb = \'\'\'\n{line}\n\'\'\'\n'
                                         f"# {MARK} P-NOTIFY-04\n",
        })
        self.assertEqual(repo.tests(), {
            "P-NOTIFY-01": ["tools/test_x.py"],
            "P-NOTIFY-02": ["clients/tui/a.test.ts"],
            "P-NOTIFY-03": ["plugins/git/tests/a.spec.luau"],
            "P-NOTIFY-04": ["qa/scenarios/smoke/a.toml"],
        })

    def test_a_marker_inside_a_block_comment_does_not_count(self):
        # A commented-out case keeps no credit, even beside a live one.
        repo = self.repo(files={
            "clients/tui/a.test.ts": f"/*\n// {MARK} P-GIT-01\ntest(\"x\", () => {{}});\n*/\n",
            "plugins/git/tests/a.spec.luau": f"--[==[\n-- {MARK} P-GIT-01\nt.it(\"x\")\n]==]\n",
            "server/h7-api/tests/a.rs": f"/*\n// {MARK} P-GIT-01\n#[test]\nfn t() {{}}\n*/\n",
            "server/h7-api/Cargo.toml": CRATE,
        })
        self.assertEqual(repo.tests(), {})

    def test_out_of_line_test_modules_by_their_declaration(self):
        repo = self.repo(files={
            "server/h7-core/src/lib.rs": "pub mod agents;\n#[cfg(test)]\nmod backend_tests;\nmod home;\n",
            "server/h7-core/src/backend_tests.rs": f"// {MARK} P-GIT-01\nmod fixtures;\n",
            "server/h7-core/src/backend_tests/fixtures.rs": f"// {MARK} P-GIT-02\n",
            "server/h7-core/src/home.rs": f"// {MARK} P-SAVER-01\n",
            "server/h7-core/src/agents/mod.rs": '#[cfg(test)]\n#[path = "agents_check.rs"]\nmod check;\n'
                                                "#[cfg(test)]\nmod tests {\n    mod deep;\n}\n",
            "server/h7-core/src/agents/agents_check.rs": f"// {MARK} P-NOTIFY-01\n",
            "server/h7-core/src/agents/tests/deep.rs": f"// {MARK} P-NOTIFY-02\n",
            # Only a declaration in code counts, not one in a comment.
            "server/h7-core/src/x.rs": "// #[cfg(test)] mod y;\n",
            "server/h7-core/src/x/y.rs": f"// {MARK} P-NOTIFY-03\n",
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-01": ["server/h7-core/src/backend_tests.rs"],
            "P-GIT-02": ["server/h7-core/src/backend_tests/fixtures.rs"],
            "P-NOTIFY-01": ["server/h7-core/src/agents/agents_check.rs"],
            "P-NOTIFY-02": ["server/h7-core/src/agents/tests/deep.rs"],
        })

    def test_only_rust_files_a_crate_root_reaches_count(self):
        # Cargo compiles the files `mod` items reach from a crate's roots;
        # a test module in any other file never runs.
        test_mod = f"#[cfg(test)]\nmod tests {{\n    // {MARK} P-GIT-01\n    #[test]\n    fn t() {{}}\n}}\n"
        repo = self.repo(files={
            "server/h7-api/src/lib.rs": "pub fn f() {}\n",
            "server/h7-api/src/net.rs": "#[cfg(test)]\nmod tests;\n" + test_mod,
            "server/h7-api/src/net/tests.rs": f"// {MARK} P-GIT-02\n",
            "server/h7-core/src/orphan/mod.rs": test_mod,
            "server/h7-server/src/main.rs": "mod cli;\n",
            "server/h7-server/src/cli.rs": f"#[cfg(test)]\nmod t {{\n    // {MARK} P-SAVER-01\n    #[test]\n    fn t() {{}}\n}}\n",
            "server/h7-server/src/bin/tool.rs": f"#[cfg(test)]\nmod t {{\n    // {MARK} P-NOTIFY-01\n    #[test]\n    fn t() {{}}\n}}\n",
            "server/h7-server/src/bin/big/main.rs": "#[cfg(test)]\nmod checks;\n",
            "server/h7-server/src/bin/big/checks.rs": f"// {MARK} P-NOTIFY-02\n",
        })
        self.assertEqual(repo.tests(), {
            "P-SAVER-01": ["server/h7-server/src/cli.rs"],
            "P-NOTIFY-01": ["server/h7-server/src/bin/tool.rs"],
            "P-NOTIFY-02": ["server/h7-server/src/bin/big/checks.rs"],
        })
        # A manifest's target paths are roots too.
        repo = self.repo(files={
            "server/h7-api/Cargo.toml": CRATE + '\n[lib]\npath = "lib/api.rs"\n\n[[test]]\nname = "e"\npath = "e2e/run.rs"\n',
            "server/h7-api/lib/api.rs": f"#[cfg(test)]\nmod t {{\n    // {MARK} P-GIT-01\n    #[test]\n    fn t() {{}}\n}}\n",
            "server/h7-api/e2e/run.rs": f"// {MARK} P-GIT-02\n",
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-01": ["server/h7-api/lib/api.rs"],
            "P-GIT-02": ["server/h7-api/e2e/run.rs"],
        })

    def test_cargo_builds_only_the_targets_its_rules_select(self):
        # autotests = false finds no tests/ files; required-features off,
        # harness = false and test = false build no test cases.
        case = f"// {MARK} P-GIT-01\n#[test]\nfn t() {{}}\n"
        unit = f"#[cfg(test)]\nmod t {{\n    // {MARK} P-GIT-01\n    #[test]\n    fn t() {{}}\n}}\n"
        files = {
            "server/h7-api/Cargo.toml": '[package]\nname = "x"\nautotests = false\n',
            "server/h7-api/tests/a.rs": case,
            "server/h7-core/Cargo.toml": CRATE + '\n[features]\nslow = []\n\n[[test]]\nname = "a"\n'
                                         'required-features = ["slow"]\n\n[[test]]\nname = "b"\nharness = false\n\n'
                                         '[[bin]]\nname = "tool"\nrequired-features = ["slow"]\n\n'
                                         '[[bin]]\nname = "fuzz"\ntest = false\n\n[lib]\ntest = false\n',
            "server/h7-core/tests/a.rs": case,
            "server/h7-core/tests/b/main.rs": case,
            "server/h7-core/src/bin/tool.rs": unit,
            "server/h7-core/src/bin/fuzz/main.rs": unit,
            "server/h7-core/src/lib.rs": unit,
            "server/h7-server/Cargo.toml": '[package]\nname = "x"\nautobins = false\nautolib = false\n',
            "server/h7-server/src/main.rs": unit,
            "server/h7-server/src/lib.rs": unit,
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(), {})
        # A [[test]] table names a file autotests would not find, and a
        # required feature that is on (by default) builds it.
        files = {
            "server/h7-api/Cargo.toml": '[package]\nname = "x"\nautotests = false\n\n[[test]]\nname = "a"\n',
            "server/h7-api/tests/a.rs": case,
            "server/h7-core/Cargo.toml": CRATE + '\n[features]\ndefault = ["slow"]\nslow = []\n\n[[test]]\n'
                                         'name = "a"\nrequired-features = ["slow"]\n',
            "server/h7-core/tests/a.rs": case,
        }
        self.assertEqual(self.repo(files=files, cases=False).tests(),
                         {"P-GIT-01": ["server/h7-api/tests/a.rs", "server/h7-core/tests/a.rs"]})

    def test_a_module_file_holds_its_modules_in_its_own_folder(self):
        # Only a crate root and mod.rs keep their modules beside them; a
        # file under a tests/ folder is no root unless it is a target.
        repo = self.repo(files={
            "server/h7-api/src/lib.rs": "#[cfg(test)]\nmod tests;\n",
            "server/h7-api/src/tests.rs": "mod branch;\n",
            "server/h7-api/src/tests/branch.rs": "mod nested;\n",
            "server/h7-api/src/tests/branch/nested.rs": f"// {MARK} P-GIT-01\n",
            "server/h7-api/src/tests/nested.rs": f"// {MARK} P-GIT-02\n",
            "server/h7-core/tests/a.rs": "mod common;\n",
            "server/h7-core/tests/common.rs": "mod helpers;\n",
            "server/h7-core/tests/common/helpers.rs": f"// {MARK} P-SAVER-01\n",
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-01": ["server/h7-api/src/tests/branch/nested.rs"],
            "P-SAVER-01": ["server/h7-core/tests/common/helpers.rs"],
        })

    def test_braces_in_strings_comments_and_chars_do_not_end_a_test_module(self):
        lib = (
            "#[cfg(test)]\nmod tests {\n"
            '    fn a() { assert_eq!(f("a{}b"), "}{}abc}"); }\n'
            '    fn b() { let r = r#"}}"#; let c = \'}\'; let d = \'\\\'\'; let e = b"}"; }\n'
            "    // a } in a comment\n"
            "    /* } /* nested } */ } */\n"
            "    fn c<'a>(x: &'a str) -> &'a str { x }\n"
            "    #[test]\n    fn d() {}\n"
            f"    // {MARK} P-GIT-01\n"
            "}\n"
            f"// {MARK} P-GIT-02\n"
        )
        repo = self.repo(files={"server/h7-api/src/lib.rs": lib})
        self.assertEqual(repo.tests(), {"P-GIT-01": ["server/h7-api/src/lib.rs"]})

    def test_rust_module_paths_follow_inline_modules_and_attributes(self):
        repo = self.repo(files={
            # A test module inside an inline production module.
            "server/h7-api/src/lib.rs": "mod api;\nmod net {\n    #[cfg(test)]\n    mod api;\n}\n"
                                        '#[path = "real.rs"]\n#[cfg(test)]\nmod cases;\n',
            "server/h7-api/src/api.rs": f"// {MARK} P-GIT-01\n",
            "server/h7-api/src/net/api.rs": f"// {MARK} P-GIT-02\n",
            "server/h7-api/src/real.rs": f"// {MARK} P-SAVER-01\n",
            "server/h7-api/src/cases.rs": f"// {MARK} P-NOTIFY-01\n",
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-02": ["server/h7-api/src/net/api.rs"],
            "P-SAVER-01": ["server/h7-api/src/real.rs"],
        })
        # A path a cfg_attr sets, on each platform: never the default file.
        repo = self.repo(files={
            "server/h7-api/tests/t/main.rs": '#[cfg_attr(windows, path = "win_cases.rs")]\n'
                                             '#[cfg_attr(unix, path = "unix_cases.rs")]\nmod cases;\n',
            "server/h7-api/tests/t/cases.rs": f"// {MARK} P-GIT-01\n",
            "server/h7-api/tests/t/win_cases.rs": f"// {MARK} P-GIT-02\n",
            "server/h7-api/tests/t/unix_cases.rs": f"// {MARK} P-SAVER-01\n",
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-02": ["server/h7-api/tests/t/win_cases.rs"],
            "P-SAVER-01": ["server/h7-api/tests/t/unix_cases.rs"],
        })

    def test_a_test_module_under_a_platform_cfg(self):
        # `cfg(all(test, windows))` is a test module the Windows run builds.
        repo = self.repo(files={
            "server/h7-api/src/lib.rs": "#[cfg(all(test, windows))]\nmod tests {\n"
                                        f"    // {MARK} P-GIT-01\n    #[test]\n    fn t() {{}}\n}}\n"
                                        "#[cfg(all(test, target_os = \"android\"))]\nmod off {\n"
                                        f"    // {MARK} P-GIT-02\n    #[test]\n    fn t() {{}}\n}}\n"
                                        "#[cfg(any(test, feature = \"x\"))]\nmod both {\n"
                                        f"    // {MARK} P-SAVER-01\n    #[test]\n    fn t() {{}}\n}}\n"
                                        "#[cfg(all(test, unix))]\nmod cases;\n",
            "server/h7-api/src/cases.rs": f"// {MARK} P-NOTIFY-01\n#[test]\nfn t() {{}}\n",
        }, cases=False)
        self.assertEqual(repo.tests(), {
            "P-GIT-01": ["server/h7-api/src/lib.rs"],
            "P-NOTIFY-01": ["server/h7-api/src/cases.rs"],
        })

    def test_a_marker_inside_a_rust_string_does_not_count(self):
        raw = 'r#"\n' + f"// {MARK} P-GIT-01\n" + '"#'
        repo = self.repo(files={
            "server/h7-api/src/lib.rs": "#[cfg(test)]\nmod tests;\nmod x;\n",
            "server/h7-api/src/tests.rs": f"const S: &str = {raw};\n// {MARK} P-GIT-02\n",
            "server/h7-api/src/x.rs": '#[cfg(test)]\nmod tests {\n    const C: &CStr = cr#"}"#;\n'
                                      f'    const D: &CStr = c"}}";\n    // {MARK} P-SAVER-01\n    #[test]\n    fn t() {{}}\n}}\n',
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-02": ["server/h7-api/src/tests.rs"],
            "P-SAVER-01": ["server/h7-api/src/x.rs"],
        })

    def test_a_byte_order_mark_does_not_hide_a_marker(self):
        repo = self.repo(files={"plugins/git/tests/a.spec.luau": f"\ufeff-- {MARK} P-GIT-01\n"})
        self.assertEqual(repo.tests(), {"P-GIT-01": ["plugins/git/tests/a.spec.luau"]})


class CheckLedgerTest(RepoCase):
    def test_a_good_ledger_passes(self):
        repo = self.repo()
        self.assertEqual(coverage.check_ledger(repo.ledger(), repo.tests()), [])

    def test_duplicate_ids_fail(self):
        repo = self.repo(LEDGER + """
[[rows]]
id = "P-GIT-01"
area = "git"
given = ""
when = ""
then = "again"
status = "open"
prs = []
""")
        problems = coverage.check_ledger(repo.ledger(), repo.tests())
        self.assertEqual(problems, ["P-GIT-01: listed twice"])

    def test_the_id_must_match_the_area(self):
        repo = self.repo(LEDGER.replace('id = "P-SAVER-01"', 'id = "P-GIT-09"'))
        problems = coverage.check_ledger(repo.ledger(), repo.tests())
        self.assertEqual(problems, ['P-GIT-09: the id does not match area "saver" (P-SAVER-NN)'])

    def test_an_unknown_area_fails(self):
        repo = self.repo(LEDGER.replace('area = "saver"', 'area = "nope"').replace("P-SAVER-01", "P-NOPE-01"))
        problems = coverage.check_ledger(repo.ledger(), repo.tests())
        self.assertEqual(problems, ['P-NOPE-01: area "nope" has no [areas.nope] table'])

    def test_missing_and_unknown_fields_fail(self):
        repo = self.repo(LEDGER.replace('then = "the Game of Life screen"\n', 'colour = "red"\n'))
        problems = coverage.check_ledger(repo.ledger(), repo.tests())
        self.assertEqual(problems, ["P-SAVER-01: missing field then", "P-SAVER-01: unknown field colour"])

    def test_text_fields_are_strings_and_new_is_a_boolean(self):
        repo = self.repo(LEDGER.replace('given = "a repo on main"', "given = 42")
                         .replace('then = "the segment says main"', "then = false")
                         .replace("new = true", 'new = "no"\nnote = 3\nwhen = []', 1)
                         .replace('when = "open"\n', ""))
        problems = coverage.check_ledger(repo.ledger(), repo.tests())
        self.assertEqual(problems, ["P-GIT-01: given must be a string", "P-GIT-01: then must be a string",
                                    "P-GIT-02: when must be a string", "P-GIT-02: note must be a string",
                                    "P-GIT-02: new must be true or false"])

    def test_bad_status_and_prs_fail(self):
        repo = self.repo(LEDGER.replace('status = "open"\nprs = []\n\n[[rows]]\nid = "P-GIT-02"',
                                        'status = "maybe"\nprs = ["#3"]\n\n[[rows]]\nid = "P-GIT-02"'))
        problems = coverage.check_ledger(repo.ledger(), repo.tests())
        self.assertEqual(problems, ['P-GIT-01: status must be "open" or "done", not "maybe"',
                                    "P-GIT-01: prs must be a list of pull request numbers"])

    def test_a_done_row_needs_a_pr_and_a_test(self):
        done = LEDGER.replace('status = "open"\nprs = []\n\n[[rows]]\nid = "P-GIT-02"',
                              'status = "done"\nprs = []\n\n[[rows]]\nid = "P-GIT-02"')
        repo = self.repo(done)
        problems = coverage.check_ledger(repo.ledger(), repo.tests())
        self.assertEqual(problems, ["P-GIT-01: done, but prs is empty",
                                    f"P-GIT-01: done, but no test names it (a `{MARK} P-GIT-01` comment)"])
        repo = self.repo(done.replace('status = "done"\nprs = []', 'status = "done"\nprs = [12]'),
                         files={"plugins/git/tests/t.spec.luau": f"-- {MARK} P-GIT-01\n"})
        self.assertEqual(coverage.check_ledger(repo.ledger(), repo.tests()), [])

    def test_an_area_needs_v1_paths(self):
        repo = self.repo(LEDGER.replace('v1 = ["plugin-registry/saver/"]', "v1 = []"))
        problems = coverage.check_ledger(repo.ledger(), repo.tests())
        self.assertEqual(problems, ["[areas.saver]: v1 must list the area's v1 code paths"])


class ParityLinesTest(unittest.TestCase):
    def test_reads_ids_from_parity_lines(self):
        body = "Ports git.\n\nParity: P-GIT-01, P-GIT-02\nParity: P-SAVER-01\n"
        self.assertEqual(coverage.parity_ids(body), (["P-GIT-01", "P-GIT-02", "P-SAVER-01"], []))

    def test_ignores_other_lines_and_reports_junk(self):
        body = "No parity: here\r\n  Parity: P-GIT-01 P-GIT-02,, git\r\n"
        self.assertEqual(coverage.parity_ids(body), (["P-GIT-01", "P-GIT-02"], ["git"]))

    def test_an_empty_body(self):
        self.assertEqual(coverage.parity_ids(""), ([], []))


# P-GIT-01 done in pull request 5, with a test.
GIT_01_DONE = LEDGER.replace('status = "open"\nprs = []\n\n[[rows]]\nid = "P-GIT-02"',
                             'status = "done"\nprs = [5]\n\n[[rows]]\nid = "P-GIT-02"')
GIT_01_TEST = {"plugins/git/tests/t.spec.luau": f"-- {MARK} P-GIT-01\n"}


class CheckPrTest(RepoCase):
    def test_ticked_rows_must_exist_and_be_done(self):
        repo = self.repo(GIT_01_DONE, files=GIT_01_TEST)
        problems, ticked = coverage.check_pr(repo.ledger(), repo.tests(),
                                             "Parity: P-GIT-01, P-GIT-02, P-GIT-99, junk", [])
        self.assertEqual(ticked, ["P-GIT-01", "P-GIT-02", "P-GIT-99"])
        self.assertEqual(problems, [
            'Parity line: "junk" is not a row id (P-AREA-NN)',
            'P-GIT-02: ticked, but its status in the ledger is not "done"',
            "P-GIT-99: ticked, but the ledger has no such row",
        ])

    def test_a_ticked_row_with_a_test_but_open_fails(self):
        repo = self.repo(files=GIT_01_TEST)
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "Parity: P-GIT-01", [])
        self.assertEqual(problems, ['P-GIT-01: ticked, but its status in the ledger is not "done"'])

    def test_a_ticked_row_must_list_the_pr(self):
        repo = self.repo(GIT_01_DONE, files=GIT_01_TEST)
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "Parity: P-GIT-01", [], pr=5)
        self.assertEqual(problems, [])
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "Parity: P-GIT-01", [], pr=6)
        self.assertEqual(problems, ["P-GIT-01: ticked, but its prs in the ledger do not list 6"])

    def test_a_branch_merge_skips_the_tick_rules(self):
        # v2 into staging: every row done by other pull requests, an empty
        # description, and the merge is pull request 900.
        base = self.repo()
        done = LEDGER.replace('status = "open"\nprs = []', 'status = "done"\nprs = [5]')
        files = {"plugins/git/tests/t.spec.luau": f"-- {MARK} P-GIT-01, P-GIT-02, P-SAVER-01\n"}
        head = self.repo(done, files)
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "", [], base=base.ledger(), pr=900)
        self.assertEqual(len(problems), 3)
        self.assertTrue(all("marked done, but no `Parity:` line" in p for p in problems), problems)
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "Parity: P-GIT-01", [],
                                        base=base.ledger(), pr=900)
        self.assertIn("P-GIT-01: ticked, but its prs in the ledger do not list 900", problems)
        for body in ["", "Parity: P-GIT-01, P-GIT-02, P-SAVER-01"]:
            problems, _ = coverage.check_pr(head.ledger(), head.tests(), body, [], base=base.ledger(),
                                            pr=900, merge=True)
            self.assertEqual(problems, [])
        # A release into master, which has no ledger.
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "", [], base={}, pr=901, merge=True)
        self.assertEqual(problems, [])
        # The other rules still hold: the ledger, and deleting open v1 code.
        problems, _ = coverage.check_pr(base.ledger(), base.tests(), "", ["plugin-registry/git/init.luau"],
                                        base=base.ledger(), pr=900, merge=True)
        self.assertEqual(problems, ["plugin-registry/git/init.luau: deletes v1 code of area git, "
                                    "which has rows that are not done: P-GIT-01, P-GIT-02"])
        bad = self.repo(done.replace('status = "done"', 'status = "nah"', 1), files)
        problems, _ = coverage.check_pr(bad.ledger(), bad.tests(), "", [], base=base.ledger(), merge=True)
        self.assertEqual(problems, ['P-GIT-01: status must be "open" or "done", not "nah"'])

    def test_deleting_v1_code_with_unticked_rows_fails(self):
        repo = self.repo()
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "", ["plugin-registry/git/init.luau"])
        self.assertEqual(problems, [
            "plugin-registry/git/init.luau: deletes v1 code of area git, "
            "which has rows that are not done: P-GIT-01, P-GIT-02",
        ])

    def test_deleting_v1_code_passes_when_its_rows_are_done(self):
        ledger = GIT_01_DONE.replace('status = "open"\nprs = []', 'status = "done"\nprs = [6]', 1)
        repo = self.repo(ledger, files={"plugins/git/tests/t.spec.luau": f"-- {MARK} P-GIT-01, P-GIT-02\n"})
        base = self.repo(GIT_01_DONE).ledger()
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "Parity: P-GIT-02",
                                        ["plugin-registry/git/init.luau", "docs/old.md"], base=base, pr=6)
        self.assertEqual(problems, [])

    def test_renaming_v1_code_away_counts_as_deleting_it(self):
        repo = self.repo()
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "", [],
                                        [("plugin-registry/git/init.luau", "attic/git.luau")])
        self.assertEqual(problems, [
            "plugin-registry/git/init.luau: deletes v1 code of area git, "
            "which has rows that are not done: P-GIT-01, P-GIT-02",
        ])

    def test_renames_between_v1_paths_and_elsewhere_pass(self):
        # M9.1 moves plugin-registry/ to plugins/ and lists both as v1.
        repo = self.repo(LEDGER.replace('v1 = ["plugin-registry/git/"]',
                                        'v1 = ["plugin-registry/git/", "plugins/git/"]'))
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "", [], [
            ("plugin-registry/git/init.luau", "plugins/git/init.luau"),
            ("docs/a.md", "docs/b.md"),
            ("attic/x.luau", "plugin-registry/git/x.luau"),
        ])
        self.assertEqual(problems, [])

    def test_the_base_ledger_still_protects_dropped_v1_paths(self):
        base = self.repo().ledger()
        # The pull request points git's v1 at another folder and drops its rows.
        moved = LEDGER.replace('v1 = ["plugin-registry/git/"]', 'v1 = ["elsewhere/"]')
        head = self.repo(moved.split('[[rows]]\nid = "P-GIT-01"')[0]
                         + '[[rows]]\nid = "P-SAVER-01"' + moved.split('id = "P-SAVER-01"')[1])
        self.assertEqual([r["id"] for r in head.ledger()["rows"]], ["P-SAVER-01"])
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "",
                                        ["plugin-registry/git/init.luau"], base=base)
        open_git = "area git has rows that are not done: P-GIT-01, P-GIT-02"
        dropped = "dropped, but the base branch's ledger has it (rows are never removed)"
        self.assertEqual(problems, [
            f"P-GIT-01: {dropped}",
            f"P-GIT-02: {dropped}",
            f"[areas.git]: drops v1 path plugin-registry/git/, but {open_git}",
            "plugin-registry/git/init.luau: deletes v1 code of area git, "
            "which has rows that are not done: P-GIT-01, P-GIT-02",
        ])
        # Without the base ledger the head alone lets it through.
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "", ["plugin-registry/git/init.luau"])
        self.assertEqual(problems, [])

    def test_the_base_ledger_still_protects_dropped_areas(self):
        base = self.repo().ledger()
        head = self.repo(LEDGER.replace('[areas.saver]\nv1 = ["plugin-registry/saver/"]\n', "")
                         .split('[[rows]]\nid = "P-SAVER-01"')[0])
        self.assertNotIn("saver", head.ledger()["areas"])
        self.assertEqual(coverage.check_ledger(head.ledger(), head.tests()), [])
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "",
                                        ["plugin-registry/saver/init.luau"], base=base)
        self.assertEqual(problems, [
            "P-SAVER-01: dropped, but the base branch's ledger has it (rows are never removed)",
            "[areas.saver]: removed, but area saver has rows that are not done: P-SAVER-01",
            "plugin-registry/saver/init.luau: deletes v1 code of area saver, "
            "which has rows that are not done: P-SAVER-01",
        ])

    def test_a_row_marked_done_must_be_ticked_with_the_pr(self):
        # The git rows done, no Parity line, and git's v1 code deleted.
        both = GIT_01_DONE.replace('status = "open"\nprs = []', 'status = "done"\nprs = [1]', 1)
        repo = self.repo(both, files={"plugins/git/tests/t.spec.luau": f"-- {MARK} P-GIT-01, P-GIT-02\n"})
        base = self.repo().ledger()
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "",
                                        ["plugin-registry/git/init.luau"], base=base, pr=695)
        self.assertEqual(problems, [
            "P-GIT-01: marked done, but no `Parity:` line in the description ticks it",
            "P-GIT-02: marked done, but no `Parity:` line in the description ticks it",
        ])
        # Ticked, they must list the pull request.
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "Parity: P-GIT-01, P-GIT-02",
                                        [], base=base, pr=695)
        self.assertEqual(problems, ["P-GIT-01: ticked, but its prs in the ledger do not list 695",
                                    "P-GIT-02: ticked, but its prs in the ledger do not list 695"])
        # Rows done in the base need no tick; with no base ledger every done
        # row is new.
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "Parity: P-GIT-02",
                                        [], base=self.repo(GIT_01_DONE).ledger(), pr=1)
        self.assertEqual(problems, [])
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "Parity: P-GIT-02", [], pr=1)
        self.assertEqual(problems, ["P-GIT-01: marked done, but no `Parity:` line in the description ticks it"])

    def test_an_open_area_keeps_its_v1_paths_and_rows(self):
        base = self.repo(LEDGER.replace('v1 = ["plugin-registry/git/"]',
                                        'v1 = ["plugin-registry/git/", "plugin-registry/gitx/"]')).ledger()
        open_git = "area git has rows that are not done: P-GIT-01, P-GIT-02"
        # Dropping a v1 path, with no deletion yet.
        head = self.repo()
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "", [], base=base)
        self.assertEqual(problems, [f"[areas.git]: drops v1 path plugin-registry/gitx/, but {open_git}"])
        # Dropping a row.
        head = self.repo(LEDGER.replace('v1 = ["plugin-registry/git/"]',
                                        'v1 = ["plugin-registry/git/", "plugin-registry/gitx/"]')
                         .replace('[[rows]]\nid = "P-GIT-02"\narea = "git"', '[[rows]]\nid = "P-SAVER-02"\narea = "saver"'))
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "", [], base=base)
        self.assertEqual(problems, ["P-GIT-02: dropped, but the base branch's ledger has it (rows are never removed)"])
        # Moving a row to another area.
        head = self.repo(LEDGER.replace('v1 = ["plugin-registry/git/"]',
                                        'v1 = ["plugin-registry/git/", "plugin-registry/gitx/"]')
                         .replace('[[rows]]\nid = "P-GIT-02"\narea = "git"', '[[rows]]\nid = "P-GIT-02"\narea = "saver"'))
        problems, _ = coverage.check_pr(head.ledger(), {}, "", [], base=base)
        self.assertIn(f"P-GIT-02: removed from area git, but {open_git}", problems)
        # Adding a v1 path, or rewording a row, is fine.
        head = self.repo(LEDGER.replace('v1 = ["plugin-registry/git/"]',
                                        'v1 = ["plugin-registry/git/", "plugin-registry/gitx", "plugins/git/"]')
                         .replace("the segment says main", "the status bar says main"))
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "", [], base=base)
        self.assertEqual(problems, [])

    def test_a_finished_area_may_drop_its_v1_paths(self):
        # M8.9 deletes sparkle/ once motion is done.
        done = LEDGER.replace('id = "P-SAVER-01"\narea = "saver"\ngiven = "5 idle minutes"\nwhen = ""\n'
                            'then = "the Game of Life screen"\nstatus = "open"\nprs = []',
                            'id = "P-SAVER-01"\narea = "saver"\ngiven = "5 idle minutes"\nwhen = ""\n'
                            'then = "the Game of Life screen"\nstatus = "done"\nprs = [5]')
        files = {"plugins/git/tests/t.spec.luau": f"-- {MARK} P-SAVER-01\n"}
        base = self.repo(done, files).ledger()
        head = self.repo(done.replace('v1 = ["plugin-registry/saver/"]', 'v1 = ["plugins/saver/"]'), files)
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "", ["plugin-registry/saver/init.luau"],
                                        base=base)
        self.assertEqual(problems, [])
        # Its last v1 path too (an open area may not: test_an_area_needs_v1_paths).
        head = self.repo(done.replace('v1 = ["plugin-registry/saver/"]', "v1 = []"), files)
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "", ["plugin-registry/saver/init.luau"],
                                        base=base)
        self.assertEqual(problems, [])
        # Its done rows stay, or a later pull request could drop their
        # tests (spec §22.1, the M10.2 gate).
        head = self.repo(done.replace('v1 = ["plugin-registry/saver/"]', 'v1 = ["plugins/saver/"]')
                         .split('[[rows]]\nid = "P-SAVER-01"')[0], files)
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "", [], base=base)
        self.assertEqual(problems, ["P-SAVER-01: dropped, but the base branch's ledger has it (rows are never removed)"])

    def test_a_done_row_stays_done_with_its_prs(self):
        # P-GIT-01 is done in the base (pull request 5). Reopening it, or
        # dropping 5 from its prs, would let its test go.
        base = self.repo(GIT_01_DONE, files=GIT_01_TEST).ledger()
        reopened = self.repo(LEDGER)
        problems, _ = coverage.check_pr(reopened.ledger(), reopened.tests(), "", [], base=base, pr=7)
        self.assertEqual(problems, ["P-GIT-01: done in the base branch, but not here (a done row stays done)",
                                    "P-GIT-01: drops pull requests 5 from prs, which the base branch's ledger lists"])
        # A branch merge may not either.
        problems, _ = coverage.check_pr(reopened.ledger(), reopened.tests(), "", [], base=base, pr=7, merge=True)
        self.assertIn("P-GIT-01: done in the base branch, but not here (a done row stays done)", problems)
        moved = self.repo(GIT_01_DONE.replace("prs = [5]", "prs = [7]"), files=GIT_01_TEST)
        problems, _ = coverage.check_pr(moved.ledger(), moved.tests(), "Parity: P-GIT-01", [], base=base, pr=7)
        self.assertEqual(problems, ["P-GIT-01: drops pull requests 5 from prs, which the base branch's ledger lists"])
        # Adding this pull request to its prs is fine when it ticks the row.
        more = self.repo(GIT_01_DONE.replace("prs = [5]", "prs = [5, 7]"), files=GIT_01_TEST)
        problems, _ = coverage.check_pr(more.ledger(), more.tests(), "Parity: P-GIT-01", [], base=base, pr=7)
        self.assertEqual(problems, [])
        # Not without a `Parity:` line, nor another pull request's number.
        problems, _ = coverage.check_pr(more.ledger(), more.tests(), "", [], base=base, pr=7)
        self.assertEqual(problems, ["P-GIT-01: adds pull requests 7 to prs, "
                                    "but no `Parity:` line in the description ticks it"])
        other = self.repo(GIT_01_DONE.replace("prs = [5]", "prs = [5, 7, 9]"), files=GIT_01_TEST)
        problems, _ = coverage.check_pr(other.ledger(), other.tests(), "Parity: P-GIT-01", [], base=base, pr=7)
        self.assertEqual(problems, ["P-GIT-01: adds pull requests 9 to prs; a pull request adds only its own number (7)"])
        # A branch merge brings other pull requests' numbers.
        problems, _ = coverage.check_pr(other.ledger(), other.tests(), "", [], base=base, pr=7, merge=True)
        self.assertEqual(problems, [])

    def test_a_rename_into_another_area_counts_as_deleting_it(self):
        # fork is done; git is not.
        ledger = LEDGER.replace('[areas.saver]', '[areas.fork]\nv1 = ["plugin-registry/fork/"]\n\n[areas.saver]')
        repo = self.repo(ledger)
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "", [],
                                        [("plugin-registry/git/init.luau", "plugin-registry/fork/git.luau")])
        self.assertEqual(problems, [
            "plugin-registry/git/init.luau: deletes v1 code of area git, "
            "which has rows that are not done: P-GIT-01, P-GIT-02",
        ])

    def test_windows_paths_and_byte_order_marks(self):
        self.assertEqual(coverage.parity_ids("\ufeffParity: P-GIT-01"), (["P-GIT-01"], []))
        repo = self.repo()
        # Paths people write: Windows separators and a leading ./.
        repo.write("removed", "plugin-registry\\git\\init.luau\n")
        repo.write("renamed", ".\\plugin-registry\\saver\\a.luau\tattic\\a.luau\n")
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "",
                                        coverage.read_lines(repo.root / "removed"),
                                        coverage.read_renames(repo.root / "renamed"))
        self.assertEqual(problems, [
            "plugin-registry/git/init.luau: deletes v1 code of area git, "
            "which has rows that are not done: P-GIT-01, P-GIT-02",
            "plugin-registry/saver/a.luau: deletes v1 code of area saver, "
            "which has rows that are not done: P-SAVER-01",
        ])

    def test_git_paths_are_kept_exactly(self):
        # A leading space or a backslash is part of a name git gives: a
        # rename to " plugin-registry/git/init.luau" leaves the v1 paths.
        repo = self.repo()
        repo.write("diff", "R100\0plugin-registry/git/init.luau\0 plugin-registry/git/init.luau\0"
                           "D\0 plugin-registry/saver/a.luau\0D\0plugin-registry\\saver\\b.luau\0")
        removed, renamed = coverage.read_name_status(repo.root / "diff")
        self.assertEqual(removed, [" plugin-registry/saver/a.luau", "plugin-registry\\saver\\b.luau"])
        self.assertEqual(renamed, [("plugin-registry/git/init.luau", " plugin-registry/git/init.luau")])
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "", removed, renamed)
        self.assertEqual(problems, [
            "plugin-registry/git/init.luau: deletes v1 code of area git, "
            "which has rows that are not done: P-GIT-01, P-GIT-02",
        ])
        # A carriage return stays, and a name that is not UTF-8 still reads.
        (repo.root / "diff").write_bytes(b"D\0a\rb.luau\0D\0plugin-registry/git/\xff.luau\0")
        removed, _ = coverage.read_name_status(repo.root / "diff")
        self.assertEqual(removed, ["a\rb.luau", "plugin-registry/git/\udcff.luau"])

    def test_a_row_without_an_id_is_a_ledger_problem(self):
        base = self.repo().ledger()
        head = self.repo(LEDGER.replace('id = "P-GIT-02"\n', "", 1))
        problems, _ = coverage.check_pr(head.ledger(), head.tests(), "", [], base=base)
        self.assertIn("?: missing field id", problems)

    def test_deleting_other_code_passes(self):
        repo = self.repo()
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "",
                                        ["plugin-registry/search/init.luau", "plugin-registry/gitx/a.luau"])
        self.assertEqual(problems, [])

    def test_ledger_problems_fail_the_pr(self):
        repo = self.repo(LEDGER.replace('status = "open"', 'status = "nah"', 1))
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "", [])
        self.assertEqual(len(problems), 1)
        self.assertIn("status", problems[0])


class ReportTest(RepoCase):
    def test_counts_done_rows_per_area(self):
        ledger = LEDGER.replace('status = "open"\nprs = []', 'status = "done"\nprs = [5]', 1)
        repo = self.repo(ledger, files={"plugins/git/tests/t.spec.luau": f"-- {MARK} P-GIT-01\n"})
        text = coverage.report(repo.ledger())
        self.assertIn("| git | 1 | 2 | 50% |", text)
        self.assertIn("| saver | 0 | 1 | 0% |", text)
        self.assertIn("| all | 1 | 3 | 33% |", text)


class MainTest(RepoCase):
    def setUp(self):
        # CI sets it; these runs must not append to the real summary.
        env = mock.patch.dict(os.environ)
        env.start()
        self.addCleanup(env.stop)
        os.environ.pop("GITHUB_STEP_SUMMARY", None)

    def run_main(self, *args):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            code = coverage.main(list(args))
        return code, out.getvalue()

    def test_check(self):
        repo = self.repo()
        self.assertEqual(self.run_main("check", "--root", str(repo.root))[0], 0)
        bad = self.repo(LEDGER.replace('status = "open"', 'status = "nah"', 1))
        code, out = self.run_main("check", "--root", str(bad.root))
        self.assertEqual(code, 1)
        self.assertIn("::error title=parity::P-GIT-01: status", out)

    def test_pr(self):
        repo = self.repo(GIT_01_DONE, files=GIT_01_TEST)
        repo.write("body", "Parity: P-GIT-01\n")
        repo.write("removed", "")
        args = ["pr", "--root", str(repo.root), "--body", str(repo.root / "body"),
                "--removed", str(repo.root / "removed")]
        code, out = self.run_main(*args, "--pr", "5")
        self.assertEqual(code, 0, out)
        self.assertIn("P-GIT-01", out)
        code, out = self.run_main(*args, "--pr", "7")
        self.assertEqual(code, 1)
        self.assertIn("do not list 7", out)
        repo.write("removed", "plugin-registry/saver/init.luau\n")
        code, out = self.run_main(*args)
        self.assertEqual(code, 1)
        self.assertIn("P-SAVER-01", out)

    def test_pr_renames_and_base_ledger(self):
        base = self.repo()
        head = self.repo(LEDGER.replace('v1 = ["plugin-registry/git/"]', 'v1 = ["elsewhere/"]'))
        head.write("body", "")
        head.write("removed", "")
        head.write("renamed", "plugin-registry/git/init.luau\tattic/git.luau\n")
        head.write("empty", "")
        args = ["pr", "--root", str(head.root), "--body", str(head.root / "body"),
                "--removed", str(head.root / "removed"), "--renamed", str(head.root / "renamed")]
        code, out = self.run_main(*args, "--base-ledger", str(head.root / "empty"))
        self.assertEqual(code, 0, out)
        code, out = self.run_main(*args, "--base-ledger", str(base.root / "qa" / "parity" / "ledger.toml"))
        self.assertEqual(code, 1)
        self.assertIn("plugin-registry/git/init.luau: deletes v1 code of area git", out)

    def test_pr_reads_windows_files(self):
        repo = self.repo(GIT_01_DONE, files=GIT_01_TEST)
        (repo.root / "body").write_bytes("\ufeffParity: P-GIT-01\r\n".encode("utf-8"))
        (repo.root / "removed").write_bytes("\ufeffplugin-registry\\saver\\init.luau\r\n".encode("utf-8"))
        (repo.root / "renamed").write_bytes("\ufeff".encode("utf-8"))
        code, out = self.run_main("pr", "--root", str(repo.root), "--body", str(repo.root / "body"),
                                  "--removed", str(repo.root / "removed"),
                                  "--renamed", str(repo.root / "renamed"), "--pr", "5")
        self.assertEqual(code, 1)
        self.assertIn("ticks P-GIT-01", out)
        self.assertIn("plugin-registry/saver/init.luau: deletes v1 code of area saver", out)

    def test_pr_merge_flag(self):
        base = self.repo()
        head = self.repo(LEDGER.replace('status = "open"\nprs = []', 'status = "done"\nprs = [5]'),
                         files={"plugins/git/tests/t.spec.luau": f"-- {MARK} P-GIT-01, P-GIT-02, P-SAVER-01\n"})
        head.write("body", "")
        head.write("removed", "")
        args = ["pr", "--root", str(head.root), "--body", str(head.root / "body"),
                "--removed", str(head.root / "removed"), "--pr", "900",
                "--base-ledger", str(base.root / "qa" / "parity" / "ledger.toml")]
        code, out = self.run_main(*args)
        self.assertEqual(code, 1)
        self.assertIn("marked done, but no `Parity:` line", out)
        code, out = self.run_main(*args, "--merge")
        self.assertEqual(code, 0, out)

    def test_non_ascii_paths_print_through_a_redirected_stdout(self):
        # A real process with stdout in a file: cp1252 on Windows, unless
        # the script asks for UTF-8.
        repo = self.repo()
        repo.write("body", "")
        repo.write("removed", "plugin-registry/git/分支.luau\n")
        env = {k: v for k, v in os.environ.items() if k not in ("PYTHONIOENCODING", "PYTHONUTF8")}
        env["PYTHONUTF8"] = "0"
        with open(repo.root / "out", "wb") as out:
            result = subprocess.run([sys.executable, str(SCRIPT), "pr", "--root", str(repo.root),
                                     "--body", str(repo.root / "body"), "--removed", str(repo.root / "removed")],
                                    stdout=out, stderr=subprocess.PIPE, env=env)
        self.assertEqual(result.returncode, 1, result.stderr.decode(errors="replace"))
        text = (repo.root / "out").read_bytes().decode("utf-8")
        self.assertIn("plugin-registry/git/分支.luau: deletes v1 code of area git", text)

    def git(self, root):
        """A function that runs git in `root`, away from the developer's
        own Git config (signing, hooks) and repository: a hook or
        `rebase --exec` sets GIT_DIR, GIT_INDEX_FILE and the like, which
        would point these commands at it."""
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        gitconfig = Path(home.name) / "gitconfig"
        gitconfig.write_text("", encoding="utf-8")
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GIT_")}
        env.update(GIT_CONFIG_GLOBAL=str(gitconfig), GIT_CONFIG_NOSYSTEM="1")
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "core.autocrlf=false"]
        return lambda *a, input=None: subprocess.run(git + list(a), cwd=root, env=env, check=True,
                                                     capture_output=True, input=input)

    def test_the_git_fixture_leaves_the_callers_repository_alone(self):
        repo = self.repo()
        outside = tempfile.TemporaryDirectory()
        self.addCleanup(outside.cleanup)
        sentinel = Path(outside.name)
        with mock.patch.dict(os.environ, {"GIT_DIR": str(sentinel / "git"), "GIT_WORK_TREE": str(sentinel),
                                          "GIT_INDEX_FILE": str(sentinel / "index")}):
            run = self.git(repo.root)
        run("init", "-q")
        run("add", "-A")
        run("commit", "-qm", "base")
        self.assertEqual(list(sentinel.iterdir()), [])
        self.assertTrue((repo.root / ".git" / "index").is_file())

    def test_pr_reads_git_diff_output(self):
        repo = self.repo()
        run = self.git(repo.root)
        for path in ["plugin-registry/git/a é.luau", "plugin-registry/git/c d.luau",
                     "plugin-registry/saver/s.luau", "plugin-registry/saver/keep.luau"]:
            repo.write(path, f"-- {path} " + "x" * 200 + "\n")
        run("init", "-q")
        run("add", "-A")
        run("commit", "-qm", "base")
        (repo.root / "plugin-registry/git/a é.luau").unlink()
        (repo.root / "plugin-registry/saver").joinpath("s.luau").rename(repo.root / "attic.luau")
        (repo.root / "plugin-registry/git/c d.luau").rename(repo.root / "plugin-registry/git/e f.luau")
        run("add", "-A")
        run("commit", "-qm", "head")
        diff = run("diff", "--name-status", "-z", "-M", "--diff-filter=DR", "HEAD^1", "HEAD").stdout
        (repo.root / "diff").write_bytes(diff)
        repo.write("body", "")
        removed, renamed = coverage.read_name_status(repo.root / "diff")
        self.assertEqual(removed, ["plugin-registry/git/a é.luau"])
        self.assertEqual(sorted(renamed), [("plugin-registry/git/c d.luau", "plugin-registry/git/e f.luau"),
                                           ("plugin-registry/saver/s.luau", "attic.luau")])
        code, out = self.run_main("pr", "--root", str(repo.root), "--body", str(repo.root / "body"),
                                  "--diff", str(repo.root / "diff"))
        self.assertEqual(code, 1)
        self.assertIn("plugin-registry/git/a é.luau: deletes v1 code of area git", out)
        self.assertIn("plugin-registry/saver/s.luau: deletes v1 code of area saver", out)
        self.assertNotIn("c d.luau", out)
        # A tab, which Windows paths cannot hold: -z leaves it unquoted.
        repo.write("diff", "D\0plugin-registry/git/a\tb.luau\0R087\0x/y.luau\0z.luau\0")
        self.assertEqual(coverage.read_name_status(repo.root / "diff"),
                         (["plugin-registry/git/a\tb.luau"], [("x/y.luau", "z.luau")]))

    def test_pr_reads_git_raw_diff_output(self):
        # Emptied files and files turned into links count as deleted; a
        # link turned into a file does not.
        empty = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
        other = "1" * 40
        repo = self.repo()
        repo.write("diff", f":100644 100644 {other} {empty} M\0plugin-registry/git/a.luau\0"
                           f":100644 100644 {other} {other} M\0plugin-registry/git/b.luau\0"
                           f":100644 120000 {other} {other} T\0plugin-registry/git/c.luau\0"
                           f":120000 100644 {other} {other} T\0plugin-registry/git/d.luau\0"
                           f":100644 000000 {other} {'0' * 40} D\0plugin-registry/git/e.luau\0"
                           f":100644 100644 {other} {other} R090\0plugin-registry/git/f.luau\0g.luau\0")
        self.assertEqual(coverage.read_name_status(repo.root / "diff"),
                         (["plugin-registry/git/a.luau", "plugin-registry/git/c.luau", "plugin-registry/git/e.luau"],
                          [("plugin-registry/git/f.luau", "g.luau")]))

    def test_pr_warns_on_a_name_status_diff(self):
        # --name-status has no blob ids: an emptied file goes unseen, so
        # it reads, with a warning. The --raw output CI writes does not warn.
        repo = self.repo()
        repo.write("body", "")
        repo.write("diff", "M\0plugin-registry/git/a.luau\0")
        code, out = self.run_main("pr", "--root", str(repo.root), "--body", str(repo.root / "body"),
                                  "--diff", str(repo.root / "diff"))
        self.assertEqual(code, 0)
        self.assertIn("::warning title=parity::", out)
        self.assertIn("git diff --raw --no-abbrev -z -M", out)
        other = "1" * 40
        repo.write("diff", f":100644 100644 {other} {other} R090\0x.luau\0y.luau\0")
        code, out = self.run_main("pr", "--root", str(repo.root), "--body", str(repo.root / "body"),
                                  "--diff", str(repo.root / "diff"))
        self.assertEqual(code, 0)
        self.assertNotIn("::warning", out)

    def test_pr_rejects_a_diff_that_is_not_git_output(self):
        # PowerShell 5.1's `>` writes UTF-16LE: it must not read as "no
        # deletions".
        repo = self.repo()
        repo.write("body", "")
        (repo.root / "diff").write_bytes("D\0plugin-registry/git/a.luau\0".encode("utf-16"))
        with self.assertRaises(coverage.DiffError):
            coverage.read_name_status(repo.root / "diff")
        code, out = self.run_main("pr", "--root", str(repo.root), "--body", str(repo.root / "body"),
                                  "--diff", str(repo.root / "diff"))
        self.assertEqual(code, 1)
        self.assertIn("not a git diff status", out)
        for bad in ["Q\0x\0", "D\0", "R100\0only-one\0", "D\0x\0\0D\0y\0"]:
            repo.write("diff", bad)
            with self.subTest(diff=bad), self.assertRaises(coverage.DiffError):
                coverage.read_name_status(repo.root / "diff")

    def workflow_step(self, root, event, pr_list="", pr="", ref="staging", base_ref="", before=""):
        """Runs parity.yml's step in `root` (a git repository with an
        `origin`) as GitHub would for `event`, with a stand-in gh that
        lists `pr_list` as the branch's open pull request: (exit code,
        output)."""
        bash = shutil.which("bash") if os.name != "nt" else None
        if os.name == "nt" and shutil.which("git"):
            # Git for Windows' bash, not WSL's: git is in cmd/ or mingw64/bin/.
            found = [p / "bin" / "bash.exe" for p in Path(shutil.which("git")).resolve().parents[:3]]
            bash = next((str(b) for b in found if b.is_file()), None)
        if not bash:
            self.skipTest("no bash")
        workflow = (ROOT / ".github" / "workflows" / "parity.yml").read_text(encoding="utf-8")
        lines = workflow[workflow.index("name: Parity lines and deleted v1 code"):].splitlines()
        start = lines.index("        run: |") + 1
        end = next((i for i in range(start, len(lines)) if lines[i].strip() and not lines[i].startswith(" " * 10)),
                   len(lines))
        script = textwrap.dedent("\n".join(lines[start:end])) + "\n"
        tools = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tools, True)
        python = sys.executable.replace("\\", "/")
        (tools / "python3").write_text(f'#!/bin/sh\nexec "{python}" "$@"\n', encoding="utf-8", newline="\n")
        (tools / "gh").write_text('#!/bin/sh\ncase "$1" in pr) printf "%s" "$PR_LIST" ;; api) printf "" ;; esac\n',
                                  encoding="utf-8", newline="\n")
        (tools / "step.sh").write_text(script, encoding="utf-8", newline="\n")
        for name in ("python3", "gh"):
            (tools / name).chmod(0o755)
        env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("GIT_", "GITHUB_"))}
        env.update(RUNNER_TEMP=str(tools), GH_TOKEN="x", REPO="o/r", OWNER="o", EVENT=event, PR=pr, BEFORE=before,
                   HEAD_REF=ref, BASE_REF=base_ref, SAME_REPO="true", PR_LIST=pr_list, GIT_CONFIG_NOSYSTEM="1",
                   GIT_CONFIG_GLOBAL=str(tools / "gitconfig"))
        (tools / "gitconfig").write_text("", encoding="utf-8")
        tools_posix = subprocess.run([bash, "-c", 'cd "$1" && pwd', "_", str(tools)], capture_output=True,
                                     text=True, encoding="utf-8", env=env, check=True).stdout.strip()
        done = subprocess.run([bash, "-c", f'PATH="{tools_posix}:$PATH" exec bash "$1"', "_", str(tools / "step.sh")],
                              cwd=root, env=env, capture_output=True, text=True, encoding="utf-8")
        return done.returncode, done.stdout + done.stderr

    def origin_and_clone(self, files=None):
        """A repository with this coverage.py and a clone of it: (origin,
        git in origin, clone, git in clone)."""
        origin = self.repo(files=files)
        shutil.copytree(ROOT / "qa" / "parity", origin.root / "qa" / "parity", dirs_exist_ok=True,
                        ignore=shutil.ignore_patterns("ledger.toml", "__pycache__"))
        origin.write("plugin-registry/git/init.lua", "return {}\n")
        at_origin = self.git(origin.root)
        at_origin("init", "-q", "-b", "master")
        at_origin("add", "-A")
        at_origin("commit", "-qm", "base")
        at_origin("branch", "staging")
        clone = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, clone, True)
        at_origin("clone", "-q", str(origin.root), str(clone))
        return origin, at_origin, clone, self.git(clone)

    def test_the_workflow_checks_deletions_on_every_event(self):
        # A push (a merge into staging) and a dispatch (how the release
        # workflows start Parity on release/* and back-merge/*) run the
        # deletion rule, not just the ledger check.
        _, _, clone, run = self.origin_and_clone()
        run("switch", "-qc", "release/v1")
        (clone / "plugin-registry/git/init.lua").unlink()
        run("commit", "-qam", "delete")
        (clone / "notes.txt").write_text("x\n", encoding="utf-8")
        run("add", "-A")
        run("commit", "-qm", "later")
        code, out = self.workflow_step(clone, "workflow_dispatch", pr_list="7 master", ref="release/v1")
        self.assertEqual(code, 1, out)
        self.assertIn("plugin-registry/git/init.lua: deletes v1 code of area git", out)
        # The dispatch checked out the merge; back to the branch.
        run("switch", "-q", "release/v1")
        # No open pull request: the ledger alone.
        code, out = self.workflow_step(clone, "workflow_dispatch", ref="release/v1")
        self.assertEqual(code, 0, out)
        self.assertIn("checking the ledger only", out)
        # A push diffs the commit before it with HEAD: every commit of
        # a rebase merge, not just the last.
        before = run("rev-parse", "origin/master").stdout.decode().strip()
        code, out = self.workflow_step(clone, "push", before=before)
        self.assertEqual(code, 1, out)
        self.assertIn("plugin-registry/git/init.lua: deletes v1 code of area git", out)
        code, out = self.workflow_step(clone, "push", before=run("rev-parse", "HEAD^1").stdout.decode().strip())
        self.assertEqual(code, 0, out)
        # With no commit before it (a new branch), HEAD^1..HEAD.
        run("reset", "-q", "--hard", "HEAD^1")
        code, out = self.workflow_step(clone, "push", before="0" * 40)
        self.assertEqual(code, 1, out)
        self.assertIn("plugin-registry/git/init.lua: deletes v1 code of area git", out)
        run("reset", "-q", "--hard", "HEAD^1")
        (clone / "notes.txt").write_text("x\n", encoding="utf-8")
        run("add", "-A")
        run("commit", "-qm", "other")
        code, out = self.workflow_step(clone, "push")
        self.assertEqual(code, 0, out)

    def test_a_dispatch_checks_the_merge_with_the_base_tip(self):
        # The base gains a row after the release branch is cut. The
        # branch's own tree lacks it, but the merge keeps it: no false
        # "removed from area".
        origin, at_origin, clone, run = self.origin_and_clone()
        run("switch", "-qc", "release/v1")
        (clone / "notes.txt").write_text("x\n", encoding="utf-8")
        run("add", "-A")
        run("commit", "-qm", "notes")
        origin.write("qa/parity/ledger.toml", textwrap.dedent(LEDGER) + textwrap.dedent("""
            [[rows]]
            id = "P-GIT-03"
            area = "git"
            given = "a"
            when = "b"
            then = "c"
            status = "open"
            prs = []
            """))
        at_origin("commit", "-qam", "a row after the cut")
        code, out = self.workflow_step(clone, "workflow_dispatch", pr_list="7 master", ref="release/v1")
        self.assertEqual(code, 0, out)
        # A deletion on the branch still fails against the merge.
        run("switch", "-q", "release/v1")
        (clone / "plugin-registry/git/init.lua").unlink()
        run("commit", "-qam", "delete")
        code, out = self.workflow_step(clone, "workflow_dispatch", pr_list="7 master", ref="release/v1")
        self.assertEqual(code, 1, out)
        self.assertIn("plugin-registry/git/init.lua: deletes v1 code of area git", out)
        # A branch already in its base has nothing to check.
        run("switch", "-qC", "release/v2", "origin/master")
        code, out = self.workflow_step(clone, "workflow_dispatch", pr_list="8 master", ref="release/v2")
        self.assertEqual(code, 0, out)
        self.assertIn("already in master", out)

    def test_emptying_or_linking_v1_code_counts_as_deleting_it(self):
        _, _, clone, run = self.origin_and_clone()
        # Nothing left, only whitespace (LF, CRLF, spaces, a BOM), or only
        # comments (a header kept over deleted code).
        for content in [b"", b"\n", b"\r\n", b"   ", b" \t\r\n\n", b"\xef\xbb\xbf\n", b"-- git plugin\n",
                        b"--[[ git\n  plugin ]]\r\n-- v1\n"]:
            with self.subTest(content=content):
                (clone / "plugin-registry/git/init.lua").write_bytes(content)
                run("commit", "-qam", "empty")
                code, out = self.workflow_step(clone, "push")
                self.assertEqual(code, 1, out)
                self.assertIn("plugin-registry/git/init.lua: deletes v1 code of area git", out)
                run("reset", "-q", "--hard", "HEAD^1")
        # Whitespace left in a file outside the v1 paths is fine.
        (clone / "notes.txt").write_text("x\n", encoding="utf-8")
        run("add", "-A")
        run("commit", "-qm", "notes")
        (clone / "notes.txt").write_bytes(b"\n")
        run("commit", "-qam", "blank notes")
        code, out = self.workflow_step(clone, "push")
        self.assertEqual(code, 0, out)
        run("reset", "-q", "--hard", "HEAD~2")
        # A link, staged without the file system (Windows may not allow one).
        blob = run("hash-object", "-w", "--stdin", input=b"../x").stdout.decode().strip()
        run("update-index", "--cacheinfo", f"120000,{blob},plugin-registry/git/init.lua")
        run("commit", "-qm", "link")
        code, out = self.workflow_step(clone, "push")
        self.assertEqual(code, 1, out)
        self.assertIn("plugin-registry/git/init.lua: deletes v1 code of area git", out)
        # An ordinary edit is a port in place, not a deletion.
        run("reset", "-q", "--hard", "HEAD^1")
        (clone / "plugin-registry/git/init.lua").write_text("return { v2 = true }\n", encoding="utf-8")
        run("commit", "-qam", "edit")
        code, out = self.workflow_step(clone, "push")
        self.assertEqual(code, 0, out)

    def test_a_move_within_an_area_cut_down_to_comments_counts_as_deleting_it(self):
        _, _, clone, run = self.origin_and_clone()
        header = "".join(f"-- git plugin, line {i}\n" for i in range(20))
        (clone / "plugin-registry/git/init.lua").write_text(header + "return {}\n", encoding="utf-8")
        run("commit", "-qam", "header")
        # Moved within the area, with its code cut (git sees a rename).
        run("mv", "plugin-registry/git/init.lua", "plugin-registry/git/main.lua")
        (clone / "plugin-registry/git/main.lua").write_text(header, encoding="utf-8")
        run("commit", "-qam", "move")
        diff = run("diff", "--raw", "--no-abbrev", "-z", "-M", "HEAD^1", "HEAD").stdout
        self.assertIn(b" R0", diff)
        code, out = self.workflow_step(clone, "push")
        self.assertEqual(code, 1, out)
        self.assertIn("plugin-registry/git/init.lua: deletes v1 code of area git", out)
        # A move that keeps the code is not a deletion.
        run("reset", "-q", "--hard", "HEAD^1")
        run("mv", "plugin-registry/git/init.lua", "plugin-registry/git/main.lua")
        (clone / "plugin-registry/git/main.lua").write_text(header + "return { v2 = true }\n", encoding="utf-8")
        run("commit", "-qam", "move")
        code, out = self.workflow_step(clone, "push")
        self.assertEqual(code, 0, out)

    def test_a_file_of_comments_holds_no_code(self):
        for path, body, empty in [("a/init.lua", b"-- x\n--[==[ y ]==]\n", True),
                                  ("a/init.luau", b"--!strict\n-- x\n", True),
                                  ("a/lib.rs", b"//! x\n/* y */\n", True),
                                  ("a/x.py", b"# x\n", True), ("a/x.ts", b"// x\n/* y */\n", True),
                                  ("a/init.lua", b"-- x\nreturn {}\n", False),
                                  ("a/lib.rs", b"// x\nfn f() {}\n", False),
                                  # Other files: only whitespace is empty.
                                  ("a/notes.md", b"# x\n", False), ("a/x.lua", b"\xff-- x\n", False)]:
            with self.subTest(path=path, body=body):
                self.assertEqual(coverage.no_code(path, body), empty)

    def test_only_the_documented_branch_merges_skip_the_tick_rules(self):
        # The pull request marks a row done without a `Parity:` line: only
        # a branch merge into its own target may.
        _, _, clone, run = self.origin_and_clone()
        run("switch", "-qc", "work")
        (clone / "qa/parity/ledger.toml").write_text(
            textwrap.dedent(LEDGER).replace('status = "open"\nprs = []', 'status = "done"\nprs = [7]', 1),
            encoding="utf-8")
        (clone / "tools").mkdir()
        (clone / "tools/test_g.py").write_text(f"# {MARK} P-GIT-01\n" + CASE[".py"], encoding="utf-8")
        run("add", "-A")
        run("commit", "-qm", "done")
        for head, base, code in [("release/v1", "master", 0), ("back-merge/v1", "staging", 0), ("v2", "staging", 0),
                                 ("staging", "v2", 0), ("release/v1", "staging", 1), ("back-merge/v1", "v2", 1),
                                 ("v2", "master", 1), ("staging", "master", 1), ("work", "staging", 1),
                                 ("work", "v2", 1)]:
            with self.subTest(head=head, base=base):
                got, out = self.workflow_step(clone, "pull_request", pr="7", ref=head, base_ref=base)
                self.assertEqual(got, code, out)
                if code:
                    self.assertIn("marked done, but no `Parity:` line", out)

    def test_the_step_expands_no_array_that_may_be_empty(self):
        # Bash before 4.4 (macOS's /bin/bash) calls "${a[@]}" of an empty
        # array unbound under set -u: the step builds one array that
        # starts with the subcommand.
        workflow = (ROOT / ".github" / "workflows" / "parity.yml").read_text(encoding="utf-8")
        self.assertIn("set -euo pipefail", workflow)
        code = "\n".join(line for line in workflow.splitlines() if not line.lstrip().startswith("#"))
        self.assertEqual(re.findall(r"\$\{(\w+)\[@\]\}", code), ["args"])
        self.assertRegex(workflow, r"\n +args=\(pr --body ")

    def test_report(self):
        repo = self.repo()
        code, out = self.run_main("report", "--root", str(repo.root))
        self.assertEqual(code, 0)
        self.assertIn("| all | 0 | 3 | 0% |", out)


class RealLedgerTest(unittest.TestCase):
    """The ledger in this repository."""

    @classmethod
    def setUpClass(cls):
        cls.ledger = coverage.load_ledger(ROOT)

    def test_it_passes_its_own_check(self):
        self.assertEqual(coverage.check_ledger(self.ledger, coverage.find_tests(ROOT)), [])

    def test_it_has_every_row_of_the_spec(self):
        # Spec §22.1: 72 rows over the 20 kept plugins, plus two that the
        # M8.1 review found missing: status's /goal (P-STATUS-05) and the
        # real agents and groups plugins together (P-GROUPS-04), and
        # /backend's three (it shipped in 0.4.1, after the spec's list), and
        # one more 0.4.1 brought: /model for an agent that lists no models
        # (P-MODELS-04).
        rows = self.ledger["rows"]
        self.assertEqual(len(rows), 78)
        self.assertEqual(len(self.ledger["areas"]), 21)
        counts = {}
        for row in rows:
            counts[row["area"]] = counts.get(row["area"], 0) + 1
        self.assertEqual(counts, {
            "agents": 6, "status": 5, "approvals": 5, "git": 7, "discord": 5, "notify": 6,
            "dispatch": 5, "chats": 2, "models": 4, "manager": 4, "themes": 1, "motion": 3,
            "wt": 4, "fork": 1, "groups": 4, "usage": 3, "autotitle": 5, "thinking": 2,
            "working": 1, "saver": 2, "backend": 3,
        })

    def test_ids_count_up_from_01_in_each_area(self):
        seen = {}
        for row in self.ledger["rows"]:
            seen.setdefault(row["area"], []).append(int(row["id"].rsplit("-", 1)[1]))
        for area, numbers in seen.items():
            self.assertEqual(numbers, list(range(1, len(numbers) + 1)), area)

    def test_every_open_area_v1_path_exists(self):
        # Only areas with rows left to do: a finished area's v1 code may be
        # gone (M8.9 deletes sparkle/, M9.1 moves the registry).
        open_areas = {row["area"] for row in self.ledger["rows"] if row["status"] != "done"}
        for name, area in self.ledger["areas"].items():
            if name not in open_areas:
                continue
            self.assertTrue(any((ROOT / path).is_dir() for path in area["v1"]), f"{name}: {area['v1']}")

    def test_it_is_valid_toml_without_the_script(self):
        with open(ROOT / "qa" / "parity" / "ledger.toml", "rb") as f:
            self.assertIn("rows", tomllib.load(f))


if __name__ == "__main__":
    unittest.main()
