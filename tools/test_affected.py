"""The affected Rust packages, .github/scripts/affected.py.

The algorithm runs on synthetic `cargo metadata --no-deps` fixtures (no
cargo, no network), so the tests do not change when the workspace does.
One lint checks the path lists against this repo's tracked files."""

import contextlib
import importlib.util
import io
import json
import subprocess
import tempfile
import tomllib
import unittest
from fnmatch import fnmatchcase
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "affected.py"

spec = importlib.util.spec_from_file_location("affected", SCRIPT)
affected = importlib.util.module_from_spec(spec)
spec.loader.exec_module(affected)

WS = Path(tempfile.gettempdir()) / "ws"


def package(name, folder, *deps):
    """A package in metadata form. `deps` are (name, kind) or
    (name, kind, rename); a name starting with `crates.io:` has no path."""
    dependencies = []
    for dep in deps:
        dep_name, kind, *rename = dep
        entry = {"name": dep_name.removeprefix("crates.io:"), "kind": kind}
        if not dep_name.startswith("crates.io:"):
            entry["path"] = str(WS / "somewhere" / dep_name)
        if rename:
            entry["rename"] = rename[0]
        dependencies.append(entry)
    manifest = WS / folder / "Cargo.toml" if folder else WS / "Cargo.toml"
    return {"name": name, "manifest_path": str(manifest), "dependencies": dependencies}


def metadata(*packages):
    return {"workspace_root": str(WS), "packages": list(packages)}


# base <- mid (normal, renamed in code) <- top (dev); base <- gen (build);
# nested sits inside mid's folder; lone has no edges; h7-e2e is
# release-only; the root package depends on top.
GRAPH = metadata(
    package("root", "", ("top", None)),
    package("base", "crates/base", ("crates.io:serde", None)),
    package("mid", "crates/mid", ("base", None, "b")),
    package("top", "crates/top", ("mid", "dev")),
    package("gen", "tools/gen", ("base", "build")),
    package("nested", "crates/mid/fixtures/nested"),
    package("lone", "crates/lone"),
    package("h7-e2e", "tests/e2e", ("base", "dev")),
)

# Every package EXTRA names, as a leaf crate, so a path's result is
# exactly the EXTRA rows it matches.
EXTRA_NAMES = sorted({name for names in affected.EXTRA.values() for name in names})
LEAVES = metadata(*(package(name, f"leaves/{name}") for name in EXTRA_NAMES))


class AlgorithmTest(unittest.TestCase):
    def check(self, files, meta=GRAPH):
        return affected.affected(meta, files)

    def test_a_leaf_crate_is_itself(self):
        self.assertEqual(self.check(["crates/lone/src/lib.rs"]), ["lone"])

    def test_dependents_are_included_through_normal_dev_and_build_edges(self):
        # mid (normal), top (dev, through mid: transitive), gen (build).
        self.assertEqual(self.check(["crates/base/src/lib.rs"]), ["base", "gen", "mid", "top"])

    def test_a_renamed_dependency_links_by_package_name(self):
        # mid depends on base under the alias `b`.
        self.assertIn("mid", self.check(["crates/base/Cargo.toml"]))

    def test_the_deepest_package_folder_owns_a_file(self):
        self.assertEqual(self.check(["crates/mid/fixtures/nested/src/lib.rs"]), ["nested"])
        self.assertEqual(self.check(["crates/mid/fixtures/other.txt"]), ["mid", "top"])

    def test_the_root_package_is_ignored(self):
        self.assertEqual(self.check(["src/main.rs", "build.rs"]), [])
        self.assertNotIn("root", self.check(["crates/top/src/lib.rs"]))

    def test_docs_only_affects_nothing(self):
        self.assertEqual(self.check(["README.md", "docs/guide.md"]), [])
        self.assertEqual(self.check([]), [])

    def test_manifest_lock_toolchain_and_ci_affect_all(self):
        for path in [
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            "clippy.toml",
            ".config/nextest.toml",
            ".github/actions/rust/action.yml",
            ".github/workflows/ci.yml",
            ".github/scripts/changes.py",
            ".github/scripts/affected.py",
        ]:
            self.assertEqual(self.check([path, "README.md"]), "all", path)

    def test_every_package_is_all(self):
        files = ["crates/base/src/lib.rs", "crates/lone/src/lib.rs", "crates/mid/fixtures/nested/a.rs"]
        self.assertEqual(self.check(files), "all")

    def test_release_only_packages_are_never_listed(self):
        self.assertEqual(self.check(["tests/e2e/src/lib.rs"]), [])
        self.assertNotIn("h7-e2e", self.check(["crates/base/src/lib.rs"]))

    def test_packages_outside_the_workspace_are_skipped(self):
        # EXTRA may name a package that has not landed yet.
        self.assertEqual(self.check(["server/store/src/log.rs"], metadata()), [])

    def test_touches_is_true_when_the_change_reaches_the_packages_or_their_dependencies(self):
        # top's closure is top, mid and base.
        for files in [["crates/base/src/lib.rs"], ["crates/top/src/lib.rs"], ["Cargo.lock"]]:
            self.assertTrue(affected.touches(GRAPH, files, ["top", "not-a-package"]), files)

    def test_touches_is_false_when_the_change_stays_outside(self):
        for files in [["crates/lone/src/lib.rs"], ["tools/gen/src/main.rs"], ["README.md"]]:
            self.assertFalse(affected.touches(GRAPH, files, ["top"]), files)


