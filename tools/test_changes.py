"""The CI plan and gate, .github/scripts/changes.py (no git, no network)."""

import importlib.util
import json
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "changes.py"

spec = importlib.util.spec_from_file_location("changes", SCRIPT)
changes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(changes)


def runs(files, event="pull_request", labels=(), ref="", defaults=(), read_by_rust=(), diffed=False):
    result = changes.plan(event, files, labels, ref, defaults, read_by_rust, diffed=diffed)
    return {key for key in changes.KEYS if key not in changes.LEGS and result[key]}


def pushed(files, ref="refs/heads/staging"):
    """What a push that ci.yml could diff runs."""
    return runs(files, event="push", ref=ref, diffed=True)


def legs(files, event="pull_request", labels=(), base="", head="", ref="", diffed=False):
    """The legs the plan runs (windows, macos, python_windows)."""
    result = changes.plan(event, files, labels, ref, (), (), base, head, diffed)
    return {key for key in changes.LEGS if result[key]}


def hint(files, labels=(), patch="", unpatched=(), root=None, event="pull_request"):
    """The plan's platform notice, worked out as the `plan` command does."""
    platform = changes.platform_reasons(root or ROOT, files, patch, unpatched)
    result = changes.plan(event, files, labels, "", (), ())
    return changes.platform_hint(result, event, platform)


