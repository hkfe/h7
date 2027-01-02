"""The CI plan, gate and workflow lint, .github/scripts/changes.py (no network)."""

import contextlib
import importlib.util
import io
import json
import os
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / ".github" / "scripts" / "changes.py"

spec = importlib.util.spec_from_file_location("changes", SCRIPT)
changes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(changes)


def runs(files, event="pull_request", labels=(), ref="", defaults=(), read_by_rust=(), diffed=False):
    result = changes.plan(event, files, labels, ref, defaults, read_by_rust, diffed=diffed)
    return {key for key in changes.KEYS if key not in changes.LEGS + changes.FLAGS and result[key]}


def pushed(files, ref="refs/heads/staging"):
    """What a push that ci.yml could diff runs."""
    return runs(files, event="push", ref=ref, diffed=True)


def legs(files, event="pull_request", labels=(), base="", head="", ref="", diffed=False, patch="", unpatched=(),
         root=None):
    """The legs the plan runs (windows, macos, python_windows), with the
    platform reasons worked out as the `plan` command does."""
    platform = changes.platform_reasons(root or ROOT, files, patch, unpatched)
    macos = changes.macos_reasons(root or ROOT, files, patch, unpatched)
    result = changes.plan(event, files, labels, ref, (), (), base, head, diffed=diffed, platform=platform, macos=macos)
    return {key for key in changes.LEGS if result[key]}


def hint(files, labels=(), patch="", unpatched=(), root=None, event="pull_request"):
    """The plan's platform notice, worked out as the `plan` command does."""
    platform = changes.platform_reasons(root or ROOT, files, patch, unpatched)
    macos = changes.macos_reasons(root or ROOT, files, patch, unpatched)
    result = changes.plan(event, files, labels, "", (), (), platform=platform, macos=macos)
    return changes.platform_hint(result, event, platform)


