"""The CI plan, gate and workflow lint, .github/scripts/changes.py (no network)."""

import contextlib
import importlib.util
import io
import json
import os
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "changes.py"

spec = importlib.util.spec_from_file_location("changes", SCRIPT)
changes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(changes)


def runs(files, event="pull_request", labels=(), ref="", defaults=(), read_by_rust=(), legacy=True, diffed=False):
    result = changes.plan(event, files, labels, ref, defaults, read_by_rust, legacy=legacy, diffed=diffed)
    return {key for key in changes.KEYS if key not in changes.LEGS and result[key]}


def pushed(files, ref="refs/heads/staging"):
    """What a push that ci.yml could diff runs."""
    return runs(files, event="push", ref=ref, diffed=True)


def legs(files, event="pull_request", labels=(), base="", head="", patch="", unpatched=(), root=None, ref="",
         diffed=False):
    """The legs the plan runs (macos, python_windows), with the platform
    reasons worked out as the `plan` command does."""
    platform = changes.platform_reasons(root or ROOT, files, patch, unpatched)
    result = changes.plan(event, files, labels, ref, (), (), base, head, platform, diffed=diffed)
    return {key for key in changes.LEGS if result[key]}


APP = {"rust", "e2e", "qa", "snap"}
FED_BY_APIS = {"python", "luau", "apis", "rust", "tui", "index"}

