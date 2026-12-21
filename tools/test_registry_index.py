"""plugins/registry.toml and the index made from it,
devtools/registry/build_index.py: the schema, the checks against the
plugin folders, and the generated index.json. Temp trees only."""

import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import textwrap
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "devtools" / "registry" / "build_index.py"

spec = importlib.util.spec_from_file_location("build_index", SCRIPT)
build_index = importlib.util.module_from_spec(spec)
sys.modules["build_index"] = build_index
spec.loader.exec_module(build_index)

sys.path.insert(0, str(ROOT / "tools"))
from h7pkg import core  # noqa: E402


def manifest_v1(name, version="0.4.0", requires=(), default=None):
    reqs = ", ".join(f'"{r}"' for r in requires)
    text = (
        f'name = "{name}"\nversion = "{version}"\ndescription = "{name} plugin"\n'
        f'author = "h7"\nrequires = [{reqs}]\nmin_h7 = "0.4.0"\n'
    )
    if default is not None:
        text += f"default = {'true' if default else 'false'}\n"
    return text


def manifest_v2(name, version="0.4.0", default=None, deps=None):
    text = (
        f'schema = 2\nname = "{name}"\nversion = "{version}"\n'
        f'description = "{name} plugin"\nauthors = ["h7"]\nkeywords = ["git"]\n'
        'license = "MIT"\n'
    )
    if default is not None:
        text += f"default = {'true' if default else 'false'}\n"
    text += '\n[h7]\napi = "^1.0"\nmin = "0.3.0"\n'
    if deps:
        text += "\n[dependencies]\n" + "".join(f'{k} = "{v}"\n' for k, v in deps.items())
    return text