# One row per path rule in GROUPS: a path and every job it plans on a pull
# request.
PATHS = [
    
    # The recorded 0.5 event streams: the desktop's transcript test reads them.
    ("clients/desktop/test/fixtures/golden/v1/transcript/text.jsonl", {"desktop"}),
    ("clients/desktop/test/fixtures/golden/README.md", {"desktop"}),
    # Read by Rust tests from the TUI's folder.
    ("clients/tui/snap/v05/declare.ts", {"tui"}),
    # The TUI's sources also run h7-lints' client_facts.rs (rust).
    ("clients/tui/src/connection/env.ts", {"rust", "tui"}),
    ("clients/tui/src/model.ts", {"rust", "tui"}),
    ("clients/tui/src/view/app.tsx", {"rust", "tui"}),
    ("clients/tui/snap/golden/chats/fork.scene.ts", {"tui"}),
    ("clients/tui/src/view/palette.ts", {"rust", "tui"}),
    # Crates.
    ("server/threads/src/lib.rs", {"rust"}),
    ("devtools/lints/tests/it/imports.rs", {"rust"}),
    ("devtools/lints/codes.py", {"python", "rust"}),
    ("devtools/test-support/src/lib.rs", {"rust"}),
    ("devtools/wire-chaos/src/lib.rs", {"rust"}),
    ("devtools/fake-claude/src/main.rs", {"rust"}),
    ("devtools/h7-fuzz-targets/src/lib.rs", {"rust"}),
    ("devtools/fuzz/regressions/rules/case", {"rust"}),
    ("devtools/fuzz/fuzz_targets/rules.rs", set()),
    ("devtools/h7-snap/src/diff.rs", {"rust"}),
    ("devtools/h7-snap/fonts/OFL.txt", {"rust"}),
    ("devtools/h7-snap/publish.py", {"python", "rust"}),
    ("devtools/h7-snap/tests/corpus/wide.snap", {"rust", "tui"}),
    ("server/plugins/host/src/manifest/parse/v3.rs", {"docs", "index", "luau", "rust"}),
    ("server/plugins/host/src/manifest/services.rs", {"docs", "index", "luau", "python", "rust"}),
    ("server/plugins/host/tests/manifest/fixtures/types/core.d.luau", {"luau", "rust"}),
    ("devtools/manifest/src/main.rs", {"index", "rust"}),
    ("server/backends/claude/tests/fixtures/text.jsonl", {"python", "rust"}),
    # Legacy layout (branches from before layout C).
    ("crates/x/src/lib.rs", {"rust"}),
    ("tui/src/main.tsx", {"tui"}),
    # Plugins and the registry.
    ("plugins/motion/init.luau", {"index", "plugins"}),
    ("devtools/registry/build_index.py", {"index", "python"}),
    ("devtools/registry/gates.py", {"index", "plugins", "python"}),
    (".github/workflows/plugins.yml", {"actionlint", "plugins"}),
    ("devtools/registry/fixture/plugins/hello/src/init.luau", {"index", "plugins", "python"}),
    # The scope table the gates read: they check the registry against it.
    ("server/services/schema/gen/grants.json", {"plugins", "rust", "sdk"}),
    # The plugin API reference pages and the frozen bundle the guides check against.
    ("clients/tui/src/view/components.ts", {"rust", "tui"}),
    ("docs/plugins/api/tasks.md", {"python", "rust"}),
    # The plugin guides build plugins that CI checks and tests.
    ("docs/plugins/guide/testing.md", {"docs", "python"}),
    ("docs/plugins/guide/first-plugin.md", {"docs", "python", "rust"}),
    ("devtools/docs/examples.py", {"docs", "luau", "python"}),
    # The plugin API 3 types the h7 plugin types case loads in luau-lsp.
    ("server/plugins/runtime/types/Core.d.luau", {"docs", "luau", "rust"}),
    ("devtools/docs/types/services/Git.d.luau", {"luau", "python", "rust"}),
    # The plugin host and runtime decide whether a guide's plugin passes.
    ("server/plugins/host/src/grant.rs", {"docs", "rust"}),
    ("server/plugins/runtime/src/bridge.rs", {"docs", "rust"}),
    ("devtools/docs/types/h7.d.luau", {"python"}),
    ("docs/plugins/api.md", {"python"}),
    # Python tools and what their tests read.
    ("packaging/h7up/core.py", {"python"}),
    ("install.py", {"python"}),
    ("packaging/h7pkg/core.py", {"index", "python", "rust"}),
    ("devtools/plugins/plugin-toolchain.toml", {"luau", "python"}),
    (".gitattributes", {"rust"}),
    ("devtools/qa/fixtures/manifest/api-errors.toml", {"python", "rust"}),
    ("devtools/qa/parity/ledger.toml", set()),
    ("devtools/drift/drift.py", {"python"}),
    ("devtools/drift/reads.toml", {"python", "rust"}),
    (".github/CONTRIBUTING.md", {"python"}),
    ("infra/devboxes/shared/bench/bench.py", {"python"}),
    ("infra/devboxes/cli/remote.py", {"python"}),
    ("tools/devbox/__main__.py", {"python"}),
    # Workflows.
    (".github/workflows/site.yml", {"actionlint"}),
    (".github/workflows/parity.yml", {"actionlint"}),
    (".github/workflows/nightly.yml", {"actionlint", "python"}),
    (".github/workflows/release.yml", {"actionlint", "build"}),
    # Build inputs.
    ("devtools/scripts/build", {"build"}),
    ("clients/tui/package.json", {"build", "tui"}),
    (".github/scripts/release.py", {"build", "python"}),
    ("server/h7-server/build.rs", {"build", "rust"}),
    ("devtools/scripts/build.cmd", {"build"}),
    ("clients/tui/scripts/build.ts", {"build", "tui"}),
    # Gated elsewhere: the devbox infra (devbox.yml).
    ("infra/devboxes/devbox-us-1/terraform/vm.tf", set()),
    ("infra/devbox/nixos/flake.nix", set()),
    # The TS SDK; its sources also run h7-lints' client_facts.rs and its
    # generated half sdk_ts_fresh (rust). The TUI imports @h7/sdk, so every
    # SDK path runs the TUI's job too.
    ("sdk/ts/src/address.ts", {"rust", "sdk", "tui"}),
    ("sdk/ts/package.json", {"sdk", "tui"}),
    ("sdk/ts/scripts/gen.sh", {"sdk", "tui"}),
    ("sdk/ts/test/conn.test.ts", {"sdk", "tui"}),
    ("sdk/ts/src/gen/index.ts", {"rust", "sdk", "tui"}),
    # The generated errors page: h7-services-gen checks it is current.
    ("docs/errors.md", {"rust"}),
    # What the SDK generates from (and the generator), and the golden vectors
    # golden_contract.test.ts reads (a Rust re-bless runs it too).
    ("server/kernel/proto/envelope.proto", {"rust", "sdk"}),
    ("server/wire/proto/h7/wire/v1/link.proto", {"rust", "sdk"}),
    ("server/services/schema/thread.toml", {"rust", "sdk"}),
    ("server/services/gen/src/lib.rs", {"rust", "sdk"}),
    ("server/kernel/tests/golden/protowire/envelope.json", {"rust", "sdk"}),
    ("server/wire/tests/golden/link/hello.json", {"rust", "sdk"}),
    # Cross-crate test crates other than the release layer.
    # The workspace manifest and lock.
    ("Cargo.toml", {"rust"}),
    ("Cargo.lock", {"build", "rust"}),
    # Nightly bench baselines, and the criterion benches (a standalone
    # workspace the nightly job runs).
    ("devtools/bench/baselines/h7-warden.json", set()),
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

    def test_a_crate_plans_rust_only(self):
        files = ["server/kernel/src/lib.rs", "server/kernel/Cargo.toml"]
        # The manifest also runs desktop: its installers name the licence
        # of every server crate.
        self.assertEqual(runs(files[:1]), {"rust"})
        self.assertEqual(runs(files), {"rust"})
        self.assertEqual(legs(files), set())

    def test_a_new_crate_with_its_manifest_and_lock_lines(self):
        # A crate, its members line and its lock entries.
        files = ["server/kernel/src/lib.rs", "server/kernel/Cargo.toml", "Cargo.toml", "Cargo.lock"]
        # The root Cargo.toml runs desktop on the push, not here.
        self.assertEqual(runs(files), {"rust", "build"})

    def test_the_lockfile_plans_rust_on_linux_only(self):
        # affected.py tests every package for it (ALL).
        self.assertLessEqual({"rust", "build"}, runs(["Cargo.lock"]))
        self.assertEqual(legs(["Cargo.lock"]), set())
        self.assertEqual(legs(["Cargo.toml", "Cargo.lock"]), set())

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
        # .github/scripts/tests/test_release.py reads the lock file.
        self.assertEqual(runs(["clients/desktop/src-tauri/Cargo.lock"]), {"desktop", "python"})

    def test_what_the_desktop_builds_with_runs_it(self):
        for path in ("server/threads/src/lib.rs", "clients/tui/src/main.tsx", "plugins/celebrate/init.luau"):
            self.assertNotIn("desktop", runs([path], defaults=["status"]), path)
        # The root manifest, the lock and
        # the server's manifests (the installers' licence list), and the
        # toolchain and cargo settings: on pushes only.
        for path in ("Cargo.toml", "Cargo.lock", "server/threads/Cargo.toml", "rust-toolchain.toml", "clippy.toml",
                     ".cargo/config.toml"):
            self.assertNotIn("desktop", runs([path], defaults=["status"]), path)
            for ref in ("refs/heads/staging", "refs/heads/core-0.6"):
                self.assertIn("desktop", pushed([path], ref=ref), (path, ref))

    def test_the_release_layer_plans_nothing(self):
        paths = ["devtools/e2e/Cargo.toml", "devtools/e2e/tests/record_reopen.rs", "devtools/e2e/build.rs"]
        self.assertEqual(runs(paths), set())
        self.assertFalse(changes.plan("pull_request", paths, [])["build"])
        for path in paths:
            self.assertTrue(changes.matches(path, changes.NO_JOB), path)

    def test_ci_itself_runs_every_test_job_but_not_the_build(self):
        self.assertEqual(
            runs([".github/workflows/ci.yml"]),
            {"rust", "tui", "sdk", "desktop", "python", "index", "luau", "docs", "actionlint"},
        )

    def test_a_proto_or_schema_change_plans_the_sdk(self):
        for path in ["server/kernel/proto/envelope.proto", "server/services/schema/thread.toml"]:
            self.assertEqual(runs([path]), {"rust", "sdk"}, path)
        self.assertNotIn("sdk", runs(["server/kernel/src/lib.rs"]))
        self.assertNotIn("sdk", runs(["clients/tui/src/view/app.tsx"]))
        self.assertFalse(changes.matches("sdk/ts/src/address.ts", changes.NO_JOB))

    def test_an_sdk_change_runs_the_tuis_job(self):
        # The TUI imports @h7/sdk (file:../../sdk/ts): an SDK change that
        # breaks the TUI must fail its typecheck and tests in the same PR.
        self.assertEqual(runs(["sdk/ts/test/conn.test.ts"]), {"sdk", "tui"})

    def test_client_sources_run_the_client_facts_lint(self):
        # h7-lints' client_facts.rs reads clients/tui/src and sdk/ts/src: a
        # pull request that changes only them must run it (rust).
        for path in ["clients/tui/src/state/app.ts", "sdk/ts/src/client/ui.ts"]:
            self.assertIn("rust", runs([path]), path)
        self.assertNotIn("rust", runs(["clients/tui/test/app.test.ts"]))

    def test_the_bench_workspace_plans_no_job(self):
        for path in ["devtools/bench/Cargo.toml", "devtools/bench/compare.py"]:
            self.assertTrue(changes.matches(path, changes.NO_JOB), path)

    def test_full_events_run_everything(self):
        # `plugins` gates the changed plugins: a full run lists none.
        every = set(changes.KEYS) - {"coverage", "plugins"} - set(changes.LEGS) - set(changes.FLAGS)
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
            self.assertNotIn("build", runs(["server/threads/src/lib.rs"], event="push", ref=ref), ref)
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
                    code = changes.main(["plan", "--event", "pull_request", "--files", str(files)])
            finally:
                if old is not None:
                    os.environ["GITHUB_STEP_SUMMARY"] = old
        self.assertEqual(code, 0)
        lines = dict(line.split("=") for line in out.getvalue().split())
        self.assertEqual(lines["rust"], "true")
        self.assertEqual(lines["tui"], "false")
        self.assertEqual(lines["full"], "false")


class PluginsTest(unittest.TestCase):
    def test_a_plugin_only_change_runs_only_the_publish_gates(self):
        # Spec 14.1: plugins/** is gated by plugins.yml and the registry checks.
        only = runs(["plugins/celebrate/init.luau", "plugins/celebrate/README.md"], defaults=["chats"], read_by_rust=["discord"])
        self.assertEqual(only, {"plugins", "index"})

    def test_a_plugin_and_server_change_runs_both(self):
        both = runs(["plugins/discord/init.luau", "server/threads/src/lib.rs"])
        self.assertLessEqual({"plugins", "index", "rust"}, both)

    def test_a_default_plugin_runs_rust(self):
        for path in ("plugins/registry.toml", "plugins/chats/init.luau"):
            self.assertEqual(runs([path], defaults=["chats"]), {"plugins", "index", "rust"}, path)
        self.assertEqual(runs(["plugins/celebrate/init.luau"], defaults=["chats"]), {"plugins", "index"})

    def test_a_plugin_rust_tests_read_runs_rust(self):
        self.assertEqual(runs(["plugins/discord/init.luau"], read_by_rust=["discord"]), {"plugins", "index", "rust"})
        self.assertNotIn("rust", runs(["plugins/celebrate/init.luau"], read_by_rust=["discord"]))

    def test_the_gates_run_only_on_plugin_paths(self):
        for path in ("server/threads/src/lib.rs", "devtools/registry/build_index.py", "devtools/scripts/registry.py"):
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


class PushTest(unittest.TestCase):
    """A push to staging or v2 that ci.yml could diff (from staging)."""

    def test_coverage_follows_rust_on_a_diffed_staging_push(self):
        self.assertIn("coverage", pushed(["server/threads/src/lib.rs"]))
        self.assertIn("coverage", pushed(["devtools/fake-claude/src/main.rs"]))
        self.assertNotIn("coverage", pushed(["clients/tui/snap/v05/declare.ts"]))
        self.assertNotIn("coverage", pushed(["docs/a.md"]))
        self.assertNotIn("coverage", pushed(["server/threads/src/lib.rs"], ref="refs/heads/v2"))

    def test_a_diffed_staging_core_or_v2_push_runs_only_what_it_changed(self):
        for ref in ["refs/heads/staging", "refs/heads/core-0.6", "refs/heads/v2"]:
            self.assertEqual(pushed(["docs/a.md"], ref=ref), set(), ref)
            self.assertEqual(pushed(["clients/tui/snap/v05/declare.ts"], ref=ref), {"tui"}, ref)
            self.assertEqual(pushed(["packaging/h7up/cli.py"], ref=ref), {"python"}, ref)
            self.assertFalse(changes.plan("push", ["docs/a.md"], [], ref, diffed=True)["full"], ref)
        # The pull request's own rules: CI itself runs every test job.
        self.assertIn("rust", pushed([".github/workflows/ci.yml"]))

    def test_a_push_that_was_not_diffed_runs_everything(self):
        # A new branch, a force push, no green run, a failed compare.
        for ref in ["refs/heads/staging", "refs/heads/core-0.6", "refs/heads/v2"]:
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
    def test_a_pull_request_runs_rust_on_linux_only(self):
        for files in [
            ["server/threads/src/rules.rs"],
            ["Cargo.lock"],
            [".github/workflows/ci.yml"],
        ]:
            with self.subTest(files=files):
                self.assertIn("rust", runs(files))
                self.assertEqual(legs(files) - {"python_windows"}, set())

    def test_a_pull_request_never_runs_windows_by_itself(self):
        for files, patch in [
            (["server/wire/src/transport/windows/pipe.rs"], ""),
            (["server/threads/src/home.rs"], "@@ -1 +1 @@\n+#[cfg(windows)]\n"),
            (["server/kernel/src/paths.rs"], ""),
            (["server/backends/claude/src/process.rs"], ""),
        ]:
            with self.subTest(files=files):
                self.assertEqual(legs(files, patch=patch) - {"python_windows"}, set())

    def test_unix_and_macos_changes_run_macos(self):
        for files, patch in [
            (["server/wire/src/unix.rs"], ""),
            (["server/wire/src/transport/macos/mod.rs"], ""),
            (["server/threads/src/home.rs"], "@@ -1 +1 @@\n+#[cfg(unix)]\n"),
            (["server/threads/src/home.rs"], "@@ -1 +1 @@\n if cfg!(target_os = \"macos\") {\n"),
            (["server/threads/src/home.rs"], "@@ -1 +1 @@\n+use std::os::unix::fs::PermissionsExt;\n"),
            (["rust-toolchain.toml"], ""),
            (["server/h7-server/build.rs"], ""),
        ]:
            with self.subTest(files=files, patch=patch):
                self.assertEqual(legs(files, patch=patch) - {"python_windows"}, {"macos"})

    def test_labels_run_the_other_systems_on_a_pull_request(self):
        path = ["server/threads/src/rules.rs"]
        self.assertEqual(legs(path, labels=["ci:windows"]), {"windows"})
        self.assertEqual(legs(path, labels=["ci:macos"]), {"macos"})
        self.assertEqual(legs(path, labels=["ci:windows", "ci:macos"]), {"windows", "macos"})
        self.assertEqual(legs(path, labels=["ci:full"]), {"windows", "macos", "python_windows"})

    def test_master_and_release_pull_requests_run_every_system(self):
        # A full run: every job, so the python job's Windows leg too.
        path = ["server/threads/src/rules.rs"]
        every = {"windows", "macos", "python_windows"}
        self.assertEqual(legs(path, base="master"), every)
        self.assertEqual(legs(path, base="staging", head="release/v0.5.1"), every)
        self.assertEqual(legs(["README.md"], base="master"), every)
        self.assertEqual(legs(path, base="staging", head="fix/release-notes"), set())
        self.assertEqual(legs(path, base="core-0.6"), set())

    def test_the_legs_need_the_rust_job(self):
        # Packaging plans no job: nothing to run on another system.
        self.assertEqual(legs(["packaging/systemd/h7-server.service"]), set())
        self.assertEqual(legs(["clients/tui/snap/v05/declare.ts"], labels=["ci:windows", "ci:macos"]), set())

    def test_every_leg_runs_on_full_events(self):
        for event in ["push", "merge_group", "workflow_dispatch", "schedule"]:
            self.assertEqual(legs([], event=event), {"windows", "macos", "python_windows"}, event)

    def test_a_diffed_push_runs_every_leg_of_the_jobs_it_runs(self):
        for ref in ["refs/heads/staging", "refs/heads/core-0.6"]:
            push = {"event": "push", "ref": ref, "diffed": True}
            self.assertEqual(legs(["server/threads/src/rules.rs"], **push), {"windows", "macos"}, ref)
            self.assertEqual(legs(["devtools/qa/fixtures/semver.json"], **push), {"windows", "macos", "python_windows"}, ref)
            self.assertEqual(legs(["clients/tui/snap/v05/declare.ts"], **push), set(), ref)
            self.assertEqual(legs(["docs/a.md"], **push), set(), ref)

    def test_python_windows_runs_for_python_code_only(self):
        self.assertIn("python", runs(["devtools/qa/fixtures/semver.json"]))
        self.assertEqual(legs(["devtools/qa/fixtures/semver.json"]), set())
        self.assertEqual(legs(["docs/plugins/api/testing.md", "devtools/qa/parity/ledger.toml"]), set())
        for path in ["packaging/h7pkg/cli.py", ".github/scripts/tests/test_changes.py", "install.py", "devtools/scripts/dev.cmd",
                     "devtools/dev/shim.ps1", ".github/workflows/ci.yml"]:
            with self.subTest(path=path):
                self.assertIn("python_windows", legs([path]))


class BuildTargetsTest(unittest.TestCase):
    """An ordinary pull request builds two release targets; the rest build
    on pushes, the nightly, labels and release pull requests."""

    def test_an_ordinary_pull_request_builds_two_targets(self):
        result = changes.plan("pull_request", ["Cargo.lock"], [])
        self.assertTrue(result["build"])
        self.assertFalse(result["build_all"])

    def test_a_release_pull_request_is_a_full_run(self):
        for kwargs in [{"base": "master"}, {"base": "staging", "head": "release/v0.6.2"}]:
            with self.subTest(**kwargs):
                result = changes.plan("pull_request", ["docs/a.md"], [], **kwargs)
                self.assertTrue(result["full"])
                for key in ["rust", "tui", "sdk", "desktop", "python", "build", "build_all"]:
                    self.assertTrue(result[key], key)
                self.assertFalse(result["upload"])

    def test_labels_pushes_and_release_pull_requests_build_all(self):
        self.assertTrue(changes.plan("pull_request", ["Cargo.lock"], ["build"])["build_all"])
        self.assertTrue(changes.plan("pull_request", ["Cargo.lock"], ["preview"])["build_all"])
        self.assertTrue(changes.plan("pull_request", ["Cargo.lock"], [], base="master")["build_all"])
        self.assertTrue(changes.plan("pull_request", ["Cargo.lock"], [], head="release/v0.6.0")["build_all"])
        self.assertTrue(changes.plan("push", ["Cargo.lock"], [], "refs/heads/core-0.6", diffed=True)["build_all"])
        self.assertTrue(changes.plan("workflow_dispatch", [], [])["build_all"])

    def test_the_build_job_passes_the_targets(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        self.assertIn("targets: ${{ needs.changes.outputs.build_all == 'true' && 'all' || 'pr' }}", ci)
        build = (ROOT / ".github" / "workflows" / "build.yml").read_text(encoding="utf-8")
        self.assertIn("inputs.targets == 'pr'", build)


class DraftTest(unittest.TestCase):
    """A draft pull request runs the lints only."""

    def test_a_draft_plans_only_the_lints(self):
        files = ["server/threads/src/lib.rs", ".github/workflows/ci.yml", "docs/plugins/api/ui.md"]
        result = changes.plan("pull_request", files, [], draft=True)
        self.assertTrue(result["draft"])
        planned = {key for key in changes.KEYS if key not in changes.FLAGS and result[key]}
        self.assertEqual(planned, {"actionlint"})
        self.assertFalse(changes.plan("pull_request", files, [])["draft"])
        self.assertTrue(changes.plan("pull_request", files, [])["rust"])

    def test_draft_counts_on_pull_requests_only(self):
        result = changes.plan("push", ["server/threads/src/lib.rs"], [], "refs/heads/staging", diffed=True, draft=True)
        self.assertFalse(result["draft"])
        self.assertTrue(result["rust"])

    def test_a_draft_passes_the_gate(self):
        self.assertEqual(changes.gate(needs({"draft": "true", "rust": "false"}, rust="skipped")), [])

    def test_ready_for_review_starts_the_full_run(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        self.assertIn("types: [opened, synchronize, reopened, ready_for_review]", ci)
        self.assertIn("--jq '.draft'", ci)
        self.assertIn("flags+=(--draft)", ci)


class SyncTest(unittest.TestCase):
    """The core-0.6 sync pull request plans nothing without `ci:sync`, and
    its gate then fails."""

    def plan(self, labels=(), head="core-0.6", base="staging", event="pull_request"):
        return changes.plan(event, ["server/threads/src/lib.rs", "Cargo.lock"], labels, "", (), (), base, head)

    def test_the_sync_plans_nothing_without_the_label(self):
        result = self.plan()
        self.assertTrue(result["sync"])
        self.assertEqual([key for key in changes.KEYS if key != "sync" and result[key]], [])
        self.assertFalse(result["full"])

    def test_the_label_runs_it_like_any_pull_request(self):
        result = self.plan(labels=["ci:sync"])
        self.assertFalse(result["sync"])
        self.assertTrue(result["rust"])

    def test_other_heads_and_events_are_not_syncs(self):
        self.assertFalse(self.plan(head="fix/thing")["sync"])
        self.assertTrue(self.plan(head="fix/thing")["rust"])
        self.assertFalse(self.plan(event="push")["sync"])

    def test_the_gate_fails_an_unlabelled_sync(self):
        problems = changes.gate(needs({"sync": "true", "rust": "false"}, rust="skipped"))
        self.assertEqual(len(problems), 1)
        self.assertIn("ci:sync", problems[0])
        self.assertEqual(changes.gate(needs({"sync": "false", "rust": "false"}, rust="skipped")), [])

    def test_the_lint_job_skips_an_unlabelled_sync(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        start = ci.index("\n  lint:\n")
        body = ci[start:ci.index("\n    steps:", start)]
        self.assertIn("if: needs.changes.outputs.sync != 'true'", body)


class PlatformHintTest(unittest.TestCase):
    """A pull request that may behave differently on Windows or macOS gets a
    notice naming the labels; it runs Linux only all the same."""

    def test_server_code_without_platform_code_gets_no_notice(self):
        self.assertEqual(hint(["server/threads/src/rules.rs"], patch="@@ -1 +1 @@\n-a\n+b\n"), "")
        self.assertEqual(hint(["clients/tui/src/view/app.tsx"]), "")

    def test_a_diff_that_branches_on_the_platform_gets_a_notice(self):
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
                notice = hint(["server/threads/src/home.rs"], patch=f"@@ -1 +1 @@\n{line}\n")
                self.assertIn("ci:windows", notice)
                self.assertNotIn("windows", legs(["server/threads/src/home.rs"], patch=f"@@ -1 +1 @@\n{line}\n"))

    def test_a_file_without_a_diff_is_read_whole(self):
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "big.rs").write_text("fn a() {}\n#[cfg(windows)]\nfn b() {}\n", encoding="utf-8")
            (Path(d) / "plain.rs").write_text("fn a() {}\n", encoding="utf-8")
            self.assertEqual(changes.has_platform_code(d, ["big.rs", "plain.rs", "gone.rs"]), ["big.rs"])
            self.assertNotEqual(hint(["server/big.rs"], unpatched=["big.rs"], root=d), "")
            self.assertEqual(hint(["server/plain.rs"], unpatched=["plain.rs"], root=d), "")

    def test_platform_file_names_get_a_notice(self):
        # Files or folders named unix, macos, darwin, windows, platform, sys or os.
        for path in [
            "server/wire/src/unix.rs",
            "server/store/src/os/mod.rs",
            "server/wire/src/transport/windows/pipe.rs",
            "server/kernel/src/sys.rs",
            "server/threads/src/platform.rs",
            "devtools/fake-claude/src/macos.rs",
            "server/h7-server/src/ipc/pipe.rs",
            "server/backends/claude/src/process.rs",
            "devtools/fake-claude/src/spawn.rs",
            "server/kernel/src/paths.rs",
            "server/store/src/fs/atomic.rs",
        ]:
            with self.subTest(path=path):
                self.assertNotEqual(hint([path]), "")
        # Words that merely sound platform-specific do not.
        for path in [
            "server/store/src/lock.rs",
            "server/threads/src/plugins_lock.rs",
            "server/kernel/src/spawner.rs",
            "server/kernel/src/process_table.rs",
            "server/kernel/src/xpath.rs",
            "server/kernel/src/cosmos.rs",
            "server/kernel/src/unix_time.rs",
        ]:
            with self.subTest(path=path):
                self.assertEqual(hint([path]), "")

    def test_build_and_toolchain_inputs_get_a_notice(self):
        for path in ["rust-toolchain.toml", ".cargo/config.toml", "server/h7-server/build.rs"]:
            with self.subTest(path=path):
                self.assertNotEqual(hint([path]), "")
        # Manifests, the lock, nextest's config and CI's own files do not.
        for path in ["Cargo.lock", "Cargo.toml", "server/kernel/Cargo.toml", ".config/nextest.toml",
                     ".github/workflows/ci.yml", ".github/scripts/changes.py"]:
            with self.subTest(path=path):
                self.assertEqual(hint([path]), "")

    def test_the_notice_names_only_the_systems_that_do_not_run(self):
        # unix.rs runs macOS by itself: the notice is about Windows.
        notice = hint(["server/wire/src/unix.rs"])
        self.assertIn("ci:windows", notice)
        self.assertNotIn("ci:macos", notice)
        notice = hint(["server/kernel/src/paths.rs"])
        self.assertIn("ci:windows", notice)
        self.assertIn("ci:macos", notice)

    def test_no_notice_when_the_legs_run_or_rust_does_not(self):
        path = ["server/wire/src/unix.rs"]
        self.assertEqual(hint(path, labels=["ci:windows"]), "")
        self.assertEqual(hint(path, labels=["ci:full"]), "")
        self.assertEqual(hint(path, event="push"), "")
        self.assertEqual(hint(["packaging/systemd/h7-server.service"]), "")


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
        for keys in changes.JOB_KEYS.values():
            for key in keys:
                self.assertIn(f"      {key}: ${{{{ steps.plan.outputs.{key} }}}}\n", ci)

    def test_coverage_is_gated(self):
        self.assertEqual(len(changes.gate(needs({"coverage": "true"}, coverage="skipped"))), 1)
        self.assertEqual(changes.gate(needs({"coverage": "false"}, coverage="skipped")), [])
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        start = ci.index("\n  coverage:\n")
        job = ci[start:ci.index("\n    steps:", start)]
        self.assertIn("if: needs.changes.outputs.coverage == 'true'", job)

    def test_a_staging_core_or_v2_push_is_diffed(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        start = ci.index("      - name: Changed files (push)\n")
        step = ci[start:ci.index("\n      - name:", start + 1)]
        self.assertIn("github.event_name == 'push'", step)
        self.assertIn("refs/heads/staging", step)
        self.assertIn("refs/heads/v2", step)
        self.assertIn("refs/heads/core-0.6", step)
        self.assertIn("/compare/", step)
        self.assertIn("previous_filename", step)
        self.assertIn("diffed=true", step)
        self.assertIn("DIFFED: ${{ steps.push.outputs.diffed }}", ci)
        self.assertIn("(--diffed)", ci)
        self.assertEqual(changes.DIFF_REFS, ("refs/heads/staging", "refs/heads/core-0.6", "refs/heads/v2"))

    def test_every_gated_job_skipped_against_its_plan_fails(self):
        for job, keys in changes.JOB_KEYS.items():
            for key in keys:
                with self.subTest(job=job, key=key):
                    problems = changes.gate(needs({key: "true"}, **{job: "skipped"}))
                    self.assertEqual(len(problems), 1)
                    self.assertIn("should run", problems[0])

    def test_the_lint_job_must_run_unless_the_sync_skips_it(self):
        self.assertEqual(len(changes.gate(needs({"sync": "false"}, lint="skipped"))), 1)
        problems = changes.gate(needs({"sync": "true"}, lint="skipped"))
        self.assertEqual(len(problems), 1)
        self.assertIn("ci:sync", problems[0])
        self.assertEqual(changes.gate(needs({"sync": "false"}, lint="success")), [])

    def test_a_failed_plan_fails(self):
        data = needs({}, rust="skipped")
        data["changes"]["result"] = "failure"
        self.assertEqual(len(changes.gate(data)), 1)

    def test_main_exit_codes(self):
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(changes.main(["gate", json.dumps(needs({}, rust="success"))]), 0)
            self.assertEqual(changes.main(["gate", json.dumps(needs({}, rust="failure"))]), 1)


def workflow(gate=None, outputs=None, macos_reads_plan=True, windows_reads_plan=True, job_env="",
             rust_windows_reads_plan=True):
    """A small ci.yml: every gated job, a `changes` job with `outputs` (then
    a job-level `env:` holding `job_env`, if any), and a `ci` job that needs
    `gate`. The rust job has Windows and macOS legs, the python job a
    Windows leg."""
    gate = sorted(list(changes.JOB_KEYS) + changes.ALWAYS_JOBS) if gate is None else gate
    outputs = changes.KEYS + ["full"] if outputs is None else outputs
    matrix = "needs.changes.outputs.macos == 'true' && " if macos_reads_plan else ""
    rust_windows = (
        "        windows: ${{ needs.changes.outputs.windows }}\n" if rust_windows_reads_plan else ""
    )
    windows = "needs.changes.outputs.python_windows == 'true' && " if windows_reads_plan else ""
    others = "".join(
        f"  {job}:\n    needs: changes\n    runs-on: ubuntu-latest\n"
        + "".join(f"      - if: needs.changes.outputs.{key} == 'true'\n" for key in changes.STEP_KEYS.get(job, []))
        for job in sorted(list(changes.JOB_KEYS) + changes.ALWAYS_JOBS)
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
        + rust_windows
        + "  python:\n"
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
    def test_a_step_key_its_job_does_not_read_fails(self):
        text = workflow().replace("      - if: needs.changes.outputs.luau == 'true'\n", "")
        problems = changes.check_workflow(text)
        self.assertEqual(len(problems), 1)
        self.assertIn("lint", problems[0])
        self.assertIn("luau", problems[0])

    def test_a_workflow_that_agrees_passes(self):
        self.assertEqual(changes.check_workflow(workflow()), [])

    def test_a_gated_job_missing_from_ci_needs_fails(self):
        gate = [job for job in sorted(list(changes.JOB_KEYS) + changes.ALWAYS_JOBS) if job != "desktop"]
        problems = changes.check_workflow(workflow(gate=gate))
        self.assertEqual(len(problems), 1)
        self.assertIn("desktop", problems[0])

    def test_a_plan_key_that_is_not_an_output_fails(self):
        keys = changes.KEYS + ["full"]
        for missing in keys:
            with self.subTest(missing=missing):
                problems = changes.check_workflow(workflow(outputs=[key for key in keys if key != missing]))
                self.assertEqual(problems, [f"changes: plan key `{missing}` is not a job output"])

    def test_outputs_end_where_the_outputs_block_ends(self):
        # A job-level env key named like the missing output is not an output.
        outputs = [key for key in changes.KEYS + ["full"] if key != "full"]
        problems = changes.check_workflow(workflow(outputs=outputs, job_env="full"))
        self.assertEqual(problems, ["changes: plan key `full` is not a job output"])

    def test_a_python_windows_leg_that_ignores_the_plan_fails(self):
        problems = changes.check_workflow(workflow(windows_reads_plan=False))
        self.assertEqual(len(problems), 1)
        self.assertIn("python", problems[0])
        self.assertIn("python_windows", problems[0])

    def test_a_rust_windows_leg_that_ignores_the_plan_fails(self):
        problems = changes.check_workflow(workflow(rust_windows_reads_plan=False))
        self.assertEqual(len(problems), 1)
        self.assertIn("rust", problems[0])
        self.assertIn("outputs.windows", problems[0])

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