class PlanTest(unittest.TestCase):
    def test_docs_only_runs_nothing(self):
        self.assertEqual(runs(["README.md", "docs/x/y.md", "CHANGELOG.md", "site/index.html"]), set())

    def test_no_files_runs_nothing(self):
        self.assertEqual(runs([]), set())

    def test_qa_scenarios_run_rust_and_qa(self):
        self.assertEqual(runs(["qa/scenarios/smoke/open-send.toml"]), {"rust", "e2e", "qa", "snap"})
        self.assertEqual(runs(["protocol/conformance/hello-v6.toml"]), {"rust", "e2e", "desktop", "qa", "snap", "luau"})
        # The golden captures: h7-qa parses their scenarios and checks them.
        self.assertEqual(runs(["qa/golden/v1/transcript/text.jsonl"]), {"rust", "tui", "e2e", "qa", "snap"})
        # The TUI's tests read the golden frames.
        self.assertIn("tui", runs(["qa/golden/v1/transcript/tool-kinds.snap"]))
        # The TUI's golden test reads h7-qa's spawn.rs.
        self.assertIn("tui", runs(["devtools/h7-qa/src/spawn.rs"]))
        # h7-qa checks the TUI's capabilities.
        self.assertIn("rust", runs(["clients/tui/src/connection/declare.ts"]))
        # Their TUI render is drawn in the snap job, which every TUI change runs.
        self.assertIn("snap", runs(["clients/tui/snap/golden/chats/fork.scene.ts"]))
        self.assertIn("snap", runs(["qa/golden/v1/chats/fork.snap"]))
        # The manifest fixtures are the Python tools' and the server's, not h7-qa's.
        self.assertNotIn("qa", runs(["qa/fixtures/manifest/api-errors.toml"]))

    def test_a_crate_runs_rust_and_e2e(self):
        self.assertEqual(runs(["server/h7-core/src/lib.rs"]), {"rust", "e2e", "qa", "snap", "luau"})

    def test_the_protocol_runs_the_tui_too(self):
        self.assertEqual(runs(["protocol/rust/src/message.rs"]), {"rust", "e2e", "desktop", "qa", "snap", "tui", "luau"})

    def test_tui_source(self):
        self.assertEqual(runs(["clients/tui/src/view/app.tsx"]), {"tui", "e2e", "snap"})

    def test_generated_protocol_is_checked_from_rust(self):
        self.assertEqual(runs(["clients/tui/src/protocol.ts"]), {"tui", "e2e", "snap", "rust"})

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

    def test_the_tuis_env_list_is_checked_from_rust(self):
        self.assertEqual(runs(["clients/tui/src/connection/env.ts"]), {"tui", "e2e", "snap", "rust"})

    def test_plugin_registry(self):
        self.assertEqual(runs(["plugins/motion/init.luau"]), {"plugins", "index"})
        for path in ("plugins/registry.toml", "plugin-registry/index.v2.json", "server/h7-lua/src/api_version.rs"):
            self.assertIn("index", runs([path]), path)
        # The frozen v1 indexes are not plugins: only the index job reads them.
        self.assertEqual(runs(["plugin-registry/index.json"]), {"index"})
        self.assertEqual(runs(["devtools/registry/build_index.py"]), {"python", "index"})

    def test_a_plugin_only_change_runs_only_the_publish_gates(self):
        # Spec 14.1: plugins/** is gated by plugins.yml (and the registry
        # checks), not by the Rust, TUI and e2e jobs.
        only = runs(["plugins/celebrate/init.luau", "plugins/celebrate/README.md"], defaults=["chats"], read_by_rust=["discord"])
        self.assertEqual(only, {"plugins", "index"})
        for key in ("rust", "tui", "e2e", "qa", "snap", "luau"):
            self.assertNotIn(key, only, key)

    def test_a_plugin_and_server_change_runs_both(self):
        both = runs(["plugins/discord/init.luau", "server/h7-core/src/lib.rs"])
        self.assertLessEqual({"plugins", "index", "rust", "e2e", "luau"}, both)

    def test_what_the_server_embeds_runs_the_registry_test_snap_qa_and_e2e(self):
        # build.rs embeds registry.toml's default plugins: a change to one,
        # or to the list, changes the server, its Rust tests and the e2e
        # tests that drive their commands (not the TUI unit tests).
        for path in ("plugins/registry.toml", "plugins/chats/init.luau"):
            self.assertEqual(runs([path], defaults=["chats"]), {"plugins", "index", "rust", "luau", "snap", "qa", "e2e", "desktop"}, path)
        self.assertEqual(runs(["plugins/celebrate/init.luau"], defaults=["chats"]), {"plugins", "index"})

    def test_a_plugin_rust_tests_read_runs_rust(self):
        # h7-lua's isolation.rs include_str!s plugins/discord; h7-server's
        # tests/dispatch.rs loads plugins/dispatch.
        # tools/test_apis_bundle.py reads plugins/dispatch/src/agent.luau too.
        for name in ("discord", "dispatch", "models"):
            path = "plugins/dispatch/src/agent.luau" if name == "dispatch" else f"plugins/{name}/init.luau"
            got = runs([path], read_by_rust=["discord", "dispatch", "models"])
            python = {"python"} if name == "dispatch" else set()
            self.assertEqual(got, {"plugins", "index", "rust"} | python, name)
        self.assertNotIn("rust", runs(["plugins/celebrate/init.luau"], read_by_rust=["discord"]))

    def test_the_repo_lists_the_plugins_rust_tests_read(self):
        read = changes.rust_plugins(ROOT)
        for name in ("discord", "dispatch", "backend"):
            self.assertIn(name, read)
        # docs/plugins/contract.md is not a plugin.
        self.assertNotIn("contract", read)
        self.assertNotIn("celebrate", read)
        self.assertEqual(changes.rust_plugins(ROOT / "no-such-dir"), [])

    def test_the_repo_lists_its_default_plugins(self):
        defaults = changes.default_plugins(ROOT)
        self.assertIn("chats", defaults)
        self.assertNotIn("celebrate", defaults)
        self.assertEqual(changes.default_plugins(ROOT / "no-such-dir"), [])

    def test_a_change_to_the_gates_runs_them(self):
        # plugins.yml then gates its fixture plugin (gates.py targets).
        for path in (
            "devtools/registry/gates.py",
            "devtools/registry/fixture/plugins/hello/init.luau",
            ".github/workflows/plugins.yml",
        ):
            self.assertIn("plugins", runs([path]), path)

    def test_the_gates_run_only_on_plugin_paths(self):
        for path in ("server/h7-core/src/lib.rs", "devtools/registry/build_index.py", "plugin-registry/index.json"):
            self.assertNotIn("plugins", runs([path]), path)
        # A full run has no changed plugin to gate.
        self.assertNotIn("plugins", runs([], event="push", ref="refs/heads/staging"))
        self.assertIn("plugins", runs(["plugins/git/plugin.toml"], labels=["ci:full"]))

    def test_the_luau_runtime_runs_the_plugin_specs(self):
        for path in ("server/h7-lua/src/runtime.rs", "server/h7-server/src/plugin_test.rs", "Cargo.lock"):
            self.assertIn("luau", runs([path]), path)
        for path in ("clients/tui/src/view/app.tsx", "qa/scenarios/smoke/open-send.toml", "devtools/fake-claude/src/main.rs"):
            self.assertNotIn("luau", runs([path]), path)

    def test_apis(self):
        # The layout test (python), the type bundle under luau-lsp (luau),
        # apigen's drift and semver gates (apis), and what apis/ feeds:
        # h7-api's method-set test (rust), the generated components (tui)
        # and the manifest's service list (index).
        fed = {"python", "luau", "apis", "rust", "tui", "index"}
        self.assertEqual(runs(["apis/log/Log.d.luau"]), fed)
        self.assertEqual(runs(["apis/apis.toml"]), fed)
        self.assertEqual(runs(["apis/tasks/CHANGELOG.md"]), fed)
        self.assertEqual(runs([".github/scripts/apis_bundle.py"]), {"python", "luau"})
        # test_tokens_cover_the_tui_palette reads the TUI palette.
        self.assertEqual(runs(["clients/tui/src/view/palette.ts"]), {"tui", "e2e", "snap", "python"})
        # test_apis_bundle.py also reads these.
        self.assertIn("python", runs(["plugins/approvals/src/match.luau"]))
        self.assertEqual(runs(["CONTRIBUTING.md"]), {"python"})
        self.assertEqual(runs(["server/h7-lua/src/settings_form.rs"]), {"rust", "e2e", "qa", "snap", "python", "luau"})
        self.assertEqual(runs(["server/h7-lua/src/http.rs"]), {"rust", "e2e", "qa", "snap", "python", "luau"})
        # test_apis_bundle.py reads api.rs (v1 path rule) and store.rs (Storage's files).
        self.assertIn("python", runs(["server/h7-lua/src/api.rs"]))
        self.assertIn("python", runs(["server/h7-lua/src/store.rs"]))
        # and net/tests.rs (the v1 redirect and Secret host tests Net cites).
        self.assertIn("python", runs(["server/h7-server/src/net/tests.rs"]))
        # and complete.rs (the v1 h7.complete isolation Model keeps).
        self.assertIn("python", runs(["server/h7-claude/src/complete.rs"]))
        # and the v1 Notify limits (notify.rs, h7-notify).
        self.assertIn("python", runs(["server/h7-server/src/notify.rs"]))
        self.assertIn("python", runs(["server/h7-notify/src/lib.rs"]))
        self.assertIn("python", runs(["plugins/discord/plugin.toml"]))

    def test_apigen(self):
        # devtools/apigen's tests run in the python job; `--check` and the
        # semver gate in the apis job.
        self.assertEqual(runs(["devtools/apigen/gen.py"]), {"python", "apis"})
        self.assertEqual(runs(["devtools/apigen/tests/fixtures/apis/apis.toml"]), {"python", "apis"})

    def test_apigen_outputs_run_the_drift_check(self):
        # A hand edit to a generated file fails `gen.py --check`.
        for path in [
            "server/h7-api/src/gen/registry.rs",
            "server/h7-api/types/h7.d.luau",
            "server/h7-manifest/src/gen/services.rs",
            "protocol/rust/src/view/components.json",
            "clients/tui/src/view/components.ts",
            "clients/desktop/src/view/components.ts",
            "docs/plugins/api/tasks.md",
        ]:
            self.assertIn("apis", runs([path]), path)
        self.assertNotIn("apis", runs(["server/h7-core/src/lib.rs"]))
        self.assertNotIn("apis", runs(["docs/plugins/guide.md"]))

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
        paths = {"/".join(re.findall(r'"([^"]+)"', chain))
                 for chain in re.findall(r'ROOT((?:\s*/\s*"[^"]+")+)', text)}
        paths = {p for p in paths if not p.startswith("apis")}
        self.assertIn("server/h7-lua/src/settings_form.rs", paths)
        for path in sorted(paths):
            self.assertIn("python", runs([path]), path)

    def test_contributing_names_every_server_file_that_plans_python(self):
        # The CI table must list each server source file in the python group.
        table = (ROOT / "CONTRIBUTING.md").read_text(encoding="utf-8")
        for path in changes.GROUPS["python"]:
            if path.startswith("server/") and path.endswith(".rs"):
                self.assertIn(f"`{path}`", table, path)

    def test_python_tools(self):
        self.assertEqual(runs(["tools/h7up/core.py"]), {"python"})
        self.assertEqual(runs(["install.py"]), {"python"})
        self.assertEqual(runs(["tools/h7pkg/core.py"]), {"python", "index", "rust"})
        self.assertEqual(runs(["tools/plugin-toolchain.toml"]), {"python", "rust"})
        self.assertEqual(runs(["tools/plugin-toolchain/stylua.toml"]), {"python", "rust"})
        # The toolchain tests check the Luau line endings there.
        self.assertEqual(runs([".gitattributes"]), {"rust"})
        self.assertEqual(runs(["qa/fixtures/manifest/api-storage.toml"]), {"python", "rust"})
        # The API reference is checked against the definitions.
        self.assertEqual(runs(["docs/plugins/api.md"]), {"python"})
        self.assertIn("python", runs(["server/h7-lua/types/h7.d.luau"]))

    def test_the_parity_ledger_runs_python(self):
        # tools/test_parity.py checks the ledger and its script.
        self.assertEqual(runs(["qa/parity/ledger.toml"]), {"python"})
        self.assertEqual(runs(["qa/parity/coverage.py"]), {"python"})
        # It also runs parity.yml's step.
        self.assertEqual(runs([".github/workflows/parity.yml"]), {"python", "actionlint"})

    def test_drift_and_its_fixtures(self):
        self.assertEqual(runs(["devtools/drift/drift.py"]), {"python"})
        self.assertEqual(runs(["devtools/drift/reads.toml"]), {"rust", "e2e", "qa", "snap", "python"})
        for name in ["text.jsonl", "shape.json"]:
            self.assertEqual(runs([f"server/h7-claude/tests/fixtures/{name}"]), {"rust", "e2e", "qa", "snap", "python", "luau"})

    def test_the_manifest_checker_runs_the_index_job(self):
        self.assertEqual(runs(["server/h7-manifest/src/parse/v3.rs"]), {"rust", "e2e", "qa", "snap", "index", "luau"})
        self.assertEqual(runs(["server/h7-manifest/src/lib.rs"]), {"rust", "e2e", "qa", "snap", "index", "luau"})
        # test_apis_bundle.py also reads parse/names.rs (the plugin name limit).
        self.assertEqual(
            runs(["server/h7-manifest/src/parse/names.rs"]), {"rust", "e2e", "qa", "snap", "index", "luau", "python"}
        )
        # scripts/registry.py reads the service registry.
        self.assertEqual(
            runs(["server/h7-manifest/src/services.rs"]), {"rust", "e2e", "qa", "snap", "index", "python", "luau"}
        )

    def test_workflows_run_actionlint(self):
        self.assertEqual(runs([".github/workflows/site.yml"]), {"actionlint"})
        self.assertEqual(runs([".github/workflows/dispatch-bot.yml"]), {"actionlint", "python"})
        # tools/test_v2_branch.py reads them.
        for name in ["nightly.yml", "nightly-branch.yml", "v2-sync.yml"]:
            self.assertEqual(runs([f".github/workflows/{name}"]), {"actionlint", "python"}, name)

    def test_ci_itself_runs_every_test_job_but_not_the_build(self):
        self.assertEqual(
            runs([".github/workflows/ci.yml"]),
            {"rust", "tui", "e2e", "desktop", "qa", "snap", "python", "index", "luau", "apis", "actionlint"},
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
        for path in ["server/h7-server/src/main.rs", "clients/tui/src/main.tsx", "clients/desktop/src-tauri/build.rs", "README.md"]:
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
            "devtools/fake-claude/src/main.rs",
            "devtools/h7-snap/src/render.rs",
        ]:
            self.assertIn("snap", runs([path]), path)
        self.assertNotIn("snap", runs(["docs/dispatch.md"]))
        self.assertNotIn("snap", runs(["plugins/chats/init.luau"]))
        self.assertNotIn("snap", runs(["tools/h7pkg/semver.py"]))

    def test_the_snapshot_corpus_runs_the_tui_writer_test(self):
        self.assertIn("tui", runs(["devtools/h7-snap/tests/corpus/wide.snap"]))

    def test_legacy_paths_still_plan(self):
        # Branches from before the move to layout C (check-deps fails them).
        self.assertEqual(runs(["crates/x/src/lib.rs"]), {"rust", "e2e", "qa", "snap", "luau"})
        self.assertEqual(runs(["tui/src/main.tsx"]), {"tui", "e2e"})

    def test_the_devbox_infra_is_tested_by_its_own_workflow(self):
        # devbox.yml tests infra/devbox/ (scheduler, Terraform, the flake).
        for path in [
            "infra/devbox/scheduler/devbox_scheduler/jobs.py",
            "infra/devbox/terraform/vm.tf",
            "infra/devbox/nixos/flake.nix",
            "infra/devbox/README.md",
        ]:
            self.assertEqual(runs([path]), set(), path)
            self.assertTrue(changes.matches(path, changes.NO_JOB), path)
        # tools/test_devbox_bench.py reads the benchmark script.
        self.assertEqual(runs(["infra/devbox/bench/bench.py"]), {"python"})
        self.assertEqual(runs(["tools/devbox/remote.py"]), {"python"})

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
        # `plugins` gates the changed plugins: a full run lists none.
        every = set(changes.KEYS) - {"coverage", "plugins"} - set(changes.LEGS)
        for event in ["push", "merge_group", "workflow_dispatch", "schedule"]:
            self.assertEqual(runs([], event=event), every, event)
        self.assertEqual(runs(["README.md"], labels=["ci:full"]), every - {"upload"})

    def test_a_staging_push_builds_only_for_build_inputs(self):
        self.assertNotIn("build", runs(["server/h7-core/src/lib.rs"], event="push", ref="refs/heads/staging"))
        self.assertIn("build", runs(["Cargo.lock"], event="push", ref="refs/heads/staging"))
        self.assertIn("build", runs([], event="push", ref="refs/heads/master"))
        self.assertIn("rust", runs([], event="push", ref="refs/heads/staging"))

    def test_a_v2_push_builds_only_for_build_inputs(self):
        # nightly.yml builds v2 every night too (the nightly-v2 channel).
        self.assertNotIn("build", runs(["server/h7-core/src/lib.rs"], event="push", ref="refs/heads/v2"))
        self.assertIn("build", runs(["Cargo.lock"], event="push", ref="refs/heads/v2"))
        self.assertIn("rust", runs([], event="push", ref="refs/heads/v2"))
        self.assertNotIn("coverage", runs([], event="push", ref="refs/heads/v2"))

    def test_coverage_only_on_staging_pushes(self):
        self.assertIn("coverage", runs([], event="push", ref="refs/heads/staging"))
        self.assertNotIn("coverage", runs([], event="push", ref="refs/heads/master"))
        self.assertNotIn("coverage", runs([], event="merge_group", ref="refs/heads/staging"))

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
        lines = dict(line.split("=") for line in out.getvalue().split())
        self.assertEqual(lines["tui"], "true")
        self.assertEqual(lines["rust"], "false")
        self.assertEqual(lines["full"], "false")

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
            ["server/h7-core/src/rules.rs"],
            ["server/h7-server/src/ipc/pipe.rs"],
            ["Cargo.lock", "rust-toolchain.toml", "server/h7-server/build.rs"],
            [".github/workflows/ci.yml"],
        ]:
            self.assertIn("rust", runs(files), files)
            self.assertEqual(legs(files) - {"python_windows"}, set(), files)

    def test_labels_run_the_other_systems_on_a_pull_request(self):
        path = ["server/h7-core/src/rules.rs"]
        self.assertEqual(legs(path, labels=["ci:windows"]), {"windows"})
        self.assertEqual(legs(path, labels=["ci:macos"]), {"macos"})
        self.assertEqual(legs(path, labels=["ci:windows", "ci:macos"]), {"windows", "macos"})
        self.assertEqual(legs(path, labels=["ci:full"]), {"windows", "macos", "python_windows"})

    def test_master_and_release_pull_requests_run_every_system(self):
        path = ["server/h7-core/src/rules.rs"]
        self.assertEqual(legs(path, base="master"), {"windows", "macos"})
        self.assertEqual(legs(path, base="staging", head="release/v0.5.1"), {"windows", "macos"})
        self.assertEqual(legs(path, base="staging", head="fix/release-notes"), set())

    def test_the_legs_need_a_job_with_that_leg(self):
        # Packaging plans no job: nothing to run on another system.
        self.assertEqual(legs(["packaging/systemd/h7-server.service"]), set())
        self.assertEqual(legs(["README.md"], base="master"), set())

    def test_every_leg_runs_on_full_events(self):
        for event in ["push", "merge_group", "workflow_dispatch", "schedule"]:
            self.assertEqual(legs([], event=event), {"windows", "macos", "python_windows"}, event)

    def test_a_diffed_push_runs_every_leg_of_the_jobs_it_runs(self):
        staging = {"event": "push", "ref": "refs/heads/staging", "diffed": True}
        self.assertEqual(legs(["server/h7-core/src/rules.rs"], **staging), {"windows", "macos"})
        self.assertEqual(legs(["apis/ui/UI.d.luau"], **staging), {"windows", "macos", "python_windows"})
        # The TUI runs snap, whose macOS leg follows `macos`; rust does not run.
        self.assertEqual(legs(["clients/tui/src/view/app.tsx"], **staging), {"macos"})
        self.assertEqual(legs(["docs/a.md"], **staging), set())

    def test_python_windows_runs_for_python_code_only(self):
        self.assertIn("python", runs(["apis/ui/UI.d.luau"]))
        self.assertEqual(legs(["apis/ui/UI.d.luau"]), set())
        self.assertEqual(legs(["docs/plugins/api/testing.md", "qa/parity/ledger.toml"]), set())
        for path in ["tools/h7pkg/cli.py", "tools/test_apis_bundle.py", "install.py", "scripts/dev.cmd",
                     "devtools/dev/shim.ps1", ".github/workflows/ci.yml"]:
            self.assertIn("python_windows", legs([path]), path)

    def test_the_matrices_follow_the_legs(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        self.assertIn("windows: ${{ steps.plan.outputs.windows }}", ci)
        self.assertIn("macos: ${{ steps.plan.outputs.macos }}", ci)
        start = ci.index("\n  rust:\n")
        self.assertIn("needs.changes.outputs.windows == 'true'", ci[start:ci.index("\n    steps:", start)])
        self.assertIn("python_windows: ${{ steps.plan.outputs.python_windows }}", ci)
        for job in ["rust", "qa", "snap"]:
            start = ci.index(f"\n  {job}:\n")
            body = ci[start:ci.index("\n    steps:", start)]
            self.assertIn("needs.changes.outputs.macos == 'true'", body, job)
            self.assertIn("macos-latest", body, job)
            self.assertNotIn("os: [", body, job)
        start = ci.index("\n  python:\n")
        body = ci[start:ci.index("\n    steps:", start)]
        self.assertIn("needs.changes.outputs.python_windows == 'true'", body)
        self.assertNotIn("os: [", body)


def needs(plan_outputs, **results):
    data = {"changes": {"result": "success", "outputs": plan_outputs}}
    for job, result in results.items():
        data[job] = {"result": result, "outputs": {}}
    return data


class PlatformHintTest(unittest.TestCase):
    """A pull request that may behave differently on Windows or macOS gets a
    notice naming the labels; it runs Linux only all the same."""

    def test_server_code_without_platform_code_gets_no_notice(self):
        self.assertEqual(hint(["server/h7-core/src/rules.rs"], patch="@@ -1 +1 @@\n-a\n+b\n"), "")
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
            notice = hint(["server/h7-core/src/home.rs"], patch=f"@@ -1 +1 @@\n{line}\n")
            self.assertIn("ci:windows", notice, line)
            self.assertIn("ci:macos", notice, line)

    def test_a_file_without_a_diff_is_read_whole(self):
        import tempfile

        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "big.rs").write_text("fn a() {}\n#[cfg(windows)]\nfn b() {}\n", encoding="utf-8")
            (Path(d) / "plain.rs").write_text("fn a() {}\n", encoding="utf-8")
            self.assertEqual(changes.has_platform_code(d, ["big.rs", "plain.rs", "gone.rs"]), ["big.rs"])
            self.assertNotEqual(hint(["server/big.rs"], unpatched=["big.rs"], root=d), "")
            self.assertEqual(hint(["server/plain.rs"], unpatched=["plain.rs"], root=d), "")

    def test_platform_file_names_get_a_notice(self):
        for path in [
            "server/h7-core/src/plugins_lock.rs",
            "devtools/h7-qa/src/spawn.rs",
            "server/h7-server/src/ipc/pipe.rs",
            "server/h7-claude/src/process.rs",
        ]:
            self.assertNotEqual(hint([path]), "", path)
        # The plugin API's Windows service is not the operating system.
        self.assertEqual(hint(["server/h7-server/src/services/windows.rs"]), "")

    def test_build_and_toolchain_inputs_get_a_notice(self):
        for path in ["Cargo.lock", "server/h7-server/Cargo.toml", "rust-toolchain.toml", "server/h7-server/build.rs",
                     ".github/workflows/ci.yml", ".github/scripts/changes.py", ".config/nextest.toml"]:
            self.assertNotEqual(hint([path]), "", path)

    def test_no_notice_when_the_legs_run_or_rust_does_not(self):
        path = ["server/h7-server/src/ipc/pipe.rs"]
        self.assertEqual(hint(path, labels=["ci:windows", "ci:macos"]), "")
        self.assertEqual(hint(path, labels=["ci:full"]), "")
        self.assertEqual(hint(path, event="push"), "")
        self.assertEqual(hint(["packaging/systemd/h7-server.service"]), "")