class Tree:
    """A temp repo root with plugins/<name>/ folders and a registry.toml."""

    def __init__(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.plugins = self.root / "plugins"
        self.plugins.mkdir()

    def close(self):
        self.temp.cleanup()

    def plugin(self, name, manifest, files=None):
        d = self.plugins / name
        d.mkdir(parents=True, exist_ok=True)
        (d / "plugin.toml").write_text(manifest, encoding="utf-8")
        (d / "init.luau").write_text("return {}\n", encoding="utf-8")
        for rel, text in (files or {}).items():
            (d / rel).parent.mkdir(parents=True, exist_ok=True)
            (d / rel).write_text(text, encoding="utf-8")

    def registry(self, text):
        (self.plugins / "registry.toml").write_text(textwrap.dedent(text), encoding="utf-8")


class Base(unittest.TestCase):
    def setUp(self):
        self.t = Tree()
        self.addCleanup(self.t.close)

    def problems(self):
        return build_index.problems(self.t.root)

    def run_main(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = build_index.main(list(argv), self.t.root)
        return code, out.getvalue(), err.getvalue()


class SchemaTest(Base):
    def test_a_good_registry_has_no_problems(self):
        self.t.plugin("motion", manifest_v1("motion", default=True))
        self.t.plugin("git", manifest_v2("git", default=True))
        self.t.plugin("lazy", manifest_v1("lazy"))
        self.t.registry(
            """\
            [plugins.motion]
            tier = "official"
            default = true

            [plugins.git]
            tier = "official"
            default = true

            [plugins.lazy]
            tier = "community"
            verified = true
            [plugins.lazy.yanked]
            "0.3.0" = "breaks the status line"
            """
        )
        self.assertEqual(self.problems(), [])

    def test_no_registry_toml_is_a_problem(self):
        self.t.plugin("motion", manifest_v1("motion"))
        self.assertEqual(self.problems(), ["plugins/registry.toml: missing"])

    def test_bad_toml_is_a_problem(self):
        self.t.registry("[plugins.motion\n")
        (problem,) = self.problems()
        self.assertTrue(problem.startswith("plugins/registry.toml: "), problem)

    def test_only_the_plugins_table_at_the_top(self):
        self.t.registry('format = 1\n[plugins]\n')
        self.assertEqual(self.problems(), ["plugins/registry.toml: unknown key format"])

    def test_tier_is_required_and_known(self):
        self.t.plugin("a", manifest_v1("a"))
        self.t.plugin("b", manifest_v1("b"))
        self.t.registry(
            """\
            [plugins.a]
            default = false

            [plugins.b]
            tier = "gold"
            """
        )
        self.assertEqual(
            self.problems(),
            [
                "plugins/registry.toml: [plugins.a] needs a tier (official or community)",
                'plugins/registry.toml: [plugins.b] tier "gold" is not official or community',
            ],
        )

    def test_unknown_keys_and_wrong_types_are_problems(self):
        self.t.plugin("a", manifest_v1("a"))
        self.t.registry(
            """\
            [plugins.a]
            tier = "community"
            verified = "yes"
            default = 1
            stars = 5
            """
        )
        self.assertEqual(
            self.problems(),
            [
                "plugins/registry.toml: [plugins.a] default is not true or false",
                "plugins/registry.toml: [plugins.a] unknown key stars",
                "plugins/registry.toml: [plugins.a] verified is not true or false",
            ],
        )

    def test_only_official_plugins_are_defaults_and_only_community_ones_verified(self):
        self.t.plugin("a", manifest_v1("a", default=True))
        self.t.plugin("b", manifest_v1("b"))
        self.t.registry(
            """\
            [plugins.a]
            tier = "community"
            default = true

            [plugins.b]
            tier = "official"
            verified = true
            """
        )
        self.assertEqual(
            self.problems(),
            [
                "plugins/registry.toml: [plugins.a] a default must be official",
                "plugins/registry.toml: [plugins.b] verified is for community plugins; official is above it",
            ],
        )

    def test_yanked_versions_need_a_version_and_a_reason(self):
        self.t.plugin("a", manifest_v1("a"))
        self.t.registry(
            """\
            [plugins.a]
            tier = "official"
            [plugins.a.yanked]
            "0.1" = "short"
            "0.2.0" = " "
            "0.3.0" = 3
            """
        )
        self.assertEqual(
            self.problems(),
            [
                'plugins/registry.toml: [plugins.a] yanked "0.1" is not MAJOR.MINOR.PATCH',
                'plugins/registry.toml: [plugins.a] yanked "0.2.0" needs a reason',
                'plugins/registry.toml: [plugins.a] yanked "0.3.0" needs a reason',
            ],
        )

    def test_yanked_is_a_table(self):
        self.t.plugin("a", manifest_v1("a"))
        self.t.registry('[plugins.a]\ntier = "official"\nyanked = ["0.1.0"]\n')
        self.assertEqual(
            self.problems(),
            ["plugins/registry.toml: [plugins.a] yanked is not a table of version = reason"],
        )


class FoldersTest(Base):
    def test_every_folder_has_an_entry_and_every_entry_a_folder(self):
        self.t.plugin("a", manifest_v1("a"))
        self.t.registry('[plugins.ghost]\ntier = "community"\n')
        self.assertEqual(
            self.problems(),
            [
                "plugins/a: not in plugins/registry.toml",
                "plugins/registry.toml: [plugins.ghost] has no folder plugins/ghost/",
            ],
        )

    def test_a_folder_needs_a_manifest_named_for_it(self):
        (self.t.plugins / "empty").mkdir()
        self.t.plugin("b", manifest_v1("other"))
        self.t.registry('[plugins.empty]\ntier = "official"\n[plugins.b]\ntier = "official"\n')
        self.assertEqual(
            self.problems(),
            [
                "plugins/b/plugin.toml: name 'other' is not the folder's name",
                "plugins/empty: no plugin.toml",
            ],
        )

    def test_the_manifests_default_must_match_the_registry(self):
        self.t.plugin("a", manifest_v1("a", default=True))
        self.t.plugin("b", manifest_v2("b"))
        self.t.registry('[plugins.a]\ntier = "official"\n[plugins.b]\ntier = "official"\ndefault = true\n')
        self.assertEqual(
            self.problems(),
            [
                "plugins/a/plugin.toml: default = true, but plugins/registry.toml says false",
                "plugins/b/plugin.toml: default = false, but plugins/registry.toml says true",
            ],
        )

    def test_a_default_needs_only_defaults(self):
        self.t.plugin("motion", manifest_v1("motion"))
        self.t.plugin("agents", manifest_v1("agents", requires=["motion"], default=True))
        self.t.plugin("git", manifest_v2("git", default=True, deps={"motion": "^0.4"}))
        self.t.registry(
            """\
            [plugins.motion]
            tier = "official"

            [plugins.agents]
            tier = "official"
            default = true

            [plugins.git]
            tier = "official"
            default = true
            """
        )
        self.assertEqual(
            self.problems(),
            [
                "plugins/agents: a default, requires motion, which is not a default",
                "plugins/git: a default, requires motion, which is not a default",
            ],
        )

    def test_files_beside_the_folders_are_left_alone(self):
        self.t.plugin("a", manifest_v1("a"))
        (self.t.plugins / "README.md").write_text("# Plugins\n", encoding="utf-8")
        (self.t.plugins / "index.json").write_text("{}\n", encoding="utf-8")
        self.t.registry('[plugins.a]\ntier = "official"\n')
        self.assertEqual(self.problems(), [])


class IndexTest(Base):
    def setUp(self):
        super().setUp()
        self.t.plugin("motion", manifest_v1("motion", default=True))
        self.t.plugin("agents", manifest_v1("agents", requires=["motion"], default=True),
                      files={"lib/util.luau": "return 1\n", ".luaurc": "{}\n"})
        self.t.plugin("git", manifest_v2("git", default=True, deps={"motion": "^0.4"}))
        self.t.plugin("lazy", manifest_v1("lazy", version="1.2.0"))
        self.t.registry(
            """\
            [plugins.motion]
            tier = "official"
            default = true

            [plugins.agents]
            tier = "official"
            default = true

            [plugins.git]
            tier = "official"
            default = true

            [plugins.lazy]
            tier = "community"
            verified = true
            [plugins.lazy.yanked]
            "1.1.0" = "deletes the wrong file"
            """
        )

    def test_the_index_has_each_plugin_with_its_registry_data_and_hash(self):
        index = build_index.build(self.t.root)
        self.assertEqual(index["format"], build_index.FORMAT)
        self.assertIsNone(index["signature"])
        self.assertEqual(sorted(index["plugins"]), ["agents", "git", "lazy", "motion"])
        agents = index["plugins"]["agents"]
        self.assertEqual(agents["tier"], "official")
        self.assertTrue(agents["default"])
        self.assertEqual(agents["version"], "0.4.0")
        self.assertEqual(agents["description"], "agents plugin")
        self.assertEqual(agents["authors"], ["h7"])
        self.assertEqual(agents["dependencies"], {"motion": "*"})
        self.assertEqual(agents["h7"], {"min": "0.4.0"})
        # Clutter (the scaffold's .luaurc) is not published.
        self.assertEqual(agents["files"], ["init.luau", "lib/util.luau", "plugin.toml"])
        files = core.read_dir(self.t.plugins / "agents")
        self.assertEqual(agents["hash"], core.hash_files(files))
        self.assertIsNone(agents["signature"])
        self.assertEqual(agents["yanked"], {})

    def test_schema_2_fields_come_from_the_manifest(self):
        git = build_index.build(self.t.root)["plugins"]["git"]
        self.assertEqual(git["authors"], ["h7"])
        self.assertEqual(git["keywords"], ["git"])
        self.assertEqual(git["license"], "MIT")
        self.assertEqual(git["dependencies"], {"motion": "^0.4"})
        self.assertEqual(git["h7"], {"api": "^1.0", "min": "0.3.0"})

    def test_verified_community_plugins_show_as_verified_with_their_yanks(self):
        lazy = build_index.build(self.t.root)["plugins"]["lazy"]
        self.assertEqual(lazy["tier"], "verified")
        self.assertFalse(lazy["default"])
        self.assertEqual(lazy["yanked"], {"1.1.0": "deletes the wrong file"})

    def test_build_writes_the_index_and_check_reads_it(self):
        out = self.t.root / "out" / "index.json"
        code, text, err = self.run_main("build", "--out", str(out))
        self.assertEqual((code, err), (0, ""))
        self.assertIn("4 plugins", text)
        written = out.read_text(encoding="utf-8")
        self.assertEqual(json.loads(written), build_index.build(self.t.root))
        # Stable output: sorted keys, two-space indent, one final newline.
        self.assertEqual(written, build_index.render(build_index.build(self.t.root)))
        self.assertTrue(written.endswith("}\n"))
        self.assertEqual(self.run_main("check")[0], 0)

    def test_the_default_output_is_plugins_index_json(self):
        self.assertEqual(self.run_main("build")[0], 0)
        self.assertTrue((self.t.plugins / "index.json").is_file())

    def test_a_problem_writes_nothing_and_fails(self):
        self.t.plugin("stray", manifest_v1("stray"))
        code, _, err = self.run_main("build")
        self.assertEqual(code, 1)
        self.assertIn("plugins/stray: not in plugins/registry.toml", err)
        self.assertFalse((self.t.plugins / "index.json").exists())
        self.assertEqual(self.run_main("check")[0], 1)

    def test_usage(self):
        code, _, err = self.run_main("publish")
        self.assertEqual(code, 2)
        self.assertIn("usage:", err)


class RepoTest(unittest.TestCase):
    """The repository's own plugins/ folder."""

    def test_the_repos_registry_has_no_problems(self):
        self.assertEqual(build_index.problems(ROOT), [])

    def test_every_repo_plugin_is_official(self):
        data = tomllib.loads((ROOT / "plugins" / "registry.toml").read_text(encoding="utf-8"))
        tiers = {name: entry.get("tier") for name, entry in data["plugins"].items()}
        self.assertTrue(tiers)
        self.assertEqual({t for t in tiers.values()}, {"official"})

    def test_the_v1_indexes_stay_at_their_old_paths(self):
        for name in ("index.json", "index.v2.json"):
            self.assertTrue((ROOT / "plugin-registry" / name).is_file(), name)
        folders = [p for p in (ROOT / "plugin-registry").iterdir() if p.is_dir()]
        self.assertEqual(folders, [])


if __name__ == "__main__":
    unittest.main()
