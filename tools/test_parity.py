"""The parity ledger and its coverage gate, qa/parity/coverage.py (no git,
no network). Fake repositories live in temporary folders."""

import contextlib
import importlib.util
import io
import os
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


class Repo:
    """A fake repository: a ledger and some test files."""

    def __init__(self, ledger=LEDGER, files=None):
        self._dir = tempfile.TemporaryDirectory()
        self.root = Path(self._dir.name)
        (self.root / "qa" / "parity").mkdir(parents=True)
        (self.root / "qa" / "parity" / "ledger.toml").write_text(textwrap.dedent(ledger), encoding="utf-8")
        for path, text in (files or {}).items():
            self.write(path, text)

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
    def repo(self, ledger=LEDGER, files=None):
        repo = Repo(ledger, files)
        self.addCleanup(repo.close)
        return repo


class FindTestsTest(RepoCase):
    def test_finds_comment_markers_in_each_language(self):
        repo = self.repo(files={
            "plugins/git/tests/branch.luau": f"-- {MARK} P-GIT-01\nreturn {{}}\n",
            "server/h7-api/tests/git.rs": f"// {MARK} P-GIT-02, P-SAVER-01\nfn t() {{}}\n",
            "tools/test_x.py": f"# {MARK} P-NOTIFY-04\n",
        })
        tests = repo.tests()
        self.assertEqual(tests["P-GIT-01"], ["plugins/git/tests/branch.luau"])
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
        repo = self.repo(files={"tests/a.rs": f'let s = "{MARK} P-GIT-01";\n'})
        self.assertEqual(repo.tests(), {})

    def test_a_marker_in_a_string_does_not_count(self):
        repo = self.repo(files={
            "tests/a.rs": f'let s = "// {MARK} P-GIT-01";\n',
            "tests/b.luau": f'local s = "-- {MARK} P-GIT-02" -- {MARK} P-SAVER-01\n',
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
            "plugins/git/branch_spec.luau": f"  -- {MARK} P-GIT-02\n",
            "qa/scenarios/git/branch.toml": f"# {MARK} P-SAVER-01\n",
            "server/h7-api/src/lib.rs": f"// {MARK} P-NOTIFY-01\n#[cfg(test)]\nfn helper() {{}}\n"
                                        f"#[cfg(test)]\nmod tests {{\n    fn t() {{\n        // {MARK} P-NOTIFY-02\n"
                                        f"    }}\n}}\n// {MARK} P-NOTIFY-03\n",
            "server/h7-api/src/net.rs": f"#[cfg(test)]\nmod tests;\n// {MARK} P-NOTIFY-04\n",
            "server/h7-api/src/net/tests.rs": f"// {MARK} P-NOTIFY-05\n",
        })
        self.assertEqual(repo.tests(), {
            "P-GIT-01": ["clients/tui/src/git.test.ts"],
            "P-GIT-02": ["plugins/git/branch_spec.luau"],
            "P-SAVER-01": ["qa/scenarios/git/branch.toml"],
            "P-NOTIFY-02": ["server/h7-api/src/lib.rs"],
            "P-NOTIFY-05": ["server/h7-api/src/net/tests.rs"],
        })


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
                         files={"tests/t.luau": f"-- {MARK} P-GIT-01\n"})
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
GIT_01_TEST = {"tests/t.luau": f"-- {MARK} P-GIT-01\n"}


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

    def test_deleting_v1_code_with_unticked_rows_fails(self):
        repo = self.repo()
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "", ["plugin-registry/git/init.luau"])
        self.assertEqual(problems, [
            "plugin-registry/git/init.luau: deletes v1 code of area git, "
            "which has rows that are not done: P-GIT-01, P-GIT-02",
        ])

    def test_deleting_v1_code_passes_when_its_rows_are_done(self):
        ledger = GIT_01_DONE.replace('status = "open"\nprs = []', 'status = "done"\nprs = [6]', 1)
        repo = self.repo(ledger, files={"tests/t.rs": f"// {MARK} P-GIT-01, P-GIT-02\n"})
        problems, _ = coverage.check_pr(repo.ledger(), repo.tests(), "Parity: P-GIT-02",
                                        ["plugin-registry/git/init.luau", "docs/old.md"], pr=6)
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
        self.assertEqual(problems, [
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
            "plugin-registry/saver/init.luau: deletes v1 code of area saver, "
            "which has rows that are not done: P-SAVER-01",
        ])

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
        repo = self.repo(ledger, files={"tests/t.luau": f"-- {MARK} P-GIT-01\n"})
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
        # Spec §22.1: 72 rows over the 20 kept plugins.
        rows = self.ledger["rows"]
        self.assertEqual(len(rows), 72)
        self.assertEqual(len(self.ledger["areas"]), 20)
        counts = {}
        for row in rows:
            counts[row["area"]] = counts.get(row["area"], 0) + 1
        self.assertEqual(counts, {
            "agents": 6, "status": 4, "approvals": 5, "git": 7, "discord": 5, "notify": 6,
            "dispatch": 5, "chats": 2, "models": 3, "manager": 4, "themes": 1, "motion": 3,
            "wt": 4, "fork": 1, "groups": 3, "usage": 3, "autotitle": 5, "thinking": 2,
            "working": 1, "saver": 2,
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
