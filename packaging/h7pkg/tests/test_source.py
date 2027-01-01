"""The 0.5 layout: plugins/<name>/ and plugins/registry.toml, read from a
folder or from GitHub at a commit, in place of the frozen v1 indexes of
plugin-registry/. No network: GitHub is a mock."""

from __future__ import annotations

import io
import json
import sys
import tempfile
import unittest
import urllib.error
from contextlib import redirect_stderr
from pathlib import Path
from unittest import mock

from h7pkg import cli, codes, core

SHA = "0123456789abcdef0123456789abcdef01234567"

REGISTRY_TOML = """# what the authors do not set
[plugins.motion]
tier = "official"
default = true

[plugins.sparkle]
tier = "official"

[plugins.shiny]
tier = "community"
verified = true

[plugins.shiny.yanked]
"0.0.9" = "broke the status line"

[plugins.old]
tier = "official"
yanked = { "1.0.0" = "replaced by shiny" }

[plugins.gone]
removed = "folded into motion"
"""

#: One plugin per manifest schema.
PLUGINS = {
    "motion": {
        "plugin.toml": (
            'name = "motion"\nversion = "0.4.1"\ndescription = "How H7 moves"\n'
            'author = "h7"\nrequires = []\nmin_h7 = "0.4.1"\ndefault = true\n'
        ),
        "init.luau": "return {}\n",
    },
    "sparkle": {
        "plugin.toml": (
            'name = "sparkle"\nversion = "0.1.0"\ndescription = "Text that glints"\n'
            'author = "h7"\nrequires = ["motion"]\nmin_h7 = "0.2.0"\n'
        ),
        "init.luau": "return require('motion')\n",
        "palette.luau": "return {}\n",
    },
    "shiny": {
        "plugin.toml": (
            "schema = 3\n"
            'name = "shiny"\n'
            'version = "1.2.0"\n'
            "description = \"\"\"\nShiny things, \\\n  everywhere\"\"\"\n"
            'authors = ["ann", "bo"]\n'
            "\n[h7]\nmin = \"0.5.0\"\n\n"
            "# the optional one is not needed to install\n"
            "[dependencies]\n"
            'sparkle = "^0.1"\n'
            'groups = { version = "^1.2", optional = true }\n'
            "\n[services]\n"
            'ui = "^2.0"\n'
            'exec = { version = "^2.0", programs = ["gh", "git"], why = "files it" }\n'
        ),
        "src/init.luau": "return {}\n",
    },
    "old": {
        "plugin.toml": 'name = "old"\nversion = "1.0.0"\ndescription = "old"\nauthor = "h7"\nrequires = []\n',
        "init.luau": "return {}\n",
    },
    # A folder registry.toml does not list is not offered.
    "stray": {
        "plugin.toml": 'name = "stray"\nversion = "1.0.0"\nrequires = []\n',
        "init.luau": "return {}\n",
    },
}

#: What a 0.4 client reads at the same ref: never offered by this handler.
FROZEN_INDEX = {"format": core.INDEX_FORMAT, "plugins": {"celebrate": {
    "version": "0.4.0", "files": ["init.luau"], "hash": "0" * 64, "requires": [],
}}}


def files_of(name: str) -> dict[str, bytes]:
    return {rel: text.encode("utf-8") for rel, text in PLUGINS[name].items()}