class GateTest(unittest.TestCase):
    def test_skipped_irrelevant_jobs_pass(self):
        self.assertEqual(changes.gate(needs({"rust": "false"}, rust="skipped", tui="success")), [])

    def test_a_failure_fails(self):
        self.assertEqual(changes.gate(needs({}, rust="failure")), ["rust: failure"])

    def test_a_cancelled_job_fails(self):
        self.assertEqual(changes.gate(needs({}, e2e="cancelled")), ["e2e: cancelled"])

    def test_a_skipped_job_that_should_have_run_fails(self):
        problems = changes.gate(needs({"rust": "true"}, rust="skipped"))
        self.assertEqual(len(problems), 1)
        self.assertIn("should run", problems[0])

    def test_qa_snap_and_plugins_are_gated(self):
        for job in ["qa", "snap", "plugins"]:
            self.assertEqual(changes.JOB_KEYS[job], job)
            self.assertEqual(len(changes.gate(needs({job: "true"}, **{job: "skipped"}))), 1, job)
            self.assertEqual(changes.gate(needs({job: "true"}, **{job: "failure"})), [f"{job}: failure"])

    def test_perf_is_gated_with_qa(self):
        self.assertEqual(changes.JOB_KEYS["perf"], "qa")
        self.assertEqual(len(changes.gate(needs({"qa": "true"}, perf="skipped"))), 1)
        self.assertEqual(changes.gate(needs({"qa": "false"}, perf="skipped")), [])
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        start = ci.index("\n  perf:\n")
        job = ci[start:ci.index("\n\n  #", start + 1)]
        self.assertIn("needs.changes.outputs.qa == 'true'", job)
        self.assertIn("h7-qa perf", job)

    def test_the_ci_job_needs_every_gated_job(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        gate = ci[ci.index("\n  ci:\n"):]
        line = next(l for l in gate.splitlines() if l.strip().startswith("needs:"))
        listed = {n.strip() for n in line.split("[", 1)[1].split("]", 1)[0].split(",")}
        self.assertLessEqual(set(changes.JOB_KEYS), listed)

    def test_ci_runs_for_the_v2_branch(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        on = ci[ci.index("\non:\n"):ci.index("\npermissions:")]
        push = on[on.index("  push:"):on.index("  pull_request:")]
        self.assertIn("v2", push.split("branches:", 1)[1].split("\n", 1)[0])
        # pull_request has no branch filter: pull requests into v2 run too.
        self.assertEqual(on.split("  pull_request:", 1)[1].split("\n", 1)[0].strip(), "")
        self.assertNotIn("branches", on.split("  pull_request:", 1)[1].split("  merge_group:", 1)[0])
        # v2 pushes save the Rust cache its pull requests restore.
        self.assertIn("save-if: ${{ github.ref == 'refs/heads/staging' || github.ref == 'refs/heads/v2' }}", ci)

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

    def test_apis_is_gated(self):
        self.assertEqual(changes.JOB_KEYS["apis"], "apis")
        self.assertEqual(len(changes.gate(needs({"apis": "true"}, apis="skipped"))), 1)

    def test_the_apis_job_runs_the_drift_check_and_the_semver_gate(self):
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        start = ci.index("\n  apis:\n")
        job = ci[start:ci.index("\n\n  #", start + 1)]
        self.assertIn("needs.changes.outputs.apis == 'true'", job)
        self.assertIn("devtools/apigen/gen.py --check", job)
        self.assertIn("devtools/apigen/gen.py semver --base", job)
        self.assertIn("apis: ${{ steps.plan.outputs.apis }}", ci)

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


if __name__ == "__main__":
    unittest.main()
