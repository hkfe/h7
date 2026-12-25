"""The affected Rust packages, .github/scripts/affected.py, on metadata in
`cargo metadata --no-deps` form built from this repo's own manifests (no
cargo, no network)."""

import contextlib
import importlib.util
import io
import json
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "affected.py"

spec = importlib.util.spec_from_file_location("affected", SCRIPT)
affected = importlib.util.module_from_spec(spec)
spec.loader.exec_module(affected)


def workspace_metadata():
    """What `cargo metadata --no-deps` says about this workspace's packages
    and their path dependencies (the only part affected.py reads)."""
    packages = []
    root = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    for manifest in sorted(ROOT / member / "Cargo.toml" for member in root["workspace"]["members"]):
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        deps = []
        tables = [(None, data)] + list((data.get("target") or {}).items())
        for kind_key, kind in [("dependencies", None), ("dev-dependencies", "dev"), ("build-dependencies", "build")]:
            for _, table in tables:
                for name, spec_ in (table.get(kind_key) or {}).items():
                    dep = {"name": name, "kind": kind}
                    if isinstance(spec_, dict) and "path" in spec_:
                        dep["path"] = str((manifest.parent / spec_["path"]).resolve())
                    deps.append(dep)
        packages.append(
            {"name": data["package"]["name"], "manifest_path": str(manifest.resolve()), "dependencies": deps}
        )
    return {"workspace_root": str(ROOT.resolve()), "packages": packages}


META = workspace_metadata()
EVERY = {p["name"] for p in META["packages"]}