# One row per path rule in GROUPS: a path and every job it plans on a pull
# request (a change that reaches the 0.5 app, the default).
PATHS = [
    # h7-qa parses the scenarios; the protocol's conformance runs on the server.
    ("qa/scenarios/smoke/open-send.toml", APP),
    ("protocol/conformance/hello-v6.toml", APP | {"luau", "desktop"}),
    # The golden captures: h7-qa checks them, the TUI's tests read the frames.
    ("qa/golden/v1/transcript/text.jsonl", APP | {"tui"}),
    ("qa/golden/v1/chats/fork.snap", APP | {"tui"}),
    ("qa/golden/v1/transcript/tool-kinds.snap", APP | {"tui"}),
    # The TUI's golden test reads h7-qa's spawn.rs.
    ("devtools/h7-qa/src/spawn.rs", APP | {"tui"}),
    # Read by Rust tests from the TUI's folder.
    ("clients/tui/src/connection/declare.ts", {"tui", "e2e", "snap", "rust"}),
    ("clients/tui/src/connection/env.ts", {"tui", "e2e", "snap", "rust"}),
    ("clients/tui/src/protocol.ts", {"tui", "e2e", "snap", "rust"}),
    ("clients/tui/src/view/app.tsx", {"tui", "e2e", "snap"}),
    ("clients/tui/snap/golden/chats/fork.scene.ts", {"tui", "e2e", "snap"}),
    ("clients/tui/src/view/palette.ts", {"tui", "e2e", "snap", "python"}),
    # Crates.
    ("server/h7-core/src/lib.rs", APP | {"luau"}),
    ("protocol/rust/src/message.rs", APP | {"tui", "luau", "desktop"}),
    ("devtools/fake-claude/src/main.rs", APP),
    ("devtools/h7-fuzz-targets/src/lib.rs", APP),
    ("devtools/fuzz/regressions/rules/case", APP),
    ("devtools/fuzz/fuzz_targets/rules.rs", set()),
    ("devtools/h7-snap/src/diff.rs", APP),
    ("devtools/h7-snap/fonts/OFL.txt", APP),
    ("devtools/h7-snap/publish.py", APP | {"python"}),
    ("devtools/h7-snap/tests/corpus/wide.snap", APP | {"tui"}),
    ("server/h7-manifest/src/parse/v3.rs", APP | {"index", "luau"}),
    ("server/h7-manifest/src/parse/names.rs", APP | {"index", "luau", "python"}),
    ("server/h7-manifest/src/services.rs", APP | {"index", "luau", "python"}),
    ("server/h7-lua/src/api_version.rs", APP | {"index", "luau"}),
    ("server/h7-lua/src/settings_form.rs", APP | {"python", "luau"}),
    ("server/h7-lua/types/h7.d.luau", APP | {"python", "luau"}),
    ("server/h7-claude/tests/fixtures/text.jsonl", APP | {"python", "luau"}),
    # Legacy layout (branches from before layout C).
    ("crates/x/src/lib.rs", APP | {"luau"}),
    ("tui/src/main.tsx", {"tui", "e2e"}),
    # Plugins and the registry.
    ("plugins/motion/init.luau", {"plugins", "index"}),
    ("plugin-registry/index.json", {"index"}),
    ("devtools/registry/build_index.py", {"python", "index"}),
    ("devtools/registry/gates.py", {"python", "index", "plugins"}),
    (".github/workflows/plugins.yml", {"actionlint", "plugins"}),
    ("devtools/registry/fixture/plugins/hello/init.luau", {"plugins", "index", "python"}),
    # The plugin API v2 and apigen.
    ("apis/log/Log.d.luau", FED_BY_APIS),
    ("apis/tasks/CHANGELOG.md", FED_BY_APIS),
    (".github/scripts/apis_bundle.py", {"python", "luau"}),
    ("devtools/apigen/gen.py", {"python", "apis"}),
    ("server/h7-api/src/gen/registry.rs", APP | {"apis", "luau", "python"}),
    ("clients/tui/src/view/components.ts", {"tui", "e2e", "snap", "apis", "python"}),
    ("docs/plugins/api/tasks.md", {"python", "apis"}),
    ("docs/plugins/api.md", {"python"}),
    # Python tools and what their tests read.
    ("tools/h7up/core.py", {"python"}),
    ("install.py", {"python"}),
    ("tools/h7pkg/core.py", {"python", "index", "rust"}),
    ("tools/plugin-toolchain.toml", {"python", "rust"}),
    (".gitattributes", {"rust"}),
    ("qa/fixtures/manifest/api-errors.toml", {"python", "rust"}),
    ("qa/parity/ledger.toml", {"python"}),
    ("devtools/drift/drift.py", {"python"}),
    ("devtools/drift/reads.toml", APP | {"python"}),
    ("CONTRIBUTING.md", {"python"}),
    ("infra/devbox/bench/bench.py", {"python"}),
    ("tools/devbox/remote.py", {"python"}),
    # Workflows.
    (".github/workflows/site.yml", {"actionlint"}),
    (".github/workflows/parity.yml", {"actionlint", "python"}),
    (".github/workflows/nightly.yml", {"actionlint", "python"}),
    (".github/workflows/release.yml", {"actionlint", "build"}),
    # Build inputs.
    ("scripts/build", {"build"}),
    ("clients/tui/package.json", {"tui", "e2e", "snap", "build"}),
    (".github/scripts/release.py", {"python", "build"}),
    ("server/h7-server/build.rs", APP | {"luau", "build"}),
    ("scripts/build.cmd", {"build"}),
    ("clients/tui/scripts/build.ts", {"tui", "e2e", "snap", "build"}),
    # Gated elsewhere: the devbox infra (devbox.yml).
    ("infra/devbox/terraform/vm.tf", set()),
    # The TS SDK; its generated half also runs sdk_ts_fresh (rust). The TUI
    # imports @h7/sdk, so every SDK path runs the TUI's job too.
    ("sdk/ts/src/address.ts", {"sdk", "tui"}),
    ("sdk/ts/package.json", {"sdk", "tui"}),
    ("sdk/ts/scripts/gen.sh", {"sdk", "tui"}),
    ("sdk/ts/test/conn.test.ts", {"sdk", "tui"}),
    ("sdk/ts/src/gen/index.ts", {"sdk", "tui", "rust"}),
    # What the SDK generates from (and the generator), and the golden vectors
    # golden_contract.test.ts reads (a Rust re-bless runs it too).
    ("server/kernel/proto/envelope.proto", APP | {"luau", "sdk"}),
    ("server/wire/proto/h7/wire/v1/link.proto", APP | {"luau", "sdk"}),
    ("server/services/schema/thread.toml", APP | {"luau", "sdk"}),
    ("server/services/gen/src/lib.rs", APP | {"luau", "sdk"}),
    ("server/kernel/tests/golden/protowire/envelope.json", APP | {"luau", "sdk"}),
    ("server/wire/tests/golden/link/hello.json", APP | {"luau", "sdk"}),
    # Cross-crate test crates other than the release layer.
    ("tests/support/src/lib.rs", APP),
    # The workspace manifest and lock (a change that reaches the 0.5 app).
    ("Cargo.toml", APP | {"luau", "desktop"}),
    ("Cargo.lock", APP | {"luau", "build", "desktop"}),
    # Nightly bench baselines, and the criterion benches (a standalone
    # workspace the nightly job runs).
    ("bench/baselines/h7-warden.json", set()),
    ("devtools/bench/Cargo.toml", set()),
    ("devtools/bench/benches/kernel.rs", set()),
    # Docs.
    ("README.md", set()),
    ("docs/x/y.md", set()),
    ("site/index.html", set()),
]