class GitHub:
    """raw.githubusercontent.com and api.github.com for one repo: refs to
    commits, and at each commit plugins/ and plugin-registry/."""

    def __init__(self):
        self.refs = {"v2": SHA}
        self.raw: dict[str, bytes] = {}
        self.asked: list[str] = []
        for name in PLUGINS:
            for rel, data in files_of(name).items():
                self.raw[f"{SHA}/plugins/{name}/{rel}"] = data
        self.raw[f"{SHA}/plugins/registry.toml"] = REGISTRY_TOML.encode("utf-8")
        self.raw[f"{SHA}/plugin-registry/index.json"] = json.dumps(FROZEN_INDEX).encode("utf-8")

    def tree(self, sha: str) -> bytes:
        prefix = f"{sha}/plugins/"
        items = [{"path": "motion", "type": "tree", "sha": "f" * 40}]
        for key, data in sorted(self.raw.items()):
            if key.startswith(prefix):
                items.append({"path": key[len(prefix):], "type": "blob", "sha": core.blob_sha(data)})
        return json.dumps({"sha": "e" * 40, "tree": items, "truncated": False}).encode("utf-8")

    def urlopen(self, request, timeout=None):
        url = request.full_url
        self.asked.append(url)
        commits = "https://api.github.com/repos/hkfe/h7/commits/"
        trees = "https://api.github.com/repos/hkfe/h7/git/trees/"
        raw = "https://raw.githubusercontent.com/hkfe/h7/"
        body = None
        if url.startswith(commits):
            body = self.refs.get(url[len(commits):], "").encode() or None
        elif url.startswith(trees):
            ref = url[len(trees):].split(":", 1)[0]
            if ref in self.refs.values():
                body = self.tree(ref)
        elif url.startswith(raw):
            body = self.raw.get(url[len(raw):])
        if body is None:
            raise urllib.error.HTTPError(url, 404, "Not Found", {}, None)
        return io.BytesIO(body)


class Case(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name) / "home"
        self.home.mkdir()
        self.folder = Path(temp.name) / "plugins"
        self.folder.mkdir()
        (self.folder / "registry.toml").write_text(REGISTRY_TOML, encoding="utf-8")
        for name in PLUGINS:
            for rel, data in files_of(name).items():
                path = self.folder / name / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
        self.github = GitHub()
        patch = mock.patch.object(core.urllib.request, "urlopen", self.github.urlopen)
        patch.start()
        self.addCleanup(patch.stop)

    def run_cli(self, *argv, env=None):
        full = {"H7_HOME": str(self.home), "H7_VERSION": "0.5.0"}
        full.update(env or {})
        err = io.StringIO()
        with redirect_stderr(err):
            code, lines = cli.run(list(argv), full)
        return code, lines

    def ok(self, *argv, env=None):
        code, lines = self.run_cli(*argv, env=env)
        self.assertEqual(code, 0, lines)
        return lines

    def lock(self) -> dict:
        return core.read_lock(self.home)


