"""The v2 branch's workflows (decision D8): nightly.yml builds nightly-v2
from v2 next to nightly from staging, and v2-sync.yml opens the weekly
"Merge staging into v2" pull request. Read as text: no YAML parser in CI's
Python job, and actionlint checks the syntax. The branch checks run in bash
with a stand-in gh."""

import os
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"


def read(name: str) -> str:
    return (WORKFLOWS / name).read_text(encoding="utf-8")


def find_bash():
    if os.name != "nt":
        return shutil.which("bash")
    if not shutil.which("git"):
        return None
    # Git for Windows' bash, not WSL's: git is in cmd/ or mingw64/bin/.
    found = [p / "bin" / "bash.exe" for p in Path(shutil.which("git")).resolve().parents[:3]]
    return next((str(b) for b in found if b.is_file()), None)


class BranchCheck(unittest.TestCase):
    """Runs the first `run: |` script after `step` in `workflow` with a
    stand-in gh. Its `gh api` fails with `api_error` (empty: succeeds), a
    compare prints $AHEAD and `gh pr list` prints $OPEN_PR. Every call's
    arguments are logged and returned, one line each."""

    def run_step(self, workflow, step, api_error, env):
        bash = find_bash()
        if not bash:
            self.skipTest("no bash")
        lines = read(workflow).splitlines()
        first = next(i for i, line in enumerate(lines) if f"name: {step}" in line)
        start = next(i for i in range(first, len(lines)) if lines[i].strip() == "run: |") + 1
        indent = len(lines[start]) - len(lines[start].lstrip())
        end = next((i for i in range(start, len(lines))
                    if lines[i].strip() and len(lines[i]) - len(lines[i].lstrip()) < indent), len(lines))
        script = textwrap.dedent("\n".join(lines[start:end])) + "\n"
        tools = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tools, True)
        (tools / "gh").write_text(textwrap.dedent("""\
            #!/bin/sh
            echo "$*" >> "$GH_LOG"
            case "$1" in
              api)
                if [ -n "$API_ERROR" ]; then echo "gh: $API_ERROR" >&2; exit 1; fi
                case "$2" in */compare/*) echo "$AHEAD" ;; esac ;;
              pr) [ "$2" = list ] && [ -n "$OPEN_PR" ] && echo "$OPEN_PR" ;;
            esac
            exit 0
            """), encoding="utf-8", newline="\n")
        (tools / "gh").chmod(0o755)
        (tools / "step.sh").write_text(script, encoding="utf-8", newline="\n")
        (tools / "out").write_text("", encoding="utf-8")
        (tools / "gh.log").write_text("", encoding="utf-8")
        run_env = {k: v for k, v in os.environ.items() if not k.upper().startswith("GITHUB_")}
        run_env.update({"AHEAD": "0", "OPEN_PR": ""}, API_ERROR=api_error, GH_TOKEN="x")
        run_env.update(env)
        posix = subprocess.run([bash, "-c", 'cd "$1" && pwd', "_", str(tools)], capture_output=True, text=True,
                               env=run_env, check=True).stdout.strip()
        run_env["GITHUB_OUTPUT"] = f"{posix}/out"
        run_env["GH_LOG"] = f"{posix}/gh.log"
        done = subprocess.run([bash, "-c", f'PATH="{posix}:$PATH" exec bash "$1"', "_", f"{posix}/step.sh"],
                              capture_output=True, text=True, env=run_env)
        output = (tools / "out").read_text(encoding="utf-8")
        calls = (tools / "gh.log").read_text(encoding="utf-8").splitlines()
        return done.returncode, done.stdout + done.stderr, output, calls