class PlanTest(unittest.TestCase):
    def test_paths_plan_jobs(self):
        for path, jobs in PATHS:
            with self.subTest(path=path):
                self.assertEqual(runs([path]), jobs)

    def test_no_files_runs_nothing(self):
        self.assertEqual(runs([]), set())

    def test_a_06_crate_plans_rust_only(self):
        # Its manifest too: the crate's folder is the zone.
        files = ["server/kernel/src/lib.rs", "server/kernel/Cargo.toml"]
        # The manifest also runs desktop: its installers name the licence
        # of every server crate.
        self.assertEqual(runs(files[:1], legacy=False), {"rust"})
        self.assertEqual(runs(files, legacy=False), {"rust", "desktop"})
        self.assertEqual(legs(files), set())

    def test_a_05_crate_plans_rust_e2e_qa_snap_and_luau(self):
        self.assertEqual(runs(["server/h7-core/src/lib.rs"], legacy=True), APP | {"luau"})

    def test_the_05_apps_other_inputs_plan_it_without_legacy(self):
        # The TUI, qa/, the toolchain, CI itself.
        self.assertEqual(
            runs(["server/kernel/src/lib.rs", "clients/tui/src/view/app.tsx"], legacy=False), {"rust", "tui", "e2e", "snap"}
        )
        self.assertEqual(runs(["qa/scenarios/smoke/open-send.toml"], legacy=False), APP)
        self.assertLessEqual(APP | {"luau"}, runs(["rust-toolchain.toml"], legacy=False))
        self.assertLessEqual(APP | {"luau"}, runs([".github/workflows/ci.yml"], legacy=False))

    def test_a_new_06_crate_with_its_manifest_and_lock_lines_follows_legacy(self):
        # The common 0.6 pull request: a crate, its members line and its
        # lock entries. affected.py --touches --base decides `legacy`.
        files = ["server/kernel/src/lib.rs", "server/kernel/Cargo.toml", "Cargo.toml", "Cargo.lock"]
        # The root Cargo.toml runs desktop: its Rust core inherits from it.
        self.assertEqual(runs(files, legacy=False), {"rust", "build", "desktop"})
        self.assertEqual(runs(files, legacy=True), APP | {"luau", "build", "desktop"})

    def test_full_runs_reach_the_05_app(self):
        result = changes.plan("push", [], [], "refs/heads/staging", legacy=False)
        self.assertTrue(result["legacy"])
        self.assertTrue(result["e2e"])
        self.assertTrue(changes.plan("pull_request", ["server/kernel/src/lib.rs"], ["ci:full"], legacy=False)["legacy"])
        self.assertFalse(changes.plan("pull_request", ["server/kernel/src/lib.rs"], [], legacy=False)["legacy"])

    def test_the_lockfile_plans_rust_but_not_macos(self):
        # affected.py tests every package for it (ALL).
        self.assertLessEqual({"rust", "build"}, runs(["Cargo.lock"]))
        self.assertNotIn("macos", legs(["Cargo.lock"]))
        self.assertNotIn("macos", legs(["Cargo.toml", "Cargo.lock"]))

    def test_the_desktop_app_runs_its_own_job_only(self):
        for path in (
            "clients/desktop/src/main.tsx",
            "clients/desktop/package-lock.json",
            "clients/desktop/test/socket.ts",
            "clients/desktop/src-tauri/src/main.rs",
            "clients/desktop/src-tauri/build.rs",
            "clients/desktop/src-tauri/Cargo.toml",
        ):
            self.assertEqual(runs([path]), {"desktop"}, path)
        # tools/test_release.py reads the lock file.
        self.assertEqual(runs(["clients/desktop/src-tauri/Cargo.lock"]), {"desktop", "python"})

    def test_the_desktops_generated_files_are_checked_where_the_tuis_are(self):
        self.assertEqual(runs(["clients/desktop/src/protocol.ts"]), {"desktop", "rust"})
        self.assertEqual(runs(["clients/desktop/src/view/components.ts"]), {"desktop", "python", "apis"})

    def test_what_the_desktop_builds_with_runs_it(self):
        # Its Rust core uses protocol/'s crates, which inherit from the root
        # Cargo.toml; cargo's settings apply to every folder below the root.
        for path in ("protocol/client/src/lib.rs", "Cargo.toml", "rust-toolchain.toml", "clippy.toml", ".cargo/config.toml"):
            self.assertIn("desktop", runs([path]), path)
        for path in ("server/h7-core/src/lib.rs", "clients/tui/src/main.tsx", "plugins/celebrate/init.luau"):
            self.assertNotIn("desktop", runs([path], defaults=["status"]), path)
        # Its installers name the licence of every crate in them.
        for path in ("Cargo.lock", "server/h7-core/Cargo.toml"):
            self.assertIn("desktop", runs([path], defaults=["status"]), path)
        # Its tests wait for the status plugin's segment.
        self.assertIn("desktop", runs(["plugins/status/init.luau"], defaults=["status"]))

    def test_the_release_layer_plans_nothing(self):
        paths = ["tests/e2e-06/Cargo.toml", "tests/e2e-06/tests/record_reopen.rs", "tests/e2e-06/build.rs"]
        self.assertEqual(runs(paths), set())
        self.assertFalse(changes.plan("pull_request", paths, [])["build"])
        for path in paths:
            self.assertTrue(changes.matches(path, changes.NO_JOB), path)

    def test_the_spike_workspace_plans_no_job(self):
        # spike/ is its own excluded workspace.
        paths = ["spike/Cargo.toml", "spike/Cargo.lock", "spike/core/build.rs", "spike/core/src/lib.rs"]
        self.assertEqual(runs(paths), set())
        self.assertFalse(changes.plan("pull_request", paths, [])["build"])
        for path in paths:
            self.assertTrue(changes.matches(path, changes.NO_JOB), path)
        self.assertIn("rust", runs(paths + ["server/h7-core/src/lib.rs"]))

    def test_ci_itself_runs_every_test_job_but_not_the_build(self):
        self.assertEqual(
            runs([".github/workflows/ci.yml"]),
            {"rust", "tui", "sdk", "e2e", "desktop", "qa", "snap", "python", "index", "luau", "apis", "actionlint"},
        )

    def test_the_sdk_plans_without_the_05_app(self):
        # A 0.6 proto change runs the SDK's job and rust, nothing of 0.5.
        for path in ["server/kernel/proto/envelope.proto", "server/services/schema/thread.toml"]:
            self.assertEqual(runs([path], legacy=False), {"rust", "sdk"}, path)
        self.assertNotIn("sdk", runs(["server/kernel/src/lib.rs"], legacy=False))
        self.assertNotIn("sdk", runs(["clients/tui/src/view/app.tsx"]))
        self.assertFalse(changes.matches("sdk/ts/src/address.ts", changes.NO_JOB))

    def test_an_sdk_change_runs_the_tuis_job(self):
        # The TUI imports @h7/sdk (file:../../sdk/ts): an SDK change that
        # breaks the TUI must fail its typecheck and tests in the same PR.
        self.assertEqual(runs(["sdk/ts/src/wire/dialer.ts"], legacy=False), {"sdk", "tui"})

    def test_the_bench_workspace_plans_no_job(self):
        for path in ["devtools/bench/Cargo.toml", "devtools/bench/compare.py"]:
            self.assertTrue(changes.matches(path, changes.NO_JOB), path)

    def test_full_events_run_everything(self):
        # `plugins` gates the changed plugins: a full run lists none.
        every = set(changes.KEYS) - {"coverage", "plugins"} - set(changes.LEGS)
        for event in ["push", "merge_group", "workflow_dispatch", "schedule"]:
            self.assertEqual(runs([], event=event), every, event)
        self.assertEqual(runs(["README.md"], labels=["ci:full"]), every - {"upload"})

    def test_too_many_files_runs_everything(self):
        files = [f"docs/{i}.md" for i in range(changes.MAX_FILES)]
        self.assertTrue(changes.plan("pull_request", files, [])["full"])

    def test_build_and_preview_labels(self):
        self.assertEqual(runs(["README.md"], labels=["build"]), {"build"})
        self.assertEqual(runs(["README.md"], labels=["preview"]), {"build", "upload"})
        # A build input alone builds, but uploads only with `preview`.
        self.assertEqual(runs(["Cargo.lock"]) & {"build", "upload"}, {"build"})

    def test_staging_and_v2_pushes_build_only_for_build_inputs(self):
        for ref in ("refs/heads/staging", "refs/heads/v2"):
            self.assertNotIn("build", runs(["server/h7-core/src/lib.rs"], event="push", ref=ref), ref)
            self.assertIn("build", runs(["Cargo.lock"], event="push", ref=ref), ref)
            self.assertIn("rust", runs([], event="push", ref=ref), ref)
        self.assertIn("build", runs([], event="push", ref="refs/heads/master"))

    def test_coverage_only_on_staging_pushes(self):
        self.assertIn("coverage", runs([], event="push", ref="refs/heads/staging"))
        self.assertNotIn("coverage", runs([], event="push", ref="refs/heads/master"))
        self.assertNotIn("coverage", runs([], event="push", ref="refs/heads/v2"))
        self.assertNotIn("coverage", runs([], event="merge_group", ref="refs/heads/staging"))

    def test_plan_prints_outputs(self):
        with tempfile.TemporaryDirectory() as d:
            files = Path(d) / "files"
            files.write_text("server/kernel/src/lib.rs\n", encoding="utf-8")
            out = io.StringIO()
            old = os.environ.pop("GITHUB_STEP_SUMMARY", None)
            try:
                with contextlib.redirect_stdout(out):
                    code = changes.main(["plan", "--event", "pull_request", "--files", str(files), "--legacy", "false"])
            finally:
                if old is not None:
                    os.environ["GITHUB_STEP_SUMMARY"] = old
        self.assertEqual(code, 0)
        lines = dict(line.split("=") for line in out.getvalue().split())
        self.assertEqual(lines["rust"], "true")
        self.assertEqual(lines["e2e"], "false")
        self.assertEqual(lines["legacy"], "false")
        self.assertEqual(lines["full"], "false")