class GitHubLayoutTest(Case):
    """The finding behind this: at v2 plugin-registry/ holds only the frozen
    v1 index, and its plugin files 404."""

    env = {"H7_DEFAULT_REF": "v2"}

    def test_search_lists_the_plugins_folders_not_the_frozen_index(self):
        lines = self.ok("search", env=self.env)
        names = [line.split()[0] for line in lines]
        self.assertEqual(names, ["motion", "shiny", "sparkle"])
        self.assertIn("motion 0.4.1  How H7 moves  [default]", lines)
        self.assertIn("shiny 1.2.0  Shiny things, everywhere", lines)

    def test_install_downloads_from_plugins_at_the_pinned_commit(self):
        lines = self.ok("install", "shiny", env=self.env)
        self.assertEqual(lines, ["installed motion 0.4.1", "installed sparkle 0.1.0", "installed shiny 1.2.0"])
        root = core.plugins_dir(self.home)
        self.assertEqual(core.read_dir(root / "shiny"), files_of("shiny"))
        lock = self.lock()["plugins"]
        self.assertEqual(lock["shiny"]["hash"], core.hash_files(files_of("shiny")))
        self.assertEqual(lock["shiny"]["requires"], ["sparkle"])
        self.assertEqual(lock["shiny"]["source"], "registry")
        self.assertTrue(lock["motion"]["default"])
        downloads = [u for u in self.github.asked if u.endswith(".luau")]
        self.assertTrue(downloads)
        for url in downloads:
            self.assertTrue(url.startswith(f"https://raw.githubusercontent.com/hkfe/h7/{SHA}/plugins/"), url)
        self.assertFalse([u for u in self.github.asked if "/plugin-registry/" in u])
        self.assertIn(f"https://api.github.com/repos/hkfe/h7/git/trees/{SHA}:plugins?recursive=1", self.github.asked)

    def test_a_second_install_or_an_update_changes_nothing(self):
        self.ok("install", "sparkle", env=self.env)
        before = self.lock()
        self.assertEqual(self.ok("install", "sparkle", env=self.env), ["sparkle 0.1.0 is already installed"])
        self.assertEqual(self.ok("update", env=self.env), ["everything is up to date"])
        self.assertEqual(self.lock(), before)
        items = {json.loads(line)["name"]: json.loads(line) for line in self.ok("available", env=self.env)}
        self.assertFalse(items["sparkle"]["update"])
        self.assertEqual(items["sparkle"]["installed"], "0.1.0")
        self.assertNotIn("celebrate", items)

    def test_a_new_commit_is_an_update(self):
        self.ok("install", "sparkle", env=self.env)
        newer = "9" * 40
        for key, data in list(self.github.raw.items()):
            self.github.raw[key.replace(SHA, newer)] = data
        self.github.raw[f"{newer}/plugins/sparkle/init.luau"] = b"return 2\n"
        self.github.refs["v2"] = newer
        items = {json.loads(line)["name"]: json.loads(line) for line in self.ok("available", env=self.env)}
        self.assertTrue(items["sparkle"]["update"])
        self.assertEqual(self.ok("update", env=self.env), ["reinstalled sparkle 0.1.0"])
        self.assertEqual((core.plugins_dir(self.home) / "sparkle" / "init.luau").read_bytes(), b"return 2\n")

    def test_files_that_differ_from_the_tree_are_refused(self):
        r = core.Registry.locate(self.home, None, None, self.env)
        r.index()
        self.github.raw[f"{SHA}/plugins/sparkle/palette.luau"] = b"return 'tampered'\n"
        with self.assertRaises(core.Failure) as caught:
            r.download("sparkle")
        self.assertIn("palette.luau did not come as the registry lists it", str(caught.exception))

    def test_info_shows_the_manifest(self):
        lines = self.ok("info", "shiny", env=self.env)
        self.assertIn("  author:      ann, bo", lines)
        self.assertIn("  requires:    sparkle", lines)
        self.assertIn("  min h7:      0.5.0", lines)
        self.assertIn("  files:       plugin.toml, src/init.luau", lines)

    def test_a_ref_without_the_layout_reads_plugin_registry_as_before(self):
        old = "8" * 40
        self.github.refs["v0.4.1"] = old
        index = {"format": core.INDEX_FORMAT, "plugins": {"celebrate": {
            "version": "0.4.0", "description": "party", "files": ["init.luau"],
            "hash": core.hash_files({"init.luau": b"return 4\n"}), "requires": [],
        }}}
        self.github.raw[f"{old}/plugin-registry/index.json"] = json.dumps(index).encode()
        self.github.raw[f"{old}/plugin-registry/celebrate/init.luau"] = b"return 4\n"
        self.assertEqual(self.ok("search", "--ref", "v0.4.1"), ["celebrate 0.4.0  party"])
        self.assertEqual(self.ok("install", "celebrate", "--ref", "v0.4.1"), ["installed celebrate 0.4.0"])

    def test_a_built_branch_github_does_not_have_falls_back_to_masters_layout(self):
        self.github.refs["master"] = SHA
        lines = self.ok("search", env={"H7_DEFAULT_REF": "feature/gone"})
        self.assertEqual(lines[0], "no plugin registry on GitHub at feature/gone; using master's")
        self.assertEqual([line.split()[0] for line in lines[1:]], ["motion", "shiny", "sparkle"])