class AffectedTest(unittest.TestCase):
    def check(self, files):
        return affected.affected(META, files)

    def test_the_workspace_is_what_this_test_expects(self):
        for name in ["h7-protocol", "h7-core", "h7-claude", "h7-history", "h7-lua", "h7-manifest", "h7-server", "fake-claude"]:
            self.assertIn(name, EVERY)

    def test_nothing_rust(self):
        self.assertEqual(self.check(["README.md", "clients/tui/src/main.tsx"]), [])

    def test_a_leaf_crate_is_itself(self):
        self.assertEqual(self.check(["server/h7-server/src/main.rs"]), ["h7-server"])

    def test_reverse_dependencies_are_included(self):
        self.assertEqual(
            self.check(["server/h7-history/src/lib.rs"]),
            ["h7-core", "h7-fuzz-targets", "h7-history", "h7-lua", "h7-server"],
        )
        # Only h7-server wires the presence provider (check-deps R11).
        self.assertEqual(self.check(["server/h7-discord/src/lib.rs"]), ["h7-discord", "h7-server"])
        self.assertEqual(self.check(["server/h7-lua/tests/scripts.rs"]), ["h7-fuzz-targets", "h7-lua", "h7-server"])

    def test_fixtures_belong_to_their_crate(self):
        self.assertEqual(
            self.check(["server/h7-claude/tests/fixtures/text.jsonl"]),
            ["fake-claude", "h7-claude", "h7-core", "h7-fuzz-targets", "h7-lua", "h7-server"],
        )

    def test_core_folders_run_the_core_lints(self):
        # h7-lints scans the 0.6 core folders; nothing depends on it.
        for path in ["server/store/src/log.rs", "server/config/src/lib.rs"]:
            self.assertIn("h7-lints", self.check([path]), path)
        self.assertNotIn("h7-lints", self.check(["server/h7-server/src/main.rs"]))

    def test_fuzz_regressions_run_the_replay(self):
        self.assertEqual(self.check(["devtools/fuzz/regressions/scrub/case"]), ["h7-fuzz-targets"])

    def test_the_drift_manifest_tests_the_parser(self):
        found = self.check(["devtools/drift/reads.toml", "server/h7-server/src/main.rs"])
        self.assertIn("h7-claude", found)
        self.assertIn("h7-server", found)

    def test_everything(self):
        for path in [
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            "protocol/rust/src/message.rs",
            "clients/tui/src/protocol.ts",
            "devtools/fake-claude/src/main.rs",
            ".config/nextest.toml",
            ".github/workflows/ci.yml",
        ]:
            self.assertEqual(self.check([path]), "all", path)

    def test_plugins_are_tested_from_rust(self):
        self.assertEqual(
            self.check(["plugins/motion/init.luau"]),
            ["h7-fuzz-targets", "h7-lua", "h7-manifest", "h7-server"],
        )
        found = self.check(["tools/h7pkg/core.py"])
        self.assertTrue({"h7-manifest", "h7-server"} <= set(found), found)

    def test_the_server_embeds_the_plugin_toolchain(self):
        self.assertEqual(self.check(["tools/plugin-toolchain.toml"]), ["h7-server"])
        self.assertEqual(self.check(["tools/plugin-toolchain/h7.yml"]), ["h7-server"])
        self.assertEqual(self.check([".gitattributes"]), ["h7-server"])

    def test_the_tuis_env_list_tests_the_core(self):
        found = self.check(["clients/tui/src/connection/env.ts"])
        self.assertIn("h7-core", found)

    def test_apis_tests_h7_api(self):
        # h7-api's method-set test reads apis/<key>/*.d.luau; its
        # dependents are tested with it, the rest of the workspace is not.
        found = self.check(["apis/tasks/Tasks.d.luau"])
        self.assertIn("h7-api", found)
        self.assertNotEqual(found, "all")
        self.assertNotIn("h7-claude", found)

    def test_shared_fixtures_test_the_manifest_crate(self):
        # Its reverse dependencies are tested with it (h7-lua and
        # h7-server check plugins with it), and nothing that does not use it.
        for path in ["qa/fixtures/semver.json", "server/h7-manifest/src/lib.rs"]:
            found = self.check([path])
            self.assertTrue({"h7-manifest", "h7-lua", "h7-server"} <= set(found), found)
            self.assertNotIn("h7-claude", found)
            self.assertNotIn("h7-protocol", found)

    def test_files_a_crates_tests_read_from_other_parts_of_the_repo(self):
        # The TUI's capabilities (h7-qa checks its golden clients declare
        # them), with a change elsewhere in the same push.
        found = self.check(["clients/tui/src/connection/declare.ts", "README.md", "server/h7-lua/src/api.rs"])
        self.assertIn("h7-qa", found)
        self.assertIn("h7-lua", found)
        self.assertEqual(self.check(["clients/tui/src/connection/declare.ts"]), ["h7-qa"])
        for path in ["qa/golden/scenarios/approvals/denied.toml", "protocol/conformance/hello-v7.toml"]:
            self.assertEqual(self.check([path, "clients/tui/src/main.tsx"]), ["h7-qa"], path)

    def test_the_service_schema_and_the_generated_ts_sdk_test_the_generator(self):
        # Neither sits in a crate folder: h7-services-gen's tests read them.
        for path in ["server/services/schema/thread.toml", "sdk/ts/src/gen/index.ts"]:
            found = self.check([path])
            self.assertIn("h7-services-gen", found, path)
            self.assertNotEqual(found, "all", path)
        self.assertEqual(self.check(["sdk/ts/src/address.ts"]), [])

    def test_all_packages_is_all(self):
        files = [f"server/{p}/src/lib.rs" for p in ["h7-claude", "h7-history", "h7-discord", "h7-manifest"]]
        files.append("devtools/fake-claude/src/lib.rs")
        self.assertEqual(self.check(files), "all")

    def test_main_prints_packages(self):
        with tempfile.TemporaryDirectory() as d:
            meta = Path(d) / "meta.json"
            meta.write_text(json.dumps(META), encoding="utf-8")
            files = Path(d) / "files"
            files.write_text("server/h7-server/src/lib.rs\n", encoding="utf-8")
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                affected.main(["--metadata", str(meta), "--files", str(files)])
        self.assertEqual(out.getvalue().strip(), "h7-server")


if __name__ == "__main__":
    unittest.main()