class NightlyTest(unittest.TestCase):
    def test_both_branches_are_built(self):
        nightly = read("nightly.yml")
        self.assertIn("uses: ./.github/workflows/nightly-branch.yml", nightly)
        pairs = re.findall(r"- branch: (\S+)\n\s+tag: (\S+)", nightly)
        self.assertEqual(pairs, [("staging", "nightly"), ("v2", "nightly-v2")])
        self.assertIn("fail-fast: false", nightly)

    def test_each_branch_has_its_own_issue(self):
        titles = re.findall(r"issue: (\".+\")", read("nightly.yml"))
        self.assertEqual(titles, ['"Nightly build broken"', '"Nightly v2 build broken"'])

    def test_the_branch_build_is_generic(self):
        branch = read("nightly-branch.yml")
        self.assertIn("workflow_call:", branch)
        # No branch or tag name is written into it.
        body = branch[branch.index("\njobs:"):]
        self.assertNotRegex(body, r"\bref: staging\b")
        self.assertNotIn("refs/tags/nightly", body)
        self.assertIn('--channel "$TAG"', body)
        self.assertIn('rolling-release.sh "$TAG"', body)

    def test_each_branch_has_its_own_artifacts(self):
        # Both branches build in one nightly.yml run, and artifact names are
        # per run: without the tag the second upload fails and each publish
        # downloads the other branch's archives too.
        branch = read("nightly-branch.yml")
        self.assertIn("artifact-prefix: ${{ inputs.tag }}-", branch)
        self.assertIn("pattern: ${{ inputs.tag }}-h7-*", branch)
        self.assertNotRegex(branch, r"pattern: h7-")
        build = read("build.yml")
        self.assertIn("name: ${{ inputs.artifact-prefix }}h7-${{ matrix.target }}", build)
        prefix = build[build.index("      artifact-prefix:"):]
        self.assertIn('default: ""', prefix[:prefix.index("    outputs:")])

    def test_a_missing_branch_is_skipped(self):
        # Until v2 is cut, its night is skipped, not red.
        branch = read("nightly-branch.yml")
        self.assertIn("repos/$REPO/branches/$BRANCH", branch)
        self.assertIn("skip=true", branch)

    def check(self, api_error):
        return BranchCheck.run_step(self, "nightly-branch.yml", "Whether the branch exists", api_error,
                                    {"REPO": "o/r", "BRANCH": "v2", "TAG": "nightly-v2"})[:3]

    def test_the_branch_check_runs(self):
        code, _, output = self.check("")
        self.assertEqual(code, 0)
        self.assertIn("found=true", output)
        self.assertNotIn("skip=true", output)
        code, _, output = self.check("Not Found (HTTP 404)")
        self.assertEqual(code, 0)
        self.assertIn("skip=true", output)

    def test_a_failed_branch_check_is_not_a_missing_branch(self):
        # A rate limit or outage must fail the night (and open the issue),
        # not skip it quietly.
        for error in ["API rate limit exceeded (HTTP 403)", "Server Error (HTTP 502)", "connection reset"]:
            with self.subTest(error=error):
                code, log, output = self.check(error)
                self.assertNotEqual(code, 0)
                self.assertNotIn("skip=true", output)
                self.assertIn(error, log)

    def test_only_staging_saves_the_build_cache(self):
        # A scheduled run's ref is staging for both branches: without this
        # v2's build would save into staging's cache scope.
        self.assertIn("save-cache: ${{ inputs.branch == 'staging' }}", read("nightly-branch.yml"))
        build = read("build.yml")
        self.assertIn("save-if: ${{ github.ref == 'refs/heads/staging' && "
                      "format('{0}', inputs.save-cache) != 'false' }}", build)
        save = build[build.index("      save-cache:"):]
        self.assertIn("default: true", save[:save.index("    outputs:")])

    def test_the_version_names_the_channel(self):
        branch = read("nightly-branch.yml")
        self.assertIn('version="$major.$((minor + 1)).0-$TAG.$(date -u +%Y%m%d%H%M)"', branch)


class SyncTest(unittest.TestCase):
    def check(self, api_error, **env):
        return BranchCheck.run_step(self, "v2-sync.yml", 'Open the pull request "Merge staging into v2"',
                                    api_error, {"GH_REPO": "o/r", **env})

    @staticmethod
    def writes(calls):
        return [c for c in calls if c.startswith(("pr create", "workflow run"))]

    def test_nothing_to_sync_opens_nothing(self):
        code, log, _, calls = self.check("", AHEAD="0")
        self.assertEqual(code, 0)
        self.assertIn("v2 already holds every staging commit", log)
        self.assertEqual(self.writes(calls), [])

    def test_an_open_pull_request_is_not_opened_again(self):
        code, log, _, calls = self.check("", AHEAD="3", OPEN_PR="42")
        self.assertEqual(code, 0)
        self.assertIn("already open: #42 (3 commits)", log)
        self.assertEqual(self.writes(calls), [])

    def test_it_opens_one_pull_request_then_starts_parity(self):
        code, _, _, calls = self.check("", AHEAD="3")
        self.assertEqual(code, 0)
        writes = self.writes(calls)
        self.assertEqual(len(writes), 2, calls)
        self.assertTrue(writes[0].startswith("pr create --base v2 --head staging"), writes)
        self.assertIn("3 commits", writes[0])
        self.assertEqual(writes[1], "workflow run parity.yml --ref staging")

    def test_a_missing_v2_is_skipped(self):
        code, log, _, calls = self.check("Not Found (HTTP 404)")
        self.assertEqual(code, 0)
        self.assertIn("There is no v2 branch", log)
        self.assertEqual(self.writes(calls), [])

    def test_a_failed_branch_check_fails(self):
        code, log, _, calls = self.check("Server Error (HTTP 502)")
        self.assertNotEqual(code, 0)
        self.assertNotIn("There is no v2 branch", log)
        self.assertIn("HTTP 502", log)
        self.assertEqual(self.writes(calls), [])

    def test_weekly_merge_pull_request(self):
        sync = read("v2-sync.yml")
        self.assertRegex(sync, r'cron: "\d+ \d+ \* \* \d"')
        self.assertIn("workflow_dispatch:", sync)
        self.assertIn('--base v2 --head staging --title "Merge staging into v2"', sync)

    def test_each_release_starts_the_sync(self):
        release = read("tag-release.yml")
        self.assertIn("gh workflow run v2-sync.yml ||", release)

    def test_it_never_merges_or_pushes(self):
        sync = read("v2-sync.yml")
        self.assertNotIn("gh pr merge", sync)
        self.assertNotIn("git push", sync)
        self.assertNotIn("contents: write", sync)


if __name__ == "__main__":
    unittest.main()