class FolderLayoutTest(Case):
    """A clone's plugins/ as the registry (--registry or H7_REGISTRY)."""

    def test_install_from_a_folder(self):
        lines = self.ok("install", "sparkle", "--registry", str(self.folder))
        self.assertEqual(lines, ["installed motion 0.4.1", "installed sparkle 0.1.0"])
        lock = self.lock()["plugins"]
        self.assertEqual(lock["sparkle"]["hash"], core.hash_files(files_of("sparkle")))
        self.assertEqual(
            self.ok("install", "sparkle", "--registry", str(self.folder)), ["sparkle 0.1.0 is already installed"]
        )
        self.assertFalse(self.github.asked)

    def test_removed_yanked_and_unlisted_plugins_are_not_offered(self):
        (self.folder / "gone").mkdir()
        (self.folder / "gone" / "plugin.toml").write_text('name = "gone"\nversion = "1.0.0"\n')
        (self.folder / "gone" / "init.luau").write_text("return {}\n")
        names = [line.split()[0] for line in self.ok("search", "--registry", str(self.folder))]
        self.assertEqual(names, ["motion", "shiny", "sparkle"])

    def test_a_plugin_for_another_h7_says_so_and_does_not_install(self):
        text = (self.folder / "registry.toml").read_text(encoding="utf-8")
        text = text.replace("verified = true\n", 'verified = true\nh7 = "<0.6.0"\n')
        (self.folder / "registry.toml").write_text(text, encoding="utf-8")
        here = ["--registry", str(self.folder)]
        on_06 = {"H7_VERSION": "0.6.0"}
        self.assertIn(
            "shiny 1.2.0  Shiny things, everywhere  [for H7 0.5, not this H7 0.6.0]",
            self.ok("search", *here, env=on_06),
        )
        # On H7 0.5 it is offered as any other.
        self.assertIn("shiny 1.2.0  Shiny things, everywhere", self.ok("search", *here))
        self.assertIn("  for:         H7 0.5 (H7 <0.6.0)", self.ok("info", "shiny", *here))
        code, lines = self.run_cli("install", "shiny", *here, env=on_06)
        self.assertEqual(code, codes.exit_status(core.Codes.FAILED))
        self.assertEqual(lines[0], f"error: shiny 1.2.0 is for H7 0.5 (it needs H7 <0.6.0); this is H7 0.6.0: {core.Codes.FAILED}")
        self.assertEqual(self.lock()["plugins"], {})
        lines = self.ok("install", "shiny", *here, env={"H7_VERSION": "0.5.3-rc.1"})
        self.assertEqual(lines[-1], "installed shiny 1.2.0")

    def test_a_plugin_marked_incompatible_is_not_searched_and_info_says_why(self):
        text = (self.folder / "registry.toml").read_text(encoding="utf-8")
        text = text.replace(
            "verified = true\n", 'verified = true\nincompatible = "0.6.0"\nreason = "uses the 0.5 sessions API"\n'
        )
        (self.folder / "registry.toml").write_text(text, encoding="utf-8")
        here = ["--registry", str(self.folder)]
        names = [line.split()[0] for line in self.ok("search", *here, env={"H7_VERSION": "0.6.0-dev"})]
        self.assertEqual(names, ["motion", "sparkle"])
        self.assertIn(
            "  starts:      no, not on this H7 0.6.0: uses the 0.5 sessions API",
            self.ok("info", "shiny", *here, env={"H7_VERSION": "0.6.0"}),
        )
        # An older H7 still finds it.
        names = [line.split()[0] for line in self.ok("search", *here, env={"H7_VERSION": "0.5.3"})]
        self.assertEqual(names, ["motion", "shiny", "sparkle"])
        self.assertNotIn("starts:", "\n".join(self.ok("info", "shiny", *here, env={"H7_VERSION": "0.5.3"})))

    def test_index_v2_carries_incompatible(self):
        build = {"hash": "0" * 64, "files": ["init.lua"]}
        plugin = {"incompatible": "0.6.0", "reason": "old", "latest": "1.0.0", "versions": {"1.0.0": {"builds": [build]}}}
        entry = core.flatten_v2({"plugins": {"old": plugin}})["old"]
        self.assertEqual(core.refusal(entry, "0.6.1"), "old")
        self.assertIsNone(core.refusal(entry, "0.5.9"))
        self.assertIsNone(core.refusal(entry, "dev"))
        self.assertEqual(
            core.refusal({"incompatible": "0.6.0"}, "0.6.0"),
            "the registry marks it as not starting on H7 0.6.0 or newer",
        )

    def test_an_h7_that_is_not_a_version_does_not_refuse_one(self):
        text = (self.folder / "registry.toml").read_text(encoding="utf-8")
        text = text.replace("verified = true\n", 'verified = true\nh7 = "<0.6.0"\n')
        (self.folder / "registry.toml").write_text(text, encoding="utf-8")
        # As with min_h7, a dev build is not refused.
        lines = self.ok("install", "shiny", "--registry", str(self.folder), env={"H7_VERSION": "dev"})
        self.assertEqual(lines[-1], "installed shiny 1.2.0")

    def test_index_v2_carries_the_h7_range(self):
        build = {"hash": "0" * 64, "files": ["init.lua"]}
        index = {"plugins": {"old": {"h7": "<0.6.0", "latest": "1.0.0", "versions": {"1.0.0": {"builds": [build]}}}}}
        self.assertEqual(core.flatten_v2(index)["old"]["h7"], "<0.6.0")

    def test_runs_on_and_built_for(self):
        self.assertTrue(core.runs_on({}, None))
        self.assertTrue(core.runs_on({"h7": "<0.6.0"}, "0.5.9"))
        self.assertFalse(core.runs_on({"h7": "<0.6.0"}, "0.6.0"))
        self.assertFalse(core.runs_on({"h7": "<0.6.0"}, None))
        self.assertFalse(core.runs_on({"h7": "soon"}, "0.5.0"))
        self.assertEqual(core.built_for({"h7": "<0.6.0"}), "H7 0.5")
        self.assertEqual(core.built_for({"h7": ">=0.7.0"}), "H7 >=0.7.0")

    def test_a_folder_with_an_index_is_read_as_before(self):
        (self.folder / "index.json").write_text(json.dumps(FROZEN_INDEX))
        names = [line.split()[0] for line in self.ok("search", "--registry", str(self.folder))]
        self.assertEqual(names, ["celebrate"])

    def test_a_manifest_that_cannot_be_read_leaves_only_that_plugin_out(self):
        (self.folder / "sparkle" / "plugin.toml").write_text('name = "sparkle"\nversion = [\n')
        err = io.StringIO()
        with redirect_stderr(err):
            index = core.Registry(str(self.folder)).index()
        self.assertEqual(sorted(index["plugins"]), ["motion", "shiny"])
        self.assertIn("plugins/sparkle/plugin.toml cannot be read", err.getvalue())

    def test_the_same_index_without_tomllib(self):
        def build():
            return core.Registry(str(self.folder)).index()

        with_tomllib = build()
        with mock.patch.dict(sys.modules, {"tomllib": None}):
            self.assertEqual(build(), with_tomllib)
        self.assertEqual(with_tomllib["plugins"]["shiny"]["requires"], ["sparkle"])
        self.assertEqual(with_tomllib["plugins"]["shiny"]["description"], "Shiny things, everywhere")


