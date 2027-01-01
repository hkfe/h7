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
import unittest
from fnmatch import fnmatchcase
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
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
            ".cargo/clippy.toml",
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


def lock(*entries):
    """Cargo.lock text. Each entry is (name, version, registry?, deps)."""
    out = ["version = 4", ""]
    for name, version, registry, deps in entries:
        out += ["[[package]]", f'name = "{name}"', f'version = "{version}"']
        if registry:
            out.append('source = "registry+https://github.com/rust-lang/crates.io-index"')
        if deps:
            out.append("dependencies = [" + ", ".join(f'"{d}"' for d in deps) + "]")
        out.append("")
    return "\n".join(out)


def manifest(serde="1", tokio="1", members=("crates/*",), profile=""):
    return "\n".join(
        [
            "[workspace]",
            "members = [" + ", ".join(f'"{m}"' for m in members) + "]",
            "[workspace.dependencies]",
            f'serde = "{serde}"',
            f'tokio = "{tokio}"',
            profile,
        ]
    )


# top -> mid -> base -> serde; lone -> tokio. For GRAPH.
BASE_LOCK = [
    ("base", "0.1.0", False, ["serde"]),
    ("lone", "0.1.0", False, ["tokio"]),
    ("mid", "0.1.0", False, ["base"]),
    ("top", "0.1.0", False, ["mid"]),
    ("serde", "1.0.1", True, []),
    ("tokio", "1.0.1", True, []),
]


class TouchesNarrowedTest(unittest.TestCase):
    """--touches with the base commit's root manifest and lock file."""

    def check(self, files, head_lock=BASE_LOCK, head_manifest=None):
        base = {"Cargo.toml": manifest(), "Cargo.lock": lock(*BASE_LOCK)}
        head = {"Cargo.toml": head_manifest or manifest(), "Cargo.lock": lock(*head_lock)}
        return affected.touches(GRAPH, files, ["top"], base, head)

    def test_a_lock_change_the_packages_do_not_resolve_to_is_not_a_touch(self):
        bumped = [e if e[0] != "tokio" else ("tokio", "1.0.2", True, []) for e in BASE_LOCK]
        self.assertFalse(self.check(["crates/lone/src/lib.rs", "Cargo.lock"], bumped))

    def test_a_new_member_and_its_lock_entry_are_not_a_touch(self):
        new = [*BASE_LOCK, ("new", "0.1.0", False, ["serde", "tokio"])]
        files = ["Cargo.toml", "Cargo.lock", "crates/new/src/lib.rs"]
        self.assertFalse(self.check(files, new, manifest(members=("crates/*", "server/new"))))

    def test_a_lock_change_the_packages_resolve_to_is_a_touch(self):
        bumped = [e if e[0] != "serde" else ("serde", "1.0.2", True, []) for e in BASE_LOCK]
        self.assertTrue(self.check(["Cargo.lock"], bumped))

    def test_a_changed_workspace_dependency_is_a_touch_only_when_used(self):
        self.assertTrue(self.check(["Cargo.toml"], head_manifest=manifest(serde="2")))
        self.assertFalse(self.check(["Cargo.toml"], head_manifest=manifest(tokio="2")))

    def test_any_other_root_manifest_change_is_a_touch(self):
        self.assertTrue(self.check(["Cargo.toml"], head_manifest=manifest(profile="[profile.dev]\nopt-level = 1")))

    def test_an_unreadable_lock_is_a_touch(self):
        base = {"Cargo.toml": manifest(), "Cargo.lock": lock(*BASE_LOCK)}
        head = {"Cargo.toml": manifest(), "Cargo.lock": "not [ toml"}
        self.assertTrue(affected.touches(GRAPH, ["Cargo.lock"], ["top"], base, head))

    def test_other_all_paths_are_still_a_touch(self):
        self.assertTrue(self.check(["Cargo.lock", "rust-toolchain.toml"]))