class ExtraTest(unittest.TestCase):
    def test_paths_outside_the_crates_affect_the_crates_that_read_them(self):
        for path, expected in [
            ("devtools/fuzz/regressions/scrub/case", ["h7-fuzz-targets"]),
            ("devtools/fuzz/regressions/trace_tree_root/case", ["h7-fuzz-targets", "h7-trace"]),
            ("devtools/fuzz/regressions/wire_handshake/case", ["h7-fuzz-targets", "h7-wire"]),
            (
                "devtools/fake-claude/src/main.rs",
                ["fake-claude", "h7-claude", "h7-core", "h7-lua", "h7-qa", "h7-server"],
            ),
            ("clients/tui/src/protocol.ts", ["h7-protocol"]),
            ("plugins/motion/init.luau", ["h7-lua", "h7-manifest", "h7-server"]),
            ("tools/h7pkg/core.py", ["h7-manifest", "h7-server"]),
            ("tools/plugin-toolchain.toml", ["h7-server"]),
            ("tools/plugin-toolchain/h7.yml", ["h7-server"]),
            (".gitattributes", ["h7-server"]),
            ("qa/fixtures/semver.json", ["h7-manifest"]),
            ("qa/fixtures/session.jsonl", ["h7-manifest", "h7-qa"]),
            ("qa/scenarios/approvals.toml", ["h7-qa"]),
            ("qa/golden/scenarios/approvals/denied.toml", ["h7-qa"]),
            ("protocol/conformance/hello-v7.toml", ["h7-qa"]),
            ("clients/tui/src/connection/declare.ts", ["h7-qa"]),
            ("devtools/drift/reads.toml", ["h7-claude"]),
            ("clients/tui/src/connection/env.ts", ["h7-core"]),
            ("apis/tasks/Tasks.d.luau", ["h7-api"]),
            ("server/services/schema/thread.toml", ["h7-lints", "h7-services-gen"]),
            ("sdk/ts/src/gen/index.ts", ["h7-services-gen"]),
            ("server/store/src/log.rs", ["h7-lints"]),
            ("server/config/src/lib.rs", ["h7-lints"]),
            ("sdk/ts/src/address.ts", []),
            ("clients/tui/src/main.tsx", []),
        ]:
            self.assertEqual(affected.affected(LEAVES, [path]), expected, path)


# Patterns no tracked file matches yet: files cargo or rustfmt read when
# present, and h7-wire's fuzz regressions (they land with its fuzz target).
NOT_TRACKED_YET = {"rust-toolchain", "rustfmt.toml", ".rustfmt.toml", "devtools/fuzz/regressions/wire_*"}


def workspace_packages():
    root = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    names = set()
    for member in root["workspace"]["members"]:
        for manifest in ROOT.glob(f"{member}/Cargo.toml"):
            names.add(tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]["name"])
    return names


class RepoLintTest(unittest.TestCase):
    def test_every_pattern_matches_a_tracked_file(self):
        tracked = subprocess.run(
            ["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True
        ).stdout.decode("utf-8").split("\0")
        present = workspace_packages()
        patterns = list(affected.ALL)
        # A row whose packages have not landed yet may name future folders.
        patterns += [p for p, names in affected.EXTRA.items() if present & set(names)]
        stale = [
            p for p in patterns if p not in NOT_TRACKED_YET and not any(fnmatchcase(f, p) for f in tracked)
        ]
        self.assertEqual(stale, [], "patterns that match no tracked file")


class MainTest(unittest.TestCase):
    def run_main(self, *args):
        with tempfile.TemporaryDirectory() as d:
            meta = Path(d) / "meta.json"
            meta.write_text(json.dumps(GRAPH), encoding="utf-8")
            files = Path(d) / "files"
            files.write_text("crates/base/src/lib.rs\n\n", encoding="utf-8")
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                affected.main(["--metadata", str(meta), "--files", str(files), *args])
        return out.getvalue().strip()

    def test_main_prints_packages(self):
        self.assertEqual(self.run_main(), "base gen mid top")

    def test_main_prints_whether_the_change_touches_packages(self):
        self.assertEqual(self.run_main("--touches", "top,lone"), "true")
        self.assertEqual(self.run_main("--touches", "lone"), "false")


if __name__ == "__main__":
    unittest.main()