class MiniTomlTest(unittest.TestCase):
    SAMPLES = [
        REGISTRY_TOML,
        PLUGINS["shiny"]["plugin.toml"],
        'a = "x # not a comment" # a comment\n"quoted key" = \'lit\\eral\'\n',
        "n = 1_000\nh = 0x1f\nf = 1.5\nt = true\nd = 2026-12-24\n",
        'list = [\n  "a",  # one\n  "b",\n]\nnested = [[1, 2], []]\n',
        'esc = "tab\\there \\"q\\" \\u00e9"\nml = \'\'\'\nraw \\n\nline\'\'\'\n',
        '[a.b]\nc.d = 1\n[a]\ne = { f = { g = "h" } }\n',
        "[[bin]]\nname = 'x'\n[after]\nk = 1\n",
        'q = """two "" quotes"""\n',
    ]

    def test_it_reads_what_tomllib_reads(self):
        try:
            import tomllib
        except ImportError:
            self.skipTest("tomllib")
        for sample in self.SAMPLES:
            expected = tomllib.loads(sample)
            expected.pop("bin", None)  # Arrays of tables are skipped.
            if "d" in expected:
                expected["d"] = str(expected["d"])  # Dates stay strings.
            self.assertEqual(core.mini_toml(sample), expected, sample)

    def test_it_refuses_what_it_cannot_read(self):
        for bad in ['a = "open\n', "a = [1, 2\n", "= 1\n", 'a = 1 b = 2\n', "[t\n"]:
            with self.assertRaises(ValueError, msg=bad):
                core.mini_toml(bad)


if __name__ == "__main__":
    unittest.main()
