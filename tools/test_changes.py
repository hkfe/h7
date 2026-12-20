"""The CI plan and gate, .github/scripts/changes.py (no git, no network)."""

import importlib.util
import json
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "changes.py"

spec = importlib.util.spec_from_file_location("changes", SCRIPT)
changes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(changes)


def runs(files, event="pull_request", labels=(), ref=""):
    result = changes.plan(event, files, labels, ref)
    return {key for key in changes.KEYS if result[key]}


class PlanTest(unittest.TestCase):
    def test_docs_only_runs_nothing(self):
        self.assertEqual(runs(["README.md", "docs/x/y.md", "CHANGELOG.md", "site/index.html"]), set())

    def test_no_files_runs_nothing(self):
        self.assertEqual(runs([]), set())

    def test_qa_scenarios_run_rust_and_qa(self):
        self.assertEqual(runs(["qa/scenarios/smoke/open-send.toml"]), {"rust", "e2e", "qa", "snap"})
        self.assertEqual(runs(["protocol/conformance/hello-v6.toml"]), {"rust", "e2e", "qa", "snap"})
        # The manifest fixtures are the Python tools' and the server's, not h7-qa's.
        self.assertNotIn("qa", runs(["qa/fixtures/manifest/api-errors.toml"]))

    def test_a_crate_runs_rust_and_e2e(self):
        self.assertEqual(runs(["server/h7-core/src/lib.rs"]), {"rust", "e2e", "qa", "snap"})

    def test_the_protocol_runs_the_tui_too(self):
        self.assertEqual(runs(["protocol/rust/src/message.rs"]), {"rust", "e2e", "qa", "snap", "tui"})

    def test_tui_source(self):
        self.assertEqual(runs(["clients/tui/src/view/app.tsx"]), {"tui", "e2e", "snap"})

    def test_generated_protocol_is_checked_from_rust(self):
        self.assertEqual(runs(["clients/tui/src/protocol.ts"]), {"tui", "e2e", "snap", "rust"})

    def test_plugin_registry(self):
        self.assertEqual(runs(["plugin-registry/motion/init.luau"]), {"rust", "e2e", "qa", "snap", "index", "luau"})
        for path in ("plugin-registry/index.v2.json", "plugin-registry/yanked.toml", "server/h7-lua/src/api_version.rs"):
            self.assertIn("index", runs([path]), path)

    def test_python_tools(self):
        self.assertEqual(runs(["tools/h7up/core.py"]), {"python"})
        self.assertEqual(runs(["install.py"]), {"python"})
        self.assertEqual(runs(["tools/h7pkg/core.py"]), {"python", "index", "rust"})
        self.assertEqual(runs(["qa/fixtures/manifest/api-storage.toml"]), {"python", "rust"})
        # The API reference is checked against the definitions.
        self.assertEqual(runs(["docs/plugins/api.md"]), {"python"})
        self.assertIn("python", runs(["server/h7-lua/types/h7.d.luau"]))

    def test_drift_and_its_fixtures(self):
        self.assertEqual(runs(["devtools/drift/drift.py"]), {"python"})
        self.assertEqual(runs(["devtools/drift/reads.toml"]), {"rust", "e2e", "qa", "snap", "python"})
        for name in ["text.jsonl", "shape.json"]:
            self.assertEqual(runs([f"server/h7-claude/tests/fixtures/{name}"]), {"rust", "e2e", "qa", "snap", "python"})

    def test_the_manifest_checker_runs_the_index_job(self):
        self.assertEqual(runs(["server/h7-manifest/src/parse.rs"]), {"rust", "e2e", "qa", "snap", "index"})

    def test_workflows_run_actionlint(self):
        self.assertEqual(runs([".github/workflows/site.yml"]), {"actionlint"})
        self.assertEqual(runs([".github/workflows/dispatch-bot.yml"]), {"actionlint", "python"})

    def test_ci_itself_runs_every_test_job_but_not_the_build(self):
        self.assertEqual(
            runs([".github/workflows/ci.yml"]),
            {"rust", "tui", "e2e", "qa", "snap", "python", "index", "luau", "actionlint"},
        )

    def test_build_inputs(self):
        for path in [
            "Cargo.lock",
            "server/h7-server/build.rs",
            "scripts/build",
            "scripts/build.cmd",
            "clients/tui/package.json",
            "clients/tui/scripts/build.ts",
            ".github/workflows/release.yml",
            ".github/scripts/release.py",
        ]:
            self.assertIn("build", runs([path]), path)
        for path in ["server/h7-server/src/main.rs", "clients/tui/src/main.tsx", "README.md"]:
            self.assertNotIn("build", runs([path]), path)

    def test_build_and_preview_labels(self):
        self.assertEqual(runs(["README.md"], labels=["build"]), {"build"})
        self.assertEqual(runs(["README.md"], labels=["preview"]), {"build", "upload"})
        # A build input alone builds, but uploads only with `preview`.
        self.assertEqual(runs(["Cargo.lock"]) & {"build", "upload"}, {"build"})

    def test_fake_claude_runs_rust_and_e2e(self):
        self.assertEqual(runs(["devtools/fake-claude/src/main.rs"]), {"rust", "e2e", "qa", "snap"})

    def test_fuzz_targets_and_regressions_run_in_the_workspace(self):
        for path in ["devtools/h7-fuzz-targets/src/lib.rs", "devtools/fuzz/regressions/rules/case"]:
            self.assertEqual(runs([path]), {"rust", "e2e", "qa", "snap"}, path)
        for path in ["devtools/fuzz/Cargo.toml", "devtools/fuzz/fuzz_targets/rules.rs"]:
            self.assertEqual(runs([path]), set(), path)
            self.assertTrue(changes.matches(path, changes.NO_JOB), path)

    def test_h7_snap_runs_rust(self):
        self.assertIn("rust", runs(["devtools/h7-snap/src/diff.rs"]))
        self.assertIn("rust", runs(["devtools/h7-snap/fonts/OFL.txt"]))

    def test_snapshot_publisher_runs_python(self):
        self.assertIn("python", runs(["devtools/h7-snap/publish.py"]))

    def test_snapshot_scenes_run_on_what_can_change_a_frame(self):
        for path in [
            "clients/tui/snap/scenes/home.scene.ts",
            "clients/tui/src/ui/home.ts",
            "server/h7-server/src/hub.rs",
            "plugin-registry/chats/init.luau",
            "devtools/fake-claude/src/main.rs",
            "devtools/h7-snap/src/render.rs",
        ]:
            self.assertIn("snap", runs([path]), path)
        self.assertNotIn("snap", runs(["docs/dispatch.md"]))
        self.assertNotIn("snap", runs(["tools/h7pkg/semver.py"]))

    def test_the_snapshot_corpus_runs_the_tui_writer_test(self):
        self.assertIn("tui", runs(["devtools/h7-snap/tests/corpus/wide.snap"]))

    def test_legacy_paths_still_plan(self):
        # Branches from before the move to layout C (check-deps fails them).
        self.assertEqual(runs(["crates/x/src/lib.rs"]), {"rust", "e2e", "qa", "snap"})
        self.assertEqual(runs(["tui/src/main.tsx"]), {"tui", "e2e"})

    def test_every_tracked_path_is_planned(self):
        """Every tracked file either plans a job or is listed in NO_JOB: a
        path no group matches would silently run nothing."""
        import subprocess

        out = subprocess.run(
            ["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True
        ).stdout.decode("utf-8")
        unplanned = []
        for path in filter(None, out.split("\0")):
            if runs([path]) or changes.matches(path, changes.NO_JOB):
                continue
            unplanned.append(path)
        self.assertEqual(unplanned, [], "add these to a group in changes.py, or to NO_JOB")

    def test_every_member_is_a_rust_input(self):
        import tomllib

        data = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        for member in data["workspace"]["members"]:
            path = f"{member}/src/lib.rs"
            self.assertTrue(changes.matches(path, changes.RUST_INPUTS), path)

    def test_full_events_run_everything(self):
        every = set(changes.KEYS) - {"coverage"}
        for event in ["push", "merge_group", "workflow_dispatch", "schedule"]:
            self.assertEqual(runs([], event=event), every, event)
        self.assertEqual(runs(["README.md"], labels=["ci:full"]), every - {"upload"})

    def test_a_staging_push_builds_only_for_build_inputs(self):
        self.assertNotIn("build", runs(["server/h7-core/src/lib.rs"], event="push", ref="refs/heads/staging"))
        self.assertIn("build", runs(["Cargo.lock"], event="push", ref="refs/heads/staging"))
        self.assertIn("build", runs([], event="push", ref="refs/heads/master"))
        self.assertIn("rust", runs([], event="push", ref="refs/heads/staging"))

    def test_coverage_only_on_staging_pushes(self):
        self.assertIn("coverage", runs([], event="push", ref="refs/heads/staging"))
        self.assertNotIn("coverage", runs([], event="push", ref="refs/heads/master"))
        self.assertNotIn("coverage", runs([], event="merge_group", ref="refs/heads/staging"))

    def test_too_many_files_runs_everything(self):
        files = [f"docs/{i}.md" for i in range(changes.MAX_FILES)]
        self.assertTrue(changes.plan("pull_request", files, [])["full"])

    def test_plan_prints_outputs(self):
        import contextlib
        import io
        import os
        import tempfile

        with tempfile.TemporaryDirectory() as d:
            files = Path(d) / "files"
            files.write_text("clients/tui/src/main.tsx\n", encoding="utf-8")
            out = io.StringIO()
            old = os.environ.pop("GITHUB_STEP_SUMMARY", None)
            try:
                with contextlib.redirect_stdout(out):
                    code = changes.main(["plan", "--event", "pull_request", "--files", str(files)])
            finally:
                if old is not None:
                    os.environ["GITHUB_STEP_SUMMARY"] = old
        self.assertEqual(code, 0)
        lines = dict(line.split("=", 1) for line in out.getvalue().split())
        self.assertEqual(lines["tui"], "true")
        self.assertEqual(lines["rust"], "false")
        self.assertEqual(lines["full"], "false")
        self.assertEqual(lines["native"], "true")
        self.assertEqual(json.loads(lines["platforms"])["include"][0]["os"], "windows-latest")


def needs(plan_outputs, **results):
    data = {"changes": {"result": "success", "outputs": plan_outputs}}
    for job, result in results.items():
        data[job] = {"result": result, "outputs": {}}
    return data


class GateTest(unittest.TestCase):
    def test_skipped_irrelevant_jobs_pass(self):
        self.assertEqual(changes.gate(needs({"rust": "false"}, rust="skipped", tui="success")), [])

    def test_a_failure_fails(self):
        self.assertEqual(changes.gate(needs({}, rust="failure")), ["rust: failure"])

    def test_a_cancelled_job_fails(self):
        self.assertEqual(changes.gate(needs({}, e2e="cancelled")), ["e2e: cancelled"])

    def test_a_skipped_job_that_should_have_run_fails(self):
        problems = changes.gate(needs({"native": "true"}, platform="skipped"))
        self.assertEqual(len(problems), 1)
        self.assertIn("should run", problems[0])

    def test_the_platform_calls_are_gated(self):
        self.assertEqual(changes.JOB_KEYS["platform"], "native")
        self.assertEqual(len(changes.gate(needs({"native": "true"}, platform="skipped"))), 1)
        self.assertEqual(changes.gate(needs({"native": "false"}, platform="skipped")), [])
        self.assertEqual(changes.gate(needs({"native": "true"}, platform="failure")), ["platform: failure"])

    def test_the_ci_job_needs_every_gated_job(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        gate = ci[ci.index("\n  ci:\n"):]
        line = next(l for l in gate.splitlines() if l.strip().startswith("needs:"))
        listed = {n.strip() for n in line.split("[", 1)[1].split("]", 1)[0].split(",")}
        self.assertLessEqual(set(changes.JOB_KEYS), listed)

    def test_every_job_of_ci_yml_is_in_the_gate(self):
        """A job the gate does not need could fail without failing `ci`."""
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        jobs = set(re.findall(r"(?m)^  ([a-z][a-z0-9_-]*):$", ci[ci.index("\njobs:\n"):]))
        gate = ci[ci.index("\n  ci:\n"):]
        line = next(l for l in gate.splitlines() if l.strip().startswith("needs:"))
        listed = {n.strip() for n in line.split("[", 1)[1].split("]", 1)[0].split(",")}
        self.assertEqual(jobs - {"ci"}, listed)


    def test_a_failed_plan_fails(self):
        data = needs({}, rust="skipped")
        data["changes"]["result"] = "failure"
        self.assertEqual(len(changes.gate(data)), 1)

    def test_main_exit_codes(self):
        import contextlib
        import io

        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(changes.main(["gate", json.dumps(needs({}, rust="success"))]), 0)
            self.assertEqual(changes.main(["gate", json.dumps(needs({}, rust="failure"))]), 1)


def platform_needs(**results):
    return {job: {"result": result, "outputs": {}} for job, result in results.items()}


ALL_PLATFORM_JOBS = {job: "success" for job in changes.PLATFORM_JOB_KEYS}


class PlatformGateTest(unittest.TestCase):
    """ci-platform.yml's own gate: its inputs are the plan."""

    def test_all_passed(self):
        inputs = {"native": True, "rust": True, "testkit": True, "e2e": True, "qa": True, "snap": True}
        self.assertEqual(changes.gate(platform_needs(**ALL_PLATFORM_JOBS), inputs), [])

    def test_macos_has_no_e2e(self):
        inputs = {"native": True, "rust": True, "testkit": True, "e2e": False, "qa": True, "snap": True}
        jobs = dict(ALL_PLATFORM_JOBS, e2e="skipped")
        self.assertEqual(changes.gate(platform_needs(**jobs), inputs), [])

    def test_a_skipped_shard_job_that_should_run_fails(self):
        inputs = {"native": True, "rust": True, "testkit": False, "e2e": False, "qa": False, "snap": False}
        jobs = dict(ALL_PLATFORM_JOBS, test="skipped", testkit="skipped", e2e="skipped", qa="skipped", snap="skipped")
        problems = changes.gate(platform_needs(**jobs), inputs)
        self.assertEqual(len(problems), 1)
        self.assertIn("test: skipped", problems[0])

    def test_skipped_when_not_planned_passes(self):
        inputs = {"native": True, "rust": False, "testkit": False, "e2e": True, "qa": False, "snap": True}
        jobs = dict(ALL_PLATFORM_JOBS, test="skipped", testkit="skipped", qa="skipped")
        self.assertEqual(changes.gate(platform_needs(**jobs), inputs), [])

    def test_a_failed_build_fails(self):
        inputs = {"native": True, "rust": True, "testkit": True, "e2e": True, "qa": True, "snap": True}
        jobs = dict(ALL_PLATFORM_JOBS, build="failure", test="skipped", e2e="skipped", qa="skipped", snap="skipped")
        problems = changes.gate(platform_needs(**jobs), inputs)
        self.assertIn("build: failure", problems)
        self.assertGreater(len(problems), 1)

    def test_a_job_missing_from_needs_fails(self):
        jobs = dict(ALL_PLATFORM_JOBS)
        del jobs["testkit"]
        self.assertEqual(changes.gate(platform_needs(**jobs), {"native": True}), ["testkit: not in the gate's needs"])

    def test_the_done_job_needs_every_job(self):
        wf = (ROOT / ".github" / "workflows" / "ci-platform.yml").read_text(encoding="utf-8")
        jobs = set(re.findall(r"(?m)^  ([a-z][a-z0-9_-]*):$", wf[wf.index("\njobs:\n"):]))
        self.assertEqual(jobs - {"done"}, set(changes.PLATFORM_JOB_KEYS))
        done = wf[wf.index("\n  done:\n"):]
        line = next(l for l in done.splitlines() if l.strip().startswith("needs:"))
        listed = {n.strip() for n in line.split("[", 1)[1].split("]", 1)[0].split(",")}
        self.assertEqual(listed, set(changes.PLATFORM_JOB_KEYS))

    def test_main_reads_the_plan(self):
        import contextlib
        import io

        inputs = json.dumps({"native": True, "rust": True})
        ok = json.dumps(platform_needs(**ALL_PLATFORM_JOBS))
        bad = json.dumps(platform_needs(**dict(ALL_PLATFORM_JOBS, test="skipped")))
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(changes.main(["gate", ok, "--plan", inputs]), 0)
            self.assertEqual(changes.main(["gate", bad, "--plan", inputs]), 1)


def macos(files, diff="", event="pull_request", labels=()):
    return changes.plan(event, files, labels, "", diff)["macos"]


def patch(path, *lines):
    body = "\n".join(lines)
    return f"diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n{body}\n"


class MacosTest(unittest.TestCase):
    def test_other_events_always_run_macos(self):
        for event in ["push", "merge_group", "workflow_dispatch", "schedule"]:
            self.assertTrue(macos(["server/h7-core/src/lib.rs"], event=event), event)
            self.assertTrue(macos([], event=event), event)

    def test_an_ordinary_change_skips_macos(self):
        files = ["server/h7-core/src/rules.rs", "clients/tui/src/ui/home.ts"]
        diff = patch("server/h7-core/src/rules.rs", "-let a = 1;", "+let a = 2;")
        self.assertFalse(macos(files, diff))

    def test_ci_full_runs_macos(self):
        self.assertTrue(macos(["server/h7-core/src/rules.rs"], "", labels=["ci:full"]))

    def test_platform_paths_run_macos(self):
        for path in [
            "packaging/systemd/h7-server.service",
            "HomebrewFormula/h7.rb",
            "tools/h7up/core.py",
            "install.py",
            "scripts/build",
            "server/h7-server/build.rs",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            "Cargo.toml",
            "Cargo.lock",
            "server/h7-lua/Cargo.toml",
            "clients/tui/package.json",
            "server/h7-claude/src/process.rs",
            "server/h7-backend/src/proc.rs",
            "protocol/client/src/pipe.rs",
            "server/h7-discord/src/ipc.rs",
            "server/h7-server/src/lock.rs",
            "server/h7-core/src/plugins_lock.rs",
            "devtools/h7-qa/src/spawn.rs",
            "clients/tui/src/input/terminal.ts",
            "clients/tui/src/input/clipboard.ts",
            "server/h7-server/tests/chaos_process.rs",
            "server/h7-server/src/listener.rs",
            "devtools/fake-claude/src/main.rs",
        ]:
            self.assertTrue(macos([path], ""), path)

    def test_platform_lines_run_macos(self):
        for line in [
            "+#[cfg(target_os = \"macos\")]",
            "+#[cfg(unix)]",
            "-#[cfg(windows)]",
            "+#[cfg(not(windows))]",
            "+#[cfg(all(unix, not(target_os = \"linux\")))]",
            "+    if cfg!(windows) {",
            "+const IS_WIN = process.platform === \"win32\";",
            "+if sys.platform == \"darwin\":",
            "+use std::os::unix::process::CommandExt;",
            "+    unsafe { libc::kill(pid, libc::SIGTERM) };",
            "+    if target_family == \"unix\" {",
        ]:
            diff = patch("server/h7-core/src/rules.rs", line)
            self.assertTrue(macos(["server/h7-core/src/rules.rs"], diff), line)

    def test_a_platform_word_in_context_does_not_count(self):
        # Context lines (a leading space) are not changed.
        diff = patch("server/h7-core/src/rules.rs", " #[cfg(windows)]", "+let a = 2;")
        self.assertFalse(macos(["server/h7-core/src/rules.rs"], diff))

    def test_ci_files_and_docs_are_not_read(self):
        for path in [".github/scripts/changes.py", "tools/test_changes.py", "docs/x.md", "README.md"]:
            diff = patch(path, "+    \"cfg(target_os\",", "+runs-on: macos-latest # target_os")
            self.assertFalse(macos([path], diff), path)

    def test_how_ci_runs_the_tests_runs_macos(self):
        for path in [".github/workflows/ci.yml", ".github/workflows/ci-platform.yml", ".github/scripts/shards.py", ".config/nextest.toml", ".config/test-timings.json"]:
            self.assertTrue(macos([path], ""), path)

    def test_more_platform_lines_run_macos(self):
        for line in [
            "+#[cfg_attr(unix, allow(dead_code))]",
            "+use tokio::signal::unix::{signal, SignalKind};",
            "+use std::os::fd::AsRawFd;",
            "+    let child = Command::new(path).spawn()?;",
            "+const p = Bun.spawn([exe]);",
            "+import { spawn } from \"node:child_process\";",
            "+if os.platform() == \"darwin\" {",
        ]:
            diff = patch("server/h7-core/src/rules.rs", line)
            self.assertTrue(macos(["server/h7-core/src/rules.rs"], diff), line)

    def test_a_file_that_branches_on_the_platform_runs_macos(self):
        files = ["server/h7-lua/src/api.rs"]
        diff = patch("server/h7-lua/src/api.rs", "-let a = 1;", "+let a = 2;")
        self.assertFalse(macos(files, diff))
        self.assertTrue(changes.plan("pull_request", files, [], "", diff, ["server/h7-lua/src/api.rs"])["macos"])
        # Not for CI's own files or docs that mention a platform.
        self.assertFalse(changes.plan("pull_request", ["CONTRIBUTING.md"], [], "", "", ["CONTRIBUTING.md"])["macos"])

    def test_the_platform_grep_finds_platform_code(self):
        import re as re_

        pattern = re_.compile(changes.PLATFORM_FILES_GREP)
        for text in ["#[cfg(unix)]", "#[cfg(all(unix, test))]", "#[cfg(not(windows))]", "cfg!(windows)", "#[cfg_attr(windows, x)]", "target_os = \"macos\"", "process.platform === \"win32\""]:
            self.assertTrue(pattern.search(text), text)
        for text in ["#[cfg(test)]", "#[cfg(feature = \"testkit\")]", "cfg(window_size)"]:
            self.assertFalse(pattern.search(text), text)

    def test_a_removed_double_dash_line_is_not_a_header(self):
        # A removed `-- comment` (Luau) reads as `--- comment` in the diff.
        diff = ("diff --git a/plugin-registry/x/init.luau b/plugin-registry/x/init.luau\n"
                "--- a/plugin-registry/x/init.luau\n+++ b/plugin-registry/x/init.luau\n@@ -1,2 +1 @@\n"
                "--- docs/old comment\n-local a = 1\n")
        self.assertEqual(list(changes.changed_lines(diff)),
                         [("plugin-registry/x/init.luau", "-- docs/old comment"), ("plugin-registry/x/init.luau", "local a = 1")])

    def test_git_grep_reads_the_platform_pattern(self):
        """The pattern is POSIX ERE for git grep -E, not only Python re."""
        import subprocess

        out = subprocess.run(["git", "grep", "-lE", changes.PLATFORM_FILES_GREP, "HEAD", "--", "server"],
                             cwd=ROOT, capture_output=True, text=True)
        self.assertEqual(out.returncode, 0, out.stderr)
        found = {line.split(":", 1)[1] for line in out.stdout.splitlines()}
        self.assertIn("server/h7-server/src/lock.rs", found)
        self.assertNotIn("server/h7-server/src/hub.rs", found)

    def test_a_failed_grep_runs_macos(self):
        files = ["server/h7-core/src/rules.rs"]
        self.assertTrue(changes.plan("pull_request", files, [], "", "", None)["macos"])

    def test_a_hotfix_into_master_runs_macos(self):
        files = ["server/h7-core/src/rules.rs"]
        self.assertTrue(changes.plan("pull_request", files, [], "", "", (), "master")["macos"])
        self.assertFalse(changes.plan("pull_request", files, [], "", "", (), "staging")["macos"])

    def test_os_constants_and_python_platform_checks_run_macos(self):
        for line in ["+    if std::env::consts::OS == \"macos\" {", "+if os.name == \"nt\":", "+    if platform.system() == \"Darwin\":"]:
            diff = patch("server/h7-core/src/rules.rs", line)
            self.assertTrue(macos(["server/h7-core/src/rules.rs"], diff), line)
        import re as re_

        pattern = re_.compile(changes.PLATFORM_FILES_GREP)
        for text in ["if os.name == \"nt\":", "sys.platform == \"win32\"", "consts::OS"]:
            self.assertTrue(pattern.search(text), text)

    def test_the_snap_reference_is_one_runner(self):
        full = changes.plan("push", [], [], "refs/heads/staging")
        refs = [p["os"] for p in changes.platforms(full)["include"] if p["snap_reference"]]
        self.assertEqual(refs, [changes.SNAP_REFERENCE])

    def test_no_diff_runs_macos(self):
        self.assertTrue(macos(["server/h7-core/src/rules.rs"], None))

    def test_too_many_files_runs_macos(self):
        files = [f"server/h7-core/src/{i}.rs" for i in range(changes.MAX_FILES)]
        self.assertTrue(macos(files, ""))

    def test_a_removed_file_is_read(self):
        diff = ("diff --git a/server/x.rs b/server/x.rs\ndeleted file mode 100644\n"
                "--- a/server/x.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-#[cfg(unix)]\n")
        self.assertTrue(macos(["server/x.rs"], diff))

    def test_the_matrix_follows_macos(self):
        with_mac = changes.plan("push", [], [], "refs/heads/staging")
        oses = [p["os"] for p in changes.platforms(with_mac)["include"]]
        self.assertEqual(oses, ["windows-latest", "ubuntu-latest", "macos-latest"])
        without = changes.plan("pull_request", ["server/h7-core/src/rules.rs"], [], "", "")
        self.assertTrue(without["native"])
        oses = [p["os"] for p in changes.platforms(without)["include"]]
        self.assertEqual(oses, ["windows-latest", "ubuntu-latest"])
        for p in changes.platforms(with_mac)["include"]:
            self.assertEqual(json.loads(p["shard_list"]), list(range(1, p["shards"] + 1)))

    def test_native_is_any_job_of_ci_platform(self):
        self.assertFalse(changes.plan("pull_request", ["README.md"], [], "", "")["native"])
        self.assertTrue(changes.plan("pull_request", ["clients/tui/src/main.tsx"], [], "", "")["native"])
        self.assertFalse(changes.plan("pull_request", ["tools/h7up/core.py"], [], "", "")["native"])


if __name__ == "__main__":
    unittest.main()
