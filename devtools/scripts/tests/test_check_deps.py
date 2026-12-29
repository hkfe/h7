"""The layout and dependency rules, devtools/scripts/check-deps.py: one passing and one
failing tree per rule, built in a temp folder (no cargo, no network)."""

import contextlib
import importlib.util
import io
import shutil
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "devtools" / "scripts" / "check-deps.py"

spec = importlib.util.spec_from_file_location("check_deps", SCRIPT)
check = importlib.util.module_from_spec(spec)
sys.modules["check_deps"] = check  # dataclasses look the module up
spec.loader.exec_module(check)


def crate(name, deps="", extra=""):
    return textwrap.dedent(
        f"""\
        [package]
        name = "{name}"
        version = "0.1.0"

        [dependencies]
        """
    ) + textwrap.dedent(deps) + textwrap.dedent(extra)


BASE = {
    "protocol/rust": crate("h7-protocol"),
    "server/h7-core": crate("h7-core", 'h7-protocol = { path = "../../protocol/rust" }\n'),
    "server/h7-server": crate(
        "h7-server", 'h7-core = { path = "../h7-core" }\nh7-protocol = { path = "../../protocol/rust" }\n'
    ),
    "devtools/fake-claude": crate("fake-claude"),
}


class Tree:
    """A temp repo: the root Cargo.toml lists `crates`' folders, and every
    file is "tracked" (the files list is passed explicitly)."""

    def __init__(self, crates=None, files=None, members=None, workspace_deps=""):
        self.dir = Path(tempfile.mkdtemp())
        self.files = []
        crates = dict(BASE if crates is None else crates)
        listed = list(crates) if members is None else members
        root = "[workspace]\nmembers = [" + ", ".join(f'"{m}"' for m in listed) + "]\n"
        if workspace_deps:
            root += "\n[workspace.dependencies]\n" + textwrap.dedent(workspace_deps)
        self.write("Cargo.toml", root)
        for folder, manifest in crates.items():
            self.write(f"{folder}/Cargo.toml", manifest)
        for path in check.PUBLIC_PATHS:
            self.write(path, "x\n")
        for path, text in (files or {}).items():
            self.write(path, text)

    def write(self, rel, text):
        path = self.dir / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        if rel not in self.files:
            self.files.append(rel)

    def rust(self):
        return check.rust_problems(self.dir, check.crates(self.dir, self.files), self.files)

    def ts(self):
        return check.ts_problems(self.dir, self.files)

    def layout(self):
        return check.layout_problems(self.dir, self.files)

    def apis(self):
        return check.apis_problems(self.dir, self.files)

    def close(self):
        shutil.rmtree(self.dir, ignore_errors=True)


class Base(unittest.TestCase):
    def tree(self, **kw):
        t = Tree(**kw)
        self.addCleanup(t.close)
        return t

    def assertRule(self, problems, rule):
        self.assertEqual(len(problems), 1, problems)
        self.assertIn(f": {rule}:", problems[0])
        self.assertTrue(problems[0].startswith("check-deps: "), problems[0])


class ZoneTest(unittest.TestCase):
    def test_zones(self):
        self.assertEqual(check.zone_of("protocol/rust/src/lib.rs"), "wire")
        self.assertEqual(check.zone_of("protocol/client/src/lib.rs"), "protocol")
        self.assertEqual(check.zone_of("server/h7-core/Cargo.toml"), "server")
        self.assertEqual(check.zone_of("clients/tui/src/main.tsx"), "client:tui")
        self.assertEqual(check.zone_of("devtools/fake-claude/"), "devtools")
        self.assertEqual(check.zone_of("tests/e2e-06/Cargo.toml"), "tests")
        self.assertIsNone(check.zone_of("tools/h7up/core.py"))
        self.assertEqual(check.zone_of("apis/tasks/Tasks.d.luau"), "apis")

    def test_an_apis_crate_is_refused(self):
        # apis/ is data: it uses nothing, and rule A1 refuses a crate in it.
        self.assertEqual(check.MAY_USE["apis"], ())
        with tempfile.TemporaryDirectory() as root:
            problems = check.apis_problems(Path(root), ["apis/x/Cargo.toml"])
        self.assertEqual(len(problems), 1, problems)
        self.assertIn(": A1:", problems[0])

    def test_the_apis_root_is_a_public_path(self):
        # `h7 plugin check` and the registry read it.
        self.assertIn("apis/apis.toml", check.PUBLIC_PATHS)