class ExtraTest(unittest.TestCase):
    def test_the_fixtures_readme_affects_the_claude_backend(self):
        # backend.toml's checked_version must match its drift check line.
        got = affected.affected(LEAVES, ["server/backends/claude/tests/fixtures/README.md"])
        self.assertIn("h7-backend-claude", got)

    def test_a_package_whose_tests_start_fake_claude_brings_it_in(self):
        # h7-server's tests copy the fake-claude binary in as `claude`: a
        # change that reaches h7-server alone still builds it.
        meta = metadata(
            package("fake-claude", "devtools/fake-claude"),
            package("h7-statetree", "server/statetree"),
            package("h7-server", "server/h7-server", ("h7-statetree", None)),
            package("lone", "crates/lone"),
        )
        self.assertEqual(
            affected.affected(meta, ["server/statetree/src/tree.rs"]),
            ["fake-claude", "h7-server", "h7-statetree"],
        )
        self.assertEqual(affected.affected(meta, ["crates/lone/src/lib.rs"]), ["lone"])
        # Without fake-claude in the workspace, nothing is added.
        meta = metadata(package("h7-server", "server/h7-server"), package("lone", "crates/lone"))
        self.assertEqual(affected.affected(meta, ["server/h7-server/src/main.rs"]), ["h7-server"])

    def test_paths_outside_the_crates_affect_the_crates_that_read_them(self):
        for path, expected in [
            ("devtools/fuzz/regressions/scrub/case", ["h7-fuzz-targets"]),
            ("devtools/fuzz/regressions/trace_tree_root/case", ["h7-fuzz-targets", "h7-trace"]),
            ("devtools/fuzz/regressions/wire_handshake/case", ["h7-fuzz-targets", "h7-wire"]),
            (
                "devtools/fake-claude/src/main.rs",
                ["fake-claude", "h7-backend-claude", "h7-backend-codex"],
            ),
            ("plugins/motion/init.luau", ["h7-lints", "h7-plugins-host"]),
            ("packaging/h7pkg/core.py", []),
            ("devtools/qa/fixtures/semver.json", ["h7-plugins-host"]),
            ("devtools/qa/fixtures/session.jsonl", ["h7-plugins-host"]),
            ("devtools/drift/reads.toml", ["fake-claude", "h7-backend-claude"]),
            ("server/services/schema/thread.toml", ["h7-lints", "h7-services-gen"]),
            ("sdk/ts/src/gen/index.ts", ["h7-lints", "h7-services-gen"]),
            ("packaging/h7up/codes.py", ["h7-services-gen"]),
            ("packaging/h7pkg/codes.py", ["h7-services-gen"]),
            ("devtools/docs/types/services/Errors.d.luau", ["h7-services-gen"]),
            ("docs/errors.md", ["h7-services-gen"]),
            ("docs/plugins/api/git.md", ["h7-services-gen"]),
            ("docs/plugins/guide/first-plugin.md", ["fake-claude", "h7-server"]),
            ("server/store/src/log.rs", ["h7-lints"]),
            ("server/config/src/lib.rs", ["h7-lints"]),
            ("server/threads/Cargo.toml", ["h7-lints"]),
            ("server/h7-server/src/main.rs", ["h7-lints"]),
            ("sdk/ts/src/errors.ts", ["h7-lints"]),
            ("sdk/ts/src/address.ts", ["h7-lints"]),
            ("clients/tui/src/main.tsx", ["h7-lints"]),
        ]:
            self.assertEqual(affected.affected(LEAVES, [path]), expected, path)


# Patterns no tracked file may match yet: files cargo or rustfmt read when
# present, h7-wire's fuzz regressions (they land with its fuzz target), and
# the 0.6 layout's folders (spec section 15) that no crate has created yet.
NOT_TRACKED_YET = {
    "rust-toolchain",
    "rustfmt.toml",
    ".rustfmt.toml",
    "devtools/fuzz/regressions/wire_*",
    "server/placement/*",
    "server/commands/*",
    "server/plugins/*",
    "server/threads/*",
    "server/h7-server/*",
}


class RepoLintTest(unittest.TestCase):
    def test_every_pattern_matches_a_tracked_file(self):
        tracked = subprocess.run(
            ["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True
        ).stdout.decode("utf-8").split("\0")
        patterns = [*affected.ALL, *affected.EXTRA]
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

    def test_main_prints_the_release_only_packages(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            affected.main(["--release-only"])
        self.assertEqual(out.getvalue().split(), sorted(affected.RELEASE_ONLY))
        self.assertIn("h7-e2e", out.getvalue().split())


if __name__ == "__main__":
    unittest.main()