class PluginsTest(unittest.TestCase):
    def test_a_plugin_only_change_runs_only_the_publish_gates(self):
        # Spec 14.1: plugins/** is gated by plugins.yml and the registry checks.
        only = runs(["plugins/celebrate/init.luau", "plugins/celebrate/README.md"], defaults=["chats"], read_by_rust=["discord"])
        self.assertEqual(only, {"plugins", "index"})

    def test_a_plugin_and_server_change_runs_both(self):
        both = runs(["plugins/discord/init.luau", "server/h7-core/src/lib.rs"])
        self.assertLessEqual({"plugins", "index", "rust", "e2e", "luau"}, both)

    def test_what_the_server_embeds_runs_the_registry_test_snap_qa_and_e2e(self):
        for path in ("plugins/registry.toml", "plugins/chats/init.luau"):
            self.assertEqual(runs([path], defaults=["chats"]), {"plugins", "index", "rust", "luau", "snap", "qa", "e2e", "desktop"}, path)
        self.assertEqual(runs(["plugins/celebrate/init.luau"], defaults=["chats"]), {"plugins", "index"})

    def test_a_plugin_rust_tests_read_runs_rust(self):
        self.assertEqual(runs(["plugins/discord/init.luau"], read_by_rust=["discord"]), {"plugins", "index", "rust"})
        self.assertNotIn("rust", runs(["plugins/celebrate/init.luau"], read_by_rust=["discord"]))

    def test_the_gates_run_only_on_plugin_paths(self):
        for path in ("server/h7-core/src/lib.rs", "devtools/registry/build_index.py", "plugin-registry/index.json"):
            self.assertNotIn("plugins", runs([path]), path)
        # A full run has no changed plugin to gate.
        self.assertNotIn("plugins", runs([], event="push", ref="refs/heads/staging"))
        self.assertIn("plugins", runs(["plugins/git/plugin.toml"], labels=["ci:full"]))

    def test_default_plugins_are_read_from_the_registry(self):
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "plugins").mkdir()
            (Path(d) / "plugins" / "registry.toml").write_text(
                "[plugins.chats]\ndefault = true\n\n[plugins.celebrate]\ndefault = false\n\n[plugins.motion]\n",
                encoding="utf-8",
            )
            self.assertEqual(changes.default_plugins(d), ["chats"])
            self.assertEqual(changes.default_plugins(Path(d) / "no-such-dir"), [])

    def test_plugins_named_by_server_rust_files_are_read_by_rust(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            for name in ("discord", "celebrate"):
                (root / "plugins" / name).mkdir(parents=True)
            src = root / "server" / "x" / "src"
            src.mkdir(parents=True)
            # A path into a plugin counts; a doc that merely says plugins/<word> does not.
            (src / "a.rs").write_text(
                'const P: &str = include_str!("../../../plugins/discord/init.luau");\n'
                "// see docs/plugins/contract.md\n",
                encoding="utf-8",
            )
            self.assertEqual(changes.rust_plugins(root), ["discord"])
            self.assertEqual(changes.rust_plugins(root / "no-such-dir"), [])


class RepoLintTest(unittest.TestCase):
    """Checks of the repo against the plan (cheap, no build)."""

    def test_every_tracked_path_is_planned(self):
        """Every tracked file either plans a job or is listed in NO_JOB: a
        path no group matches would silently run nothing."""
        import subprocess

        out = subprocess.run(["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True).stdout.decode("utf-8")
        unplanned = [path for path in filter(None, out.split("\0")) if not runs([path]) and not changes.matches(path, changes.NO_JOB)]
        self.assertEqual(unplanned, [], "add these to a group in changes.py, or to NO_JOB")

    def test_every_member_is_a_rust_input(self):
        import tomllib

        data = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        for member in data["workspace"]["members"]:
            path = f"{member}/src/lib.rs"
            if changes.matches(path, changes.RELEASE_LAYER):
                continue
            self.assertTrue(changes.matches(path, changes.RUST_INPUTS), path)

    def test_every_apigen_output_plans_the_apis_job(self):
        # gen.py --list is every file apigen writes.
        import subprocess
        import sys

        out = subprocess.run(
            [sys.executable, str(ROOT / "devtools" / "apigen" / "gen.py"), "--list"],
            cwd=ROOT, capture_output=True, check=True, text=True,
        ).stdout
        listed = [line.strip() for line in out.splitlines() if line.strip()]
        self.assertTrue(listed)
        for path in listed:
            self.assertIn("apis", runs([path]), path)

    def test_every_file_the_apis_test_reads_plans_python(self):
        # A file test_apis_bundle.py reads outside apis/ must plan the job
        # that runs it, or a change there goes untested.
        import re

        text = (ROOT / "tools" / "test_apis_bundle.py").read_text(encoding="utf-8")
        paths = {"/".join(re.findall(r'"([^"]+)"', chain)) for chain in re.findall(r'ROOT((?:\s*/\s*"[^"]+")+)', text)}
        paths = {p for p in paths if not p.startswith("apis")}
        self.assertIn("server/h7-lua/src/settings_form.rs", paths)
        for path in sorted(paths):
            self.assertIn("python", runs([path]), path)


class PushTest(unittest.TestCase):
    """A push to staging or v2 that ci.yml could diff (from staging)."""

    def test_coverage_follows_rust_on_a_diffed_staging_push(self):
        self.assertIn("coverage", pushed(["server/h7-core/src/lib.rs"]))
        self.assertIn("coverage", pushed(["qa/scenarios/a.toml"]))
        self.assertNotIn("coverage", pushed(["clients/tui/src/main.tsx"]))
        self.assertNotIn("coverage", pushed(["docs/a.md"]))
        self.assertNotIn("coverage", pushed(["server/h7-core/src/lib.rs"], ref="refs/heads/v2"))

    def test_a_diffed_staging_or_v2_push_runs_only_what_it_changed(self):
        for ref in ["refs/heads/staging", "refs/heads/v2"]:
            self.assertEqual(pushed(["docs/a.md"], ref=ref), set(), ref)
            self.assertEqual(pushed(["clients/tui/src/main.tsx"], ref=ref), {"tui", "e2e", "snap"}, ref)
            self.assertEqual(pushed(["tools/h7up/cli.py"], ref=ref), {"python"}, ref)
            self.assertFalse(changes.plan("push", ["docs/a.md"], [], ref, diffed=True)["full"], ref)
        # The pull request's own rules: CI itself runs every test job.
        self.assertIn("rust", pushed([".github/workflows/ci.yml"]))

    def test_a_push_that_was_not_diffed_runs_everything(self):
        # A new branch, a force push, no green run, a failed compare.
        for ref in ["refs/heads/staging", "refs/heads/v2"]:
            self.assertTrue(changes.plan("push", [], [], ref)["full"], ref)
            self.assertTrue(changes.plan("push", ["docs/a.md"], [], ref)["full"], ref)

    def test_master_and_other_pushes_run_everything_even_with_a_diff(self):
        for ref in ["refs/heads/master", "refs/heads/release/v1.0.0", ""]:
            self.assertTrue(changes.plan("push", ["docs/a.md"], [], ref, diffed=True)["full"], ref)
        self.assertIn("build", pushed(["docs/a.md"], ref="refs/heads/master"))

    def test_a_push_at_the_compare_limit_runs_everything(self):
        files = [f"docs/{i}.md" for i in range(changes.MAX_COMPARE_FILES)]
        self.assertTrue(changes.plan("push", files, [], "refs/heads/staging", diffed=True)["full"])
        self.assertFalse(changes.plan("push", files[:-1], [], "refs/heads/staging", diffed=True)["full"])

    def test_a_full_staging_push_still_builds_only_for_build_inputs(self):
        self.assertNotIn("build", runs(["docs/a.md"], event="push", ref="refs/heads/staging"))
        files = [f"docs/{i}.md" for i in range(changes.MAX_COMPARE_FILES)]
        self.assertNotIn("build", pushed(files))
        self.assertIn("build", pushed(["Cargo.lock"]))

    def test_the_publish_gates_run_on_pull_requests_only(self):
        # plugins.yml reads the pull request (its files, base and review).
        self.assertIn("plugins", runs(["plugins/demo/plugin.toml"]))
        self.assertNotIn("plugins", pushed(["plugins/demo/plugin.toml"]))
        self.assertIn("index", pushed(["plugins/demo/plugin.toml"]))

    def test_plan_reads_diffed(self):
        import contextlib
        import io
        import os
        import tempfile

        def plan(*extra):
            with tempfile.TemporaryDirectory() as d:
                files = Path(d) / "files"
                files.write_text("docs/a.md\n", encoding="utf-8")
                out = io.StringIO()
                old = os.environ.pop("GITHUB_STEP_SUMMARY", None)
                try:
                    with contextlib.redirect_stdout(out):
                        changes.main(["plan", "--event", "push", "--ref", "refs/heads/staging",
                                      "--files", str(files), *extra])
                finally:
                    if old is not None:
                        os.environ["GITHUB_STEP_SUMMARY"] = old
            return dict(line.split("=") for line in out.getvalue().split())

        self.assertEqual(plan()["full"], "true")
        self.assertEqual(plan("--diffed")["full"], "false")
        self.assertEqual(plan("--diffed")["rust"], "false")


class LegsTest(unittest.TestCase):
    def test_server_code_without_platform_code_skips_macos(self):
        self.assertEqual(legs(["server/h7-core/src/rules.rs"], patch="@@ -1 +1 @@\n-a\n+b\n"), set())
        self.assertEqual(legs(["clients/tui/src/view/app.tsx"]), set())

    def test_a_diff_that_branches_on_the_platform_runs_macos(self):
        for line in [
            "+#[cfg(unix)]",
            " #[cfg(not(windows))]",
            "-    if cfg!(target_os = \"macos\") {",
            "+#[cfg_attr(windows, ignore)]",
            "+use std::os::unix::fs::PermissionsExt;",
            "+let r = unsafe { libc::kill(pid, 0) };",
            "+if (process.platform === \"win32\") {",
            "+if sys.platform == \"win32\":",
        ]:
            with self.subTest(line=line):
                self.assertIn("macos", legs(["server/h7-core/src/home.rs"], patch=f"@@ -1 +1 @@\n{line}\n"))

    def test_a_file_without_a_diff_is_read_whole(self):
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "big.rs").write_text("fn a() {}\n#[cfg(windows)]\nfn b() {}\n", encoding="utf-8")
            (Path(d) / "plain.rs").write_text("fn a() {}\n", encoding="utf-8")
            self.assertEqual(changes.has_platform_code(d, ["big.rs", "plain.rs", "gone.rs"]), ["big.rs"])
            self.assertIn("macos", legs(["server/big.rs"], unpatched=["big.rs"], root=d))
            self.assertEqual(legs(["server/plain.rs"], unpatched=["plain.rs"], root=d), set())

    def test_platform_file_names_run_macos(self):
        # Files or folders named unix, macos, darwin, windows, platform, sys or os.
        for path in [
            "server/wire/src/unix.rs",
            "server/store/src/os/mod.rs",
            "server/wire/src/transport/windows/pipe.rs",
            "server/kernel/src/sys.rs",
            "clients/tui/src/platform.ts",
            "devtools/h7-qa/src/macos.rs",
        ]:
            with self.subTest(path=path):
                self.assertIn("macos", legs([path]))
        # Words that merely sound platform-specific do not.
        for path in [
            "server/store/src/lock.rs",
            "server/h7-core/src/plugins_lock.rs",
            "devtools/h7-qa/src/spawn.rs",
            "server/h7-claude/src/process.rs",
            "server/h7-server/src/ipc/pipe.rs",
            "server/kernel/src/cosmos.rs",
            "server/kernel/src/unix_time.rs",
        ]:
            with self.subTest(path=path):
                self.assertEqual(legs([path]), set())

    def test_build_and_toolchain_inputs_run_macos(self):
        for path in ["rust-toolchain.toml", ".cargo/config.toml", "server/h7-server/build.rs"]:
            with self.subTest(path=path):
                self.assertIn("macos", legs([path]))
        # Manifests, the lock, nextest's config and CI's own files do not.
        for path in ["Cargo.lock", "Cargo.toml", "server/kernel/Cargo.toml", ".config/nextest.toml",
                     ".github/workflows/ci.yml", ".github/scripts/changes.py"]:
            with self.subTest(path=path):
                self.assertNotIn("macos", legs([path]))

    def test_master_release_branches_and_labels_run_macos(self):
        path = ["server/h7-core/src/rules.rs"]
        self.assertIn("macos", legs(path, base="master"))
        self.assertIn("macos", legs(path, base="staging", head="release/v0.5.1"))
        self.assertIn("macos", legs(path, labels=["ci:macos"]))
        self.assertIn("macos", legs(path, labels=["ci:full"]))
        self.assertEqual(legs(path, base="staging", head="fix/release-notes"), set())

    def test_macos_needs_a_job_with_a_macos_leg(self):
        # Packaging plans no job: nothing to run on macOS.
        self.assertEqual(legs(["packaging/systemd/h7-server.service"]), set())
        self.assertEqual(legs(["README.md"], base="master"), set())

    def test_every_leg_runs_on_full_events(self):
        for event in ["push", "merge_group", "workflow_dispatch", "schedule"]:
            self.assertEqual(legs([], event=event), {"macos", "python_windows"}, event)

    def test_a_diffed_push_runs_every_leg_of_the_jobs_it_runs(self):
        staging = {"event": "push", "ref": "refs/heads/staging", "diffed": True}
        self.assertEqual(legs(["server/h7-core/src/rules.rs"], **staging), {"macos"})
        self.assertEqual(legs(["apis/ui/UI.d.luau"], **staging), {"macos", "python_windows"})
        self.assertEqual(legs(["clients/tui/src/view/app.tsx"], **staging), {"macos"})
        self.assertEqual(legs(["docs/a.md"], **staging), set())

    def test_python_windows_runs_for_python_code_only(self):
        self.assertIn("python", runs(["apis/ui/UI.d.luau"]))
        self.assertEqual(legs(["apis/ui/UI.d.luau"]), set())
        self.assertEqual(legs(["docs/plugins/api/testing.md", "qa/parity/ledger.toml"]), set())
        for path in ["tools/h7pkg/cli.py", "tools/test_apis_bundle.py", "install.py", "scripts/dev.cmd",
                     "devtools/dev/shim.ps1", ".github/workflows/ci.yml"]:
            with self.subTest(path=path):
                self.assertIn("python_windows", legs([path]))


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

    def test_desktop_is_gated(self):
        self.assertEqual(len(changes.gate(needs({"desktop": "true"}, desktop="skipped"))), 1)
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        for key in changes.JOB_KEYS.values():
            self.assertIn(f"      {key}: ${{{{ steps.plan.outputs.{key} }}}}\n", ci)

    def test_coverage_is_gated(self):
        self.assertEqual(len(changes.gate(needs({"coverage": "true"}, coverage="skipped"))), 1)
        self.assertEqual(changes.gate(needs({"coverage": "false"}, coverage="skipped")), [])
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        start = ci.index("\n  coverage:\n")
        job = ci[start:ci.index("\n    steps:", start)]
        self.assertIn("if: needs.changes.outputs.coverage == 'true'", job)

    def test_a_staging_or_v2_push_is_diffed(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        start = ci.index("      - name: Changed files (push)\n")
        step = ci[start:ci.index("\n      - name:", start + 1)]
        self.assertIn("github.event_name == 'push'", step)
        self.assertIn("refs/heads/staging", step)
        self.assertIn("refs/heads/v2", step)
        self.assertIn("/compare/", step)
        self.assertIn("previous_filename", step)
        self.assertIn("diffed=true", step)
        self.assertIn("DIFFED: ${{ steps.push.outputs.diffed }}", ci)
        self.assertIn("(--diffed)", ci)
        self.assertEqual(changes.DIFF_REFS, ("refs/heads/staging", "refs/heads/v2"))

    def test_every_gated_job_skipped_against_its_plan_fails(self):
        for job, key in changes.JOB_KEYS.items():
            with self.subTest(job=job):
                problems = changes.gate(needs({key: "true"}, **{job: "skipped"}))
                self.assertEqual(len(problems), 1)
                self.assertIn("should run", problems[0])

    def test_a_failed_plan_fails(self):
        data = needs({}, rust="skipped")
        data["changes"]["result"] = "failure"
        self.assertEqual(len(changes.gate(data)), 1)

    def test_main_exit_codes(self):
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(changes.main(["gate", json.dumps(needs({}, rust="success"))]), 0)
            self.assertEqual(changes.main(["gate", json.dumps(needs({}, rust="failure"))]), 1)


def workflow(gate=None, outputs=None, macos_reads_plan=True, windows_reads_plan=True, job_env=""):
    """A small ci.yml: every gated job, a `changes` job with `outputs` (then
    a job-level `env:` holding `job_env`, if any), and a `ci` job that needs
    `gate`. The rust job has a macOS leg, the python job a Windows leg."""
    gate = sorted(changes.JOB_KEYS) if gate is None else gate
    outputs = changes.KEYS + ["full", "legacy"] if outputs is None else outputs
    matrix = "needs.changes.outputs.macos == 'true' && " if macos_reads_plan else ""
    windows = "needs.changes.outputs.python_windows == 'true' && " if windows_reads_plan else ""
    others = "".join(
        f"  {job}:\n    needs: changes\n    runs-on: ubuntu-latest\n"
        for job in sorted(changes.JOB_KEYS)
        if job not in ("rust", "python")
    )
    return (
        "name: CI\n"
        "on:\n  pull_request:\n"
        "jobs:\n"
        "  changes:\n"
        "    runs-on: ubuntu-latest\n"
        "    outputs:\n"
        + "".join(f"      {key}: ${{{{ steps.plan.outputs.{key} }}}}\n" for key in outputs)
        + (f"    env:\n      {job_env}: x\n" if job_env else "")
        + "    steps:\n      - run: true\n"
        "  rust:\n"
        "    needs: changes\n"
        "    strategy:\n      matrix:\n"
        f"        os: ${{{{ fromJSON({matrix}'[\"ubuntu-latest\",\"macos-latest\"]' || '[\"ubuntu-latest\"]') }}}}\n"
        "  python:\n"
        "    needs: changes\n"
        "    strategy:\n      matrix:\n"
        f"        os: ${{{{ fromJSON({windows}'[\"ubuntu-latest\",\"windows-latest\"]' || '[\"ubuntu-latest\"]') }}}}\n"
        + others
        + "  # The gate.\n"
        "  ci:\n"
        f"    needs: [{', '.join(['changes'] + gate)}]\n"
        "    runs-on: ubuntu-latest\n"
    )


class CheckWorkflowTest(unittest.TestCase):
    def test_a_workflow_that_agrees_passes(self):
        self.assertEqual(changes.check_workflow(workflow()), [])

    def test_a_gated_job_missing_from_ci_needs_fails(self):
        gate = [job for job in sorted(changes.JOB_KEYS) if job != "e2e"]
        problems = changes.check_workflow(workflow(gate=gate))
        self.assertEqual(len(problems), 1)
        self.assertIn("e2e", problems[0])

    def test_a_plan_key_that_is_not_an_output_fails(self):
        keys = changes.KEYS + ["full", "legacy"]
        for missing in keys:
            with self.subTest(missing=missing):
                problems = changes.check_workflow(workflow(outputs=[key for key in keys if key != missing]))
                self.assertEqual(problems, [f"changes: plan key `{missing}` is not a job output"])

    def test_outputs_end_where_the_outputs_block_ends(self):
        # A job-level env key named like the missing output is not an output.
        outputs = [key for key in changes.KEYS + ["full", "legacy"] if key != "legacy"]
        problems = changes.check_workflow(workflow(outputs=outputs, job_env="legacy"))
        self.assertEqual(problems, ["changes: plan key `legacy` is not a job output"])

    def test_a_python_windows_leg_that_ignores_the_plan_fails(self):
        problems = changes.check_workflow(workflow(windows_reads_plan=False))
        self.assertEqual(len(problems), 1)
        self.assertIn("python", problems[0])
        self.assertIn("python_windows", problems[0])

    def test_a_macos_leg_that_ignores_the_plan_fails(self):
        problems = changes.check_workflow(workflow(macos_reads_plan=False))
        self.assertEqual(len(problems), 1)
        self.assertIn("rust", problems[0])

    def test_the_command_exits_1_on_a_problem(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "ci.yml"
            path.write_text(workflow(gate=[]), encoding="utf-8")
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(changes.main(["check-workflow", str(path)]), 1)
            path.write_text(workflow(), encoding="utf-8")
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(changes.main(["check-workflow", str(path)]), 0)


if __name__ == "__main__":
    unittest.main()