class RustTest(Base):
    def test_the_base_tree_passes(self):
        self.assertEqual(self.tree().rust(), [])

    def test_r1_wire_depends_on_nothing_internal(self):
        crates = dict(BASE)
        crates["protocol/rust"] = crate("h7-protocol", 'h7-core = { path = "../../server/h7-core" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R1")

    def test_r2_protocol_crates(self):
        crates = dict(BASE)
        crates["protocol/client"] = crate("h7-client", 'h7-protocol = { path = "../rust" }\n')
        self.assertEqual(self.tree(crates=crates).rust(), [])
        crates["protocol/client"] = crate("h7-client", 'h7-core = { path = "../../server/h7-core" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R2")

    def test_r3_server_crates(self):
        crates = dict(BASE)
        crates["clients/qa"] = crate("h7-qa")
        crates["server/h7-core"] = crate("h7-core", 'h7-qa = { path = "../../clients/qa" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R3")

    def test_r4_client_crates(self):
        crates = dict(BASE)
        crates["protocol/client"] = crate("h7-client", 'h7-protocol = { path = "../rust" }\n')
        crates["clients/qa"] = crate("h7-qa", 'h7-client = { path = "../../protocol/client" }\n')
        self.assertEqual(self.tree(crates=crates).rust(), [])
        crates["clients/qa"] = crate("h7-qa", 'h7-core = { path = "../../server/h7-core" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R4")

    def test_r5_devtools(self):
        crates = dict(BASE)
        crates["devtools/fake-claude"] = crate("fake-claude", "", '\n[dev-dependencies]\nh7-server = { path = "../../server/h7-server" }\n')
        self.assertEqual(self.tree(crates=crates).rust(), [])
        crates["clients/qa"] = crate("h7-qa")
        crates["devtools/fake-claude"] = crate("fake-claude", 'h7-qa = { path = "../../clients/qa" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R5")

    def test_r5_tests_crates(self):
        # A cross-crate test crate under tests/ is a member like devtools.
        crates = dict(BASE)
        crates["tests/e2e"] = crate("h7-e2e", 'h7-core = { path = "../../server/h7-core" }\n')
        self.assertEqual(self.tree(crates=crates).rust(), [])
        crates["clients/qa"] = crate("h7-qa")
        crates["tests/e2e"] = crate("h7-e2e", 'h7-qa = { path = "../../clients/qa" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R5")
        self.assertRule(self.tree(crates=crates, members=[m for m in crates if m != "tests/e2e"]).rust(), "R8")

    def test_r6_only_devtools_use_h7_server(self):
        crates = dict(BASE)
        crates["server/h7-lua"] = crate("h7-lua", 'h7-server = { path = "../h7-server" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R6")

    def test_r9_a_leaf_depends_on_nothing_internal(self):
        crates = dict(BASE)
        crates["server/h7-backend"] = crate("h7-backend")
        crates["server/h7-claude"] = crate("h7-claude", 'h7-backend = { path = "../h7-backend" }\n')
        self.assertEqual(self.tree(crates=crates).rust(), [])
        crates["server/h7-backend"] = crate("h7-backend", 'h7-protocol = { path = "../../protocol/rust" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R9")

    def test_r10_h7_core_builds_no_driver(self):
        crates = dict(BASE)
        crates["server/h7-backend"] = crate("h7-backend")
        crates["server/h7-claude"] = crate("h7-claude", 'h7-backend = { path = "../h7-backend" }\n')
        # Its tests may run a real driver; the crate itself may not.
        crates["server/h7-core"] = crate(
            "h7-core",
            'h7-backend = { path = "../h7-backend" }\n',
            '\n[dev-dependencies]\nh7-claude = { path = "../h7-claude" }\n',
        )
        self.assertEqual(self.tree(crates=crates).rust(), [])
        crates["server/h7-core"] = crate("h7-core", 'h7-claude = { path = "../h7-claude" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R10")
        crates["server/h7-codex"] = crate("h7-codex")
        crates["server/h7-core"] = crate(
            "h7-core", "", "\n[target.'cfg(windows)'.dependencies]\nh7-codex = { path = \"../h7-codex\" }\n"
        )
        self.assertRule(self.tree(crates=crates).rust(), "R10")

    def test_r10_reaches_through_internal_crates(self):
        crates = dict(BASE)
        crates["server/h7-claude"] = crate("h7-claude")
        crates["server/h7-history"] = crate("h7-history", 'h7-claude = { path = "../h7-claude" }\n')
        crates["server/h7-core"] = crate("h7-core", 'h7-history = { path = "../h7-history" }\n')
        problems = self.tree(crates=crates).rust()
        self.assertRule(problems, "R10")
        self.assertIn("through server/h7-history", problems[0])
        # A dev-dependency on the way does not count.
        crates["server/h7-history"] = crate(
            "h7-history", "", '\n[dev-dependencies]\nh7-claude = { path = "../h7-claude" }\n'
        )
        self.assertEqual(self.tree(crates=crates).rust(), [])

    def test_r10_reaches_through_a_target_build_dependency(self):
        crates = dict(BASE)
        crates["server/h7-claude"] = crate("h7-claude")
        crates["server/h7-history"] = crate(
            "h7-history", "", "\n[target.'cfg(windows)'.build-dependencies]\nh7-claude = { path = \"../h7-claude\" }\n"
        )
        crates["server/h7-core"] = crate("h7-core", 'h7-history = { path = "../h7-history" }\n')
        problems = self.tree(crates=crates).rust()
        self.assertRule(problems, "R10")
        self.assertIn("through server/h7-history", problems[0])

    def test_r10_matches_package_names_not_folders(self):
        # A driver moved to another folder is still a driver.
        crates = dict(BASE)
        crates["server/drivers/claude"] = crate("h7-claude")
        crates["server/h7-core"] = crate("h7-core", 'h7-claude = { path = "../drivers/claude" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R10")
        crates["server/h7-history"] = crate("h7-history", 'h7-claude = { path = "../drivers/claude" }\n')
        crates["server/h7-core"] = crate("h7-core", 'h7-history = { path = "../h7-history" }\n')
        problems = self.tree(crates=crates).rust()
        self.assertRule(problems, "R10")
        self.assertIn("through server/h7-history", problems[0])
        # So is h7-core in another folder.
        crates = dict(BASE)
        del crates["server/h7-core"]
        crates["server/core"] = crate("h7-core", 'h7-claude = { path = "../h7-claude" }\n')
        crates["server/h7-claude"] = crate("h7-claude")
        crates["server/h7-server"] = crate("h7-server", 'h7-core = { path = "../core" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R10")

    def test_r11_a_presence_provider_is_wired_only_in_h7_server(self):
        crates = dict(BASE)
        crates["server/h7-discord"] = crate("h7-discord")
        crates["server/h7-server"] = crate(
            "h7-server", 'h7-core = { path = "../h7-core" }\nh7-discord = { path = "../h7-discord" }\n'
        )
        crates["server/h7-lua"] = crate("h7-lua", 'h7-core = { path = "../h7-core" }\n')
        self.assertEqual(self.tree(crates=crates).rust(), [])
        crates["server/h7-lua"] = crate("h7-lua", 'h7-discord = { path = "../h7-discord", optional = true }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R11")

    def test_r11_the_activity_service_may_wire_the_presence_provider(self):
        crates = dict(BASE)
        crates["server/h7-discord"] = crate("h7-discord")
        crates["server/services/impl/activity"] = crate(
            "h7-svc-activity", 'h7-discord = { path = "../../../h7-discord" }\n'
        )
        self.assertEqual(self.tree(crates=crates).rust(), [])
        crates["server/services/impl/notify"] = crate(
            "h7-svc-notify", 'h7-discord = { path = "../../../h7-discord" }\n'
        )
        self.assertRule(self.tree(crates=crates).rust(), "R11")

    def l0_crates(self):
        crates = dict(BASE)
        crates["server/errors"] = crate("h7-errors")
        crates["server/config"] = crate("h7-config", 'h7-errors = { path = "../errors" }\n')
        crates["server/trace"] = crate(
            "h7-trace",
            'h7-errors = { path = "../errors" }\n',
            "\n[dev-dependencies]\nh7-config.workspace = true\n",
        )
        crates["server/kernel"] = crate("h7-kernel")
        crates["server/test-support"] = crate("h7-test-support")
        return crates

    def test_r12_l0_crates_use_only_their_allowed_list(self):
        tree = self.tree(crates=self.l0_crates(), workspace_deps='h7-config = { path = "server/config" }\n')
        self.assertEqual(tree.rust(), [])

    def test_r12_l0_tests_may_use_their_own_testing_feature_and_the_test_helpers(self):
        workspace_deps = 'h7-config = { path = "server/config" }\nh7-test-support = { path = "server/test-support" }\n'
        crates = self.l0_crates()
        crates["server/kernel"] = crate(
            "h7-kernel",
            "",
            '\n[dev-dependencies]\nh7-kernel = { path = ".", features = ["testing"] }\n'
            "h7-test-support.workspace = true\n",
        )
        crates["server/config"] = crate(
            "h7-config",
            'h7-errors = { path = "../errors" }\n',
            '\n[dev-dependencies]\nh7-test-support = { path = "../test-support" }\n',
        )
        self.assertEqual(self.tree(crates=crates, workspace_deps=workspace_deps).rust(), [])

    def test_r12_every_table_rename_and_path_is_refused(self):
        workspace_deps = (
            'h7-errors = { path = "server/errors" }\nh7-config = { path = "server/config" }\n'
            'kernel = { path = "server/kernel" }\n'
        )
        cases = {
            "normal": ("server/config", crate("h7-config", 'h7-kernel = { path = "../kernel" }\n')),
            "dev": ("server/errors", crate("h7-errors", "", '\n[dev-dependencies]\nh7-config = { path = "../config" }\n')),
            "build": ("server/kernel", crate("h7-kernel", "", '\n[build-dependencies]\nh7-errors = { path = "../errors" }\n')),
            "target": (
                "server/trace",
                crate("h7-trace", "", "\n[target.'cfg(unix)'.dependencies]\nh7-kernel = { path = \"../kernel\" }\n"),
            ),
            "rename": ("server/config", crate("h7-config", 'k = { package = "h7-kernel", path = "../kernel" }\n')),
            "workspace": ("server/kernel", crate("h7-kernel", "h7-errors.workspace = true\n")),
            "workspace rename": (
                "server/config",
                crate("h7-config", 'kernel = { workspace = true, package = "h7-kernel" }\n'),
            ),
            "test helpers outside dev": (
                "server/errors",
                crate("h7-errors", 'h7-test-support = { path = "../test-support" }\n'),
            ),
            "test helpers on an internal crate": (
                "server/test-support",
                crate("h7-test-support", 'h7-kernel = { path = "../kernel" }\n'),
            ),
            "outside path": ("server/errors", crate("h7-errors", 'local = { path = "../local" }\n')),
            "server crate": ("server/kernel", crate("h7-kernel", 'h7-core = { path = "../h7-core" }\n')),
        }
        for name, (folder, manifest) in cases.items():
            with self.subTest(name):
                crates = self.l0_crates()
                crates[folder] = manifest
                self.assertRule(self.tree(crates=crates, workspace_deps=workspace_deps).rust(), "R12")

    def test_r12_matches_package_names_not_folders(self):
        crates = dict(BASE)
        crates["server/odd-place"] = crate("h7-errors", 'h7-core = { path = "../h7-core" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R12")

    def test_r7_h7_names_are_path_dependencies(self):
        crates = dict(BASE)
        crates["server/h7-core"] = crate("h7-core", 'h7-protocol = "0.2"\n')
        self.assertRule(self.tree(crates=crates).rust(), "R7")
        crates["server/h7-core"] = crate("h7-core", 'h7-protocol = { git = "https://example.invalid/h7" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R7")

    def test_r8_members_match_the_tree(self):
        self.assertRule(self.tree(members=[m for m in BASE if m != "devtools/fake-claude"]).rust(), "R8")
        self.assertRule(self.tree(members=list(BASE) + ["server/gone"]).rust(), "R8")
        crates = dict(BASE)
        crates["crates/old"] = crate("old")
        problems = self.tree(crates=crates, members=list(BASE)).rust()
        self.assertRule(problems, "R8")
        self.assertIn("crates/old/Cargo.toml", problems[0])

    def test_r8_only_the_standalone_workspaces_can_be_excluded(self):
        # cargo-fuzz's devtools/fuzz and the benches' devtools/bench.
        for path in check.STANDALONE:
            with self.subTest(path=path):
                tree = self.tree()
                tree.write(f"{path}/Cargo.toml", crate("h7-own", extra="\n[workspace]\n"))
                self.assertRule(tree.rust(), "R8")
                root = (tree.dir / "Cargo.toml").read_text(encoding="utf-8")
                tree.write("Cargo.toml", root + f'exclude = ["{path}", "devtools/other"]\n')
                self.assertEqual(tree.rust(), [])
                # Its dependencies are still checked.
                tree.write(f"{path}/Cargo.toml", crate("h7-own", 'h7-core = "0.2"\n', "\n[workspace]\n"))
                self.assertRule(tree.rust(), "R7")
                # Excluding another folder does not make it standalone.
                tree.write(f"{path}/Cargo.toml", crate("h7-own", extra="\n[workspace]\n"))
                tree.write("devtools/other/Cargo.toml", crate("other"))
                self.assertRule(tree.rust(), "R8")

    def test_r8_excluded_spike_workspace_is_allowed(self):
        tree = self.tree()
        tree.write("spike/Cargo.toml", '[workspace]\nmembers = ["*"]\nexclude = ["target"]\n')
        tree.write("spike/core/Cargo.toml", crate("spike-core"))
        problems = tree.rust()
        self.assertEqual(len(problems), 2, problems)
        self.assertTrue(all(": R8: " in p for p in problems), problems)
        root = (tree.dir / "Cargo.toml").read_text(encoding="utf-8")
        tree.write("Cargo.toml", root + 'exclude = ["spike"]\n')
        self.assertEqual(tree.rust(), [])

    def test_the_desktop_app_has_its_own_workspace_and_the_client_rules(self):
        tree = self.tree()
        app, own = "clients/desktop/src-tauri/Cargo.toml", "\n[workspace]\n"
        tree.write(app, crate("h7-desktop", 'h7-protocol = { path = "../../../protocol/rust" }\n', own))
        self.assertRule(tree.rust(), "R8")
        root = (tree.dir / "Cargo.toml").read_text(encoding="utf-8")
        tree.write("Cargo.toml", root + 'exclude = ["clients/desktop/src-tauri"]\n')
        self.assertEqual(tree.rust(), [])
        tree.write(app, crate("h7-desktop", 'h7-core = { path = "../../../server/h7-core" }\n', own))
        self.assertRule(tree.rust(), "R4")

    def test_cargo_fuzz_inherits_from_its_own_workspace(self):
        tree = self.tree()
        root = (tree.dir / "Cargo.toml").read_text(encoding="utf-8")
        tree.write("Cargo.toml", root + 'exclude = ["devtools/fuzz"]\n')
        own = '\n[workspace]\n\n[workspace.dependencies]\n'
        # A path through its own table is a path from its own folder.
        tree.write(
            "devtools/fuzz/Cargo.toml",
            crate("h7-fuzz", "h7-core.workspace = true\n", own + 'h7-core = { path = "../../server/h7-core" }\n'),
        )
        self.assertEqual(tree.rust(), [])
        # A registry h7-* crate through it is still R7.
        tree.write(
            "devtools/fuzz/Cargo.toml",
            crate("h7-fuzz", "helper.workspace = true\n", own + 'helper = { package = "h7-core", version = "0.2" }\n'),
        )
        self.assertRule(tree.rust(), "R7")

    def test_a_renamed_dependency_is_an_edge(self):
        crates = dict(BASE)
        crates["server/h7-lua"] = crate("h7-lua", 'srv = { package = "h7-server", path = "../h7-server" }\n')
        self.assertRule(self.tree(crates=crates).rust(), "R6")

    def test_a_workspace_dependency_is_resolved_through_the_root(self):
        crates = dict(BASE)
        crates["protocol/rust"] = crate("h7-protocol", "h7-core.workspace = true\n")
        tree = self.tree(crates=crates, workspace_deps='h7-core = { path = "server/h7-core" }\n')
        self.assertRule(tree.rust(), "R1")

    def test_a_target_specific_dependency_is_an_edge(self):
        crates = dict(BASE)
        crates["server/h7-lua"] = crate(
            "h7-lua", "", "\n[target.'cfg(windows)'.build-dependencies]\nh7-server = { path = \"../h7-server\" }\n"
        )
        problems = self.tree(crates=crates).rust()
        self.assertRule(problems, "R6")
        self.assertIn("(build-dependencies)", problems[0])

    def test_an_allow_entry_permits_an_edge(self):
        crates = dict(BASE)
        crates["server/h7-lua"] = crate("h7-lua", 'h7-server = { path = "../h7-server" }\n')
        tree = self.tree(crates=crates)
        old = dict(check.ALLOW)
        check.ALLOW[("server/h7-lua", "server/h7-server")] = "test"
        self.addCleanup(lambda: (check.ALLOW.clear(), check.ALLOW.update(old)))
        self.assertEqual(tree.rust(), [])


class TsTest(Base):
    def test_t1_own_files_and_protocol_ts_pass(self):
        files = {
            "clients/tui/src/a.ts": 'import { b } from "./b"\nimport type { M } from "../../../protocol/ts/index"\n',
            "clients/tui/src/b.ts": "export const b = 1\n",
            "clients/tui/test/a.test.ts": 'import { b } from "../src/b"\nimport { x } from "bun:test"\n',
        }
        self.assertEqual(self.tree(files=files).ts(), [])

    def test_t1_reaching_outside_fails(self):
        for spec_ in ['"../../web/src/x"', '"../../../server/h7-core/x"']:
            files = {"clients/tui/src/a.ts": f"import {{ x }} from {spec_}\n"}
            self.assertRule(self.tree(files=files).ts(), "T1")

    def test_t1_dynamic_import_require_and_reexport(self):
        for line in ['await import("../../web/x")', 'require("../../web/x")', 'export * from "../../web/x"']:
            files = {"clients/tui/src/a.ts": line + "\n"}
            self.assertRule(self.tree(files=files).ts(), "T1")

    def test_comments_and_template_literals_are_not_imports(self):
        text = (
            '// import { x } from "../../web/x"\n'
            '/* import { y } from "../../web/y" */\n'
            'const code = `import { z } from "../../web/z"`\n'
            'const url = "https://example.invalid" // from "../../web/q"\n'
        )
        self.assertEqual(check.ts_imports(text), [])
        self.assertEqual(self.tree(files={"clients/tui/src/a.ts": text}).ts(), [])


class LayoutTest(Base):
    def test_l1_old_folders_are_empty(self):
        self.assertEqual(self.tree().layout(), [])
        self.assertRule(self.tree(files={"tui/src/main.tsx": "x\n"}).layout(), "L1")
        self.assertRule(self.tree(files={"crates/x/src/lib.rs": "x\n"}).layout(), "L1")

    def test_l2_public_paths_exist(self):
        tree = self.tree()
        tree.files.remove("devtools/scripts/build")
        self.assertRule(tree.layout(), "L2")


GENERATED = "// @generated by devtools/apigen from apis/. Do not edit.\n"
# A stand-in apigen whose outputs are one file.
APIGEN = "print('server/h7-api/src/gen/kept.rs')\n"


class ApisTest(Base):
    def test_a1_definitions_docs_and_examples_pass(self):
        files = {
            "apis/apis.toml": "x\n",
            "apis/tasks/service.toml": "x\n",
            "apis/tasks/Tasks.d.luau": "x\n",
            "apis/tasks/CHANGELOG.md": "x\n",
            "apis/tasks/examples/spawn.luau": "x\n",
            "apis/_fail/spawn-nothing-is-nil.luau": "x\n",
        }
        self.assertEqual(self.tree(files=files).apis(), [])

    def test_a1_anything_else_fails(self):
        for rel in ("apis/tasks/helper.lua", "apis/tasks/Cargo.toml", "apis/tasks/notes/a.luau", "apis/a.luau"):
            with self.subTest(rel):
                self.assertRule(self.tree(files={rel: "x\n"}).apis(), "A1")

    def test_a2_generated_files_are_apigen_outputs(self):
        files = {"devtools/apigen/gen.py": APIGEN, "server/h7-api/src/gen/kept.rs": GENERATED}
        self.assertEqual(self.tree(files=files).apis(), [])
        files["server/h7-api/src/gen/gone.rs"] = GENERATED
        problems = self.tree(files=files).apis()
        self.assertRule(problems, "A2")
        self.assertIn("server/h7-api/src/gen/gone.rs", problems[0])

    def test_a2_the_header_may_follow_a_first_line(self):
        for first in ("--!strict\n", "{\n"):
            with self.subTest(first):
                files = {"devtools/apigen/gen.py": APIGEN, "server/h7-api/types/gone.d.luau": first + GENERATED}
                self.assertRule(self.tree(files=files).apis(), "A2")

    def test_a2_the_header_must_be_near_the_top(self):
        files = {"devtools/apigen/gen.py": APIGEN, "docs/a.md": "# A\n\ntext\n" + GENERATED}
        self.assertEqual(self.tree(files=files).apis(), [])

    def test_a2_skips_apigen_goldens(self):
        files = {"devtools/apigen/gen.py": APIGEN, "devtools/apigen/tests/golden/apis/x.rs": GENERATED}
        self.assertEqual(self.tree(files=files).apis(), [])

    def test_a2_skips_the_docs_copy_of_apigen_pages(self):
        files = {"devtools/apigen/gen.py": APIGEN, "devtools/docs/tests/fixtures/apigen-api/ui.md": GENERATED}
        self.assertEqual(self.tree(files=files).apis(), [])

    def test_a2_without_apigen_fails(self):
        self.assertRule(self.tree(files={"server/x.rs": GENERATED}).apis(), "A2")


class RepoTest(unittest.TestCase):
    def test_this_repo_has_no_problems(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = check.main([str(ROOT)])
        self.assertEqual(code, 0, out.getvalue())
        self.assertTrue(out.getvalue().startswith("check-deps: ok"), out.getvalue())


if __name__ == "__main__":
    unittest.main()
