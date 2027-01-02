"""plugins/registry.toml and the index made from it,
devtools/registry/build_index.py: the schema, the checks against the
plugin folders, and the generated marketplace.json. Temp trees only."""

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

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "devtools" / "registry" / "build_index.py"

spec = importlib.util.spec_from_file_location("build_index", SCRIPT)
build_index = importlib.util.module_from_spec(spec)
sys.modules["build_index"] = build_index
spec.loader.exec_module(build_index)

sys.path.insert(0, str(ROOT / "packaging"))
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

    def test_library_page_names_are_reserved(self):
        self.t.plugin("index", manifest_v1("index"))
        self.t.plugin("category", manifest_v1("category"))
        self.t.registry(
            """\
            [plugins.index]
            tier = "community"

            [plugins.category]
            tier = "community"
            """
        )
        found = self.problems()
        for name in ("index", "category"):
            self.assertIn(
                f"plugins/registry.toml: [plugins.{name}] the name {name} is reserved for the plugin library's own pages",
                found,
            )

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

    def test_h7_is_an_h7_version_range_and_not_on_a_default(self):
        for name in "abcd":
            self.t.plugin(name, manifest_v1(name, default=name == "d"))
        self.t.registry(
            """\
            [plugins.a]
            tier = "official"
            h7 = "<0.6.0"

            [plugins.b]
            tier = "official"
            h7 = "soon"

            [plugins.c]
            tier = "official"
            h7 = 6

            [plugins.d]
            tier = "official"
            default = true
            h7 = "<0.6.0"
            """
        )
        found = self.problems()
        self.assertEqual(len(found), 3, found)
        self.assertTrue(found[0].startswith('plugins/registry.toml: [plugins.b] h7 "soon" is not an H7 version range'))
        self.assertEqual(found[1], "plugins/registry.toml: [plugins.c] h7 is not an H7 version range")
        self.assertEqual(found[2], "plugins/registry.toml: [plugins.d] a default ships with every H7, so it has no h7 range")


    def test_incompatible_needs_a_version_and_a_reason_and_no_default(self):
        for name in "abcdef":
            self.t.plugin(name, manifest_v1(name, default=name == "d"))
        self.t.registry(
            """\
            [plugins.a]
            tier = "official"
            h7 = "<0.6.0"
            incompatible = "0.6.0"
            reason = "uses the 0.5 sessions API"

            [plugins.b]
            tier = "official"
            incompatible = "soon"
            reason = "x"

            [plugins.c]
            tier = "official"
            incompatible = "0.6.0"

            [plugins.d]
            tier = "official"
            default = true
            incompatible = "0.6.0"
            reason = "x"

            [plugins.e]
            tier = "official"
            reason = "x"

            [plugins.f]
            tier = "official"
            h7 = ">=0.5.0"
            incompatible = "0.6.0"
            reason = "x"
            """
        )
        self.assertEqual(
            self.problems(),
            [
                "plugins/registry.toml: [plugins.b] incompatible is not an H7 version (MAJOR.MINOR.PATCH)",
                "plugins/registry.toml: [plugins.c] incompatible needs a reason",
                "plugins/registry.toml: [plugins.d] a default starts on every H7 it ships with, so it is not incompatible",
                "plugins/registry.toml: [plugins.e] reason is only for an incompatible plugin",
                'plugins/registry.toml: [plugins.f] h7 ">=0.5.0" allows 0.6.0, which incompatible says it does not start on',
            ],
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
        (self.t.plugins / "marketplace.json").write_text("{}\n", encoding="utf-8")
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
            "1.2.0" = "deletes the wrong file"
            """
        )

    def latest(self, name, index=None):
        plugin = (index or build_index.build(self.t.root))["plugins"][name]
        return plugin["versions"][plugin["latest"]]

    def test_the_index_has_each_plugin_with_its_registry_data_and_hash(self):
        index = build_index.build(self.t.root)
        self.assertEqual(index["format"], build_index.FORMAT)
        self.assertIsNone(index["signature"])
        self.assertEqual(sorted(index["plugins"]), ["agents", "git", "lazy", "motion"])
        plugin = index["plugins"]["agents"]
        self.assertEqual(plugin["tier"], "official")
        self.assertTrue(plugin["default"])
        self.assertEqual(plugin["yanked"], {})
        self.assertEqual(plugin["latest"], "0.4.0")
        self.assertEqual(list(plugin["versions"]), ["0.4.0"])
        agents = plugin["versions"]["0.4.0"]
        self.assertEqual(agents["version"], "0.4.0")
        self.assertEqual(agents["description"], "agents plugin")
        self.assertEqual(agents["authors"], ["h7"])
        self.assertEqual(agents["dependencies"], {"motion": "*"})
        # The same h7 table devtools/scripts/registry.py writes for schema 1.
        self.assertEqual(agents["h7"], {"api": "^1", "min": "0.4.0"})
        # Schema 1's own keys are shown in their schema-2 form only.
        for key in ("author", "requires", "min_h7", "name", "default"):
            self.assertNotIn(key, agents)
        # Clutter (the scaffold's .luaurc) is not published.
        self.assertEqual(agents["files"], ["init.luau", "lib/util.luau", "plugin.toml"])
        files = core.read_dir(self.t.plugins / "agents")
        self.assertEqual(agents["hash"], core.hash_files(files))
        self.assertIsNone(agents["signature"])
        # Publishing records the provenance; the source index has none yet.
        self.assertIsNone(agents["attestation"])
        self.assertIsNone(agents["commit"])
        # A default without a changelog section points at H7's.
        self.assertEqual(agents["notes"], "See H7's changelog.")

    def test_schema_2_fields_come_from_the_manifest(self):
        git = self.latest("git")
        self.assertEqual(git["authors"], ["h7"])
        self.assertEqual(git["keywords"], ["git"])
        self.assertEqual(git["license"], "MIT")
        self.assertEqual(git["dependencies"], {"motion": "^0.4"})
        self.assertEqual(git["h7"], {"api": "^1.0", "min": "0.3.0"})
        self.assertEqual(git["schema"], 2)

    def test_every_manifest_key_is_in_the_index(self):
        # What the approval prompt, categories and the update diff read.
        top = manifest_v2("git", default=True).replace("\n[h7]", 'categories = ["vcs"]\n\n[h7]', 1)
        text = top + textwrap.dedent(
            """\
            [dependencies]
            motion = "^0.4"
            sparkle = { version = "^0.3", optional = true }

            [conflicts]
            other = { version = "*", reason = "Same command" }

            [permissions]
            run = { programs = ["git"], why = "reads the branch" }
            notify = true

            [load]
            lazy = true
            events = ["thinking"]

            [settings.every_s]
            type = "int"
            default = 5
            title = "Every"

            [services.branch]
            version = "1.0.0"
            """
        )
        self.t.plugin("git", text)
        git = self.latest("git")
        self.assertEqual(git["categories"], ["vcs"])
        self.assertEqual(git["dependencies"], {"motion": "^0.4"})
        self.assertEqual(git["optional"], {"sparkle": "^0.3"})
        self.assertEqual(git["conflicts"], {"other": {"version": "*", "reason": "Same command"}})
        self.assertEqual(
            git["permissions"],
            {"run": {"programs": ["git"], "why": "reads the branch"}, "notify": True},
        )
        self.assertEqual(git["load"], {"lazy": True, "events": ["thinking"]})
        self.assertEqual(git["settings"], {"every_s": {"type": "int", "default": 5, "title": "Every"}})
        self.assertEqual(git["services"], {"branch": {"version": "1.0.0"}})

    def test_schema_1_permissions_take_schema_2_form(self):
        self.t.plugin(
            "lazy",
            manifest_v1("lazy", version="1.2.0") + 'permissions = ["model", "run"]\nrun = ["gh"]\n',
        )
        lazy = self.latest("lazy")
        self.assertEqual(lazy["permissions"], {"model": True, "run": {"programs": ["gh"]}})
        self.assertNotIn("run", lazy)
        self.assertEqual((lazy["optional"], lazy["conflicts"]), ({}, {}))

    def test_the_index_carries_each_versions_codes(self):
        api3 = manifest_v2("git", default=True).replace("schema = 2", "schema = 4") + textwrap.dedent(
            """\
            [errors.no_repo]
            title = "Not a git repository"
            message = "{folder} is not inside a git repository"
            next = "open a chat in a folder inside a repository"
            fix = "check the folder first"
            class = "input"
            severity = "warn"
            fixer = "person"
            retry = "auto"
            fields = ["folder"]
            replaces = ["not_repo"]

            [errors.x-note]
            title = "free"
            """
        )
        self.t.plugin("git", api3)
        api2 = '\n[errors.old]\nlevel = "warn"\nmessage = "Old {path}. Really"\nhelp = "fix {path}"\n'
        self.t.plugin("lazy", manifest_v2("lazy") + api2)
        common = {"since": "", "renamed_to": None, "link": None, "caller_fault": False, "retired": None}
        self.assertEqual(
            self.latest("git")["codes"],
            [
                {
                    "code": "git/no_repo",
                    "area": "git",
                    "title": "Not a git repository",
                    "message": "{folder} is not inside a git repository",
                    "next": "open a chat in a folder inside a repository",
                    "fix": "check the folder first",
                    "doc": "",
                    "class": "input",
                    "severity": "warn",
                    "fixer": "person",
                    "retry": "yes",
                    "show": "message",
                    "fields": ["folder"],
                    "deprecated": None,
                    "replaces": ["not_repo"],
                    **common,
                }
            ],
        )
        # An API 2 entry reads as plugin migrate writes it.
        (old,) = self.latest("lazy")["codes"]
        self.assertEqual(
            (old["code"], old["title"], old["severity"], old["class"], old["fixer"], old["next"], old["fix"], old["fields"]),
            ("lazy/old", "Old {path}", "warn", "plugin", "author", "fix {path}", "fix {path}", ["path"]),
        )
        self.assertEqual(self.latest("motion")["codes"], [])

    def test_an_api_2_code_with_only_a_message_reads_as_api_2(self):
        self.t.plugin("lazy", manifest_v2("lazy") + '\n[errors.bare]\nmessage = "Bare {path}. Really"\n')
        (bare,) = self.latest("lazy")["codes"]
        self.assertEqual(
            (bare["title"], bare["class"], bare["severity"], bare["fixer"], bare["next"], bare["fix"], bare["fields"]),
            ("Bare {path}", "plugin", "error", "author", "", "", ["path"]),
        )

    def test_release_notes_come_from_the_changelog(self):
        self.t.plugin(
            "lazy",
            manifest_v1("lazy", version="1.2.0"),
            files={"CHANGELOG.md": "# lazy\n\n## 1.2.0\n\n- Faster.\n\n## 1.1.0\n\n- Old.\n"},
        )
        self.assertEqual(self.latest("lazy")["notes"], "- Faster.")
        self.t.plugin("lazy", manifest_v1("lazy", version="1.3.0"))
        self.assertIsNone(self.latest("lazy")["notes"])

    def test_release_notes_stay_inside_the_folder(self):
        (self.t.root / "OUTSIDE.md").write_text("## 1.2.0\n\n- Secret.\n", encoding="utf-8")
        self.t.plugin("lazy", manifest_v1("lazy", version="1.2.0") + 'changelog = "../../OUTSIDE.md"\n')
        self.assertIsNone(self.latest("lazy")["notes"])
        self.t.plugin(
            "lazy",
            manifest_v1("lazy", version="1.2.0") + 'changelog = "docs\\\\NEWS.md"\n',
            files={"docs/NEWS.md": "## 1.2.0\n\n- Moved.\n"},
        )
        self.assertEqual(self.latest("lazy")["notes"], "- Moved.")

    def test_a_default_cannot_be_at_a_yanked_version(self):
        self.t.registry(
            (self.t.plugins / "registry.toml").read_text(encoding="utf-8")
            + '[plugins.git.yanked]\n"0.4.0" = "broken"\n'
        )
        self.assertEqual(
            build_index.problems(self.t.root), ["plugins/git: a default, its version 0.4.0 is yanked"]
        )
        self.assertEqual(self.run_main("check")[0], 1)

    def test_a_yank_must_name_a_listed_version(self):
        old = build_index.build(self.t.root)
        self.t.plugin("lazy", manifest_v1("lazy", version="1.3.0"))
        text = (self.t.plugins / "registry.toml").read_text(encoding="utf-8")
        self.t.registry(text.replace('"1.2.0" = "deletes the wrong file"', '"1.2.0" = "slow"\n"9.9.9" = "typo"'))
        self.assertEqual(
            build_index.previous_problems(self.t.root, old),
            ["plugins/registry.toml: [plugins.lazy] yanks 9.9.9, which the index does not list"],
        )

    def test_a_published_plugin_needs_a_removed_entry_to_go(self):
        old = build_index.build(self.t.root)
        for path in sorted((self.t.plugins / "lazy").rglob("*"), reverse=True):
            path.unlink() if path.is_file() else path.rmdir()
        (self.t.plugins / "lazy").rmdir()
        text = (self.t.plugins / "registry.toml").read_text(encoding="utf-8")
        text = text[: text.index("[plugins.lazy]")]
        self.t.registry(text)
        self.assertEqual(build_index.problems(self.t.root), [])
        self.assertEqual(
            build_index.previous_problems(self.t.root, old),
            [
                "plugins/lazy: published, but gone from plugins/;"
                ' restore it or mark it [plugins.lazy] removed = "reason" in plugins/registry.toml'
            ],
        )
        self.t.registry(text + '[plugins.lazy]\nremoved = "abandoned"\n')
        self.assertEqual(build_index.problems(self.t.root), [])
        self.assertEqual(build_index.previous_problems(self.t.root, old), [])
        self.assertEqual(
            build_index.build(self.t.root, old)["plugins"]["lazy"],
            {"removed": "abandoned", "latest": "1.2.0", "versions": old["plugins"]["lazy"]["versions"]},
        )
        # Never published: nothing to keep.
        self.assertNotIn("lazy", build_index.build(self.t.root)["plugins"])

    def test_a_removed_plugin_cannot_come_back_lower_or_changed(self):
        first = build_index.build(self.t.root)
        for path in sorted((self.t.plugins / "lazy").rglob("*"), reverse=True):
            path.unlink() if path.is_file() else path.rmdir()
        (self.t.plugins / "lazy").rmdir()
        text = (self.t.plugins / "registry.toml").read_text(encoding="utf-8")
        live = text
        text = text[: text.index("[plugins.lazy]")]
        self.t.registry(text + '[plugins.lazy]\nremoved = "abandoned"\n')
        self.assertEqual(build_index.previous_problems(self.t.root, first), [])
        second = build_index.build(self.t.root, first)
        self.assertEqual(build_index.previous_problems(self.t.root, second), [])
        third = build_index.build(self.t.root, second)
        self.assertEqual(third["plugins"]["lazy"]["latest"], "1.2.0")
        # Back under the same name: a lower version, or the same one with
        # other files, fails as it would had it never left.
        self.t.registry(text + '[plugins.lazy]\ntier = "community"\n')
        self.t.plugin("lazy", manifest_v1("lazy", version="0.0.1"))
        self.assertEqual(
            build_index.previous_problems(self.t.root, third),
            ["plugins/lazy: 0.0.1 is below the published 1.2.0"],
        )
        self.t.plugin("lazy", manifest_v1("lazy", version="1.2.0"), files={"more.luau": "return 2\n"})
        self.assertEqual(
            build_index.previous_problems(self.t.root, third),
            ["plugins/lazy: 1.2.0 is published with other files; raise its version"],
        )
        (self.t.plugins / "lazy" / "more.luau").unlink()
        self.t.plugin("lazy", manifest_v1("lazy", version="1.3.0"))
        self.t.registry(live)
        self.assertEqual(build_index.previous_problems(self.t.root, third), [])
        lazy = build_index.build(self.t.root, third)["plugins"]["lazy"]
        self.assertNotIn("removed", lazy)
        self.assertEqual(sorted(lazy["versions"]), ["1.2.0", "1.3.0"])

    def test_a_removed_entry_has_only_a_reason_and_no_folder(self):
        text = (self.t.plugins / "registry.toml").read_text(encoding="utf-8")
        self.t.registry(text + '\n[plugins.old]\nremoved = ""\ntier = "official"\n')
        self.assertEqual(
            build_index.problems(self.t.root),
            [
                "plugins/registry.toml: [plugins.old] a removed plugin has only a reason; unknown key tier",
                "plugins/registry.toml: [plugins.old] removed needs a reason",
            ],
        )
        self.t.registry(text.replace('tier = "community"\n', 'tier = "community"\nremoved = "gone"\n'))
        self.assertIn(
            "plugins/registry.toml: [plugins.lazy] is removed, but plugins/lazy/ is still there",
            build_index.problems(self.t.root),
        )

    def test_verified_community_plugins_show_as_verified_with_their_yanks(self):
        lazy = build_index.build(self.t.root)["plugins"]["lazy"]
        self.assertEqual(lazy["tier"], "verified")
        self.assertFalse(lazy["default"])
        self.assertEqual(lazy["yanked"], {"1.2.0": "deletes the wrong file"})

    def test_the_h7_range_is_in_the_index_only_when_set(self):
        self.t.registry(
            (self.t.plugins / "registry.toml").read_text(encoding="utf-8").replace(
                '[plugins.lazy]\ntier = "community"\n', '[plugins.lazy]\ntier = "community"\nh7 = "<0.6.0"\n'
            )
        )
        self.assertEqual(build_index.problems(self.t.root), [])
        plugins = build_index.build(self.t.root)["plugins"]
        self.assertEqual(plugins["lazy"]["h7"], "<0.6.0")
        self.assertNotIn("h7", plugins["git"])

    def test_trust_is_official_or_community(self):
        plugins = build_index.build(self.t.root)["plugins"]
        self.assertEqual(plugins["git"]["trust"], "official")
        # A verified community plugin is still community trust.
        self.assertEqual(plugins["lazy"]["tier"], "verified")
        self.assertEqual(plugins["lazy"]["trust"], "community")

    def test_starts_on_comes_from_min_h7_and_incompatible(self):
        self.t.registry(
            (self.t.plugins / "registry.toml").read_text(encoding="utf-8").replace(
                '[plugins.lazy]\ntier = "community"\n',
                '[plugins.lazy]\ntier = "community"\nh7 = "<0.6.0"\nincompatible = "0.6.0"\nreason = "uses the 0.5 sessions API"\n',
            )
        )
        self.assertEqual(build_index.problems(self.t.root), [])
        plugins = build_index.build(self.t.root)["plugins"]
        # The manifest's min, then the registry's range; the same bound once.
        lazy = plugins["lazy"]
        self.assertEqual(lazy["versions"][lazy["latest"]]["starts_on"], ">=0.4.0, <0.6.0")
        self.assertNotIn("starts_on", lazy)
        self.assertEqual(plugins["lazy"]["incompatible"], "0.6.0")
        self.assertEqual(plugins["lazy"]["reason"], "uses the 0.5 sessions API")
        git = plugins["git"]
        self.assertEqual(git["versions"][git["latest"]]["starts_on"], ">=0.3.0")
        for key in ("incompatible", "reason"):
            self.assertNotIn(key, plugins["git"])

    def test_starts_on_without_any_bound_is_every_h7(self):
        self.assertEqual(build_index.starts_on({}, {"tier": "official"}), "*")
        self.assertEqual(build_index.starts_on({}, {"tier": "official", "incompatible": "0.6.0"}), "<0.6.0")

    def test_the_previous_index_keeps_older_versions(self):
        old = build_index.build(self.t.root)
        self.t.plugin("lazy", manifest_v1("lazy", version="1.3.0"))
        self.assertEqual(build_index.previous_problems(self.t.root, old), [])
        index = build_index.build(self.t.root, old)
        lazy = index["plugins"]["lazy"]
        self.assertEqual(lazy["latest"], "1.3.0")
        self.assertEqual(sorted(lazy["versions"]), ["1.2.0", "1.3.0"])
        self.assertEqual(lazy["versions"]["1.2.0"], old["plugins"]["lazy"]["versions"]["1.2.0"])
        # Without one, only the folder's version is listed.
        self.assertEqual(list(build_index.build(self.t.root)["plugins"]["lazy"]["versions"]), ["1.3.0"])

    def test_the_previous_index_holds_published_versions_fixed(self):
        old = build_index.build(self.t.root)
        self.t.plugin("lazy", manifest_v1("lazy", version="1.2.0"), files={"more.luau": "return 2\n"})
        self.t.plugin("motion", manifest_v1("motion", version="0.3.0", default=True))
        self.assertEqual(
            build_index.previous_problems(self.t.root, old),
            [
                "plugins/lazy: 1.2.0 is published with other files; raise its version",
                "plugins/motion: 0.3.0 is below the published 0.4.0",
            ],
        )
        self.assertEqual(
            build_index.previous_problems(self.t.root, {"format": 2, "plugins": {}}),
            ["the previous index has format 2, not 3"],
        )

    def test_build_previous_reads_the_published_index(self):
        previous = self.t.root / "published.json"
        previous.write_text(build_index.render(build_index.build(self.t.root)), encoding="utf-8")
        self.t.plugin("lazy", manifest_v1("lazy", version="1.3.0"))
        out = self.t.root / "out.json"
        code, _, err = self.run_main("build", "--previous", str(previous), "--out", str(out))
        self.assertEqual((code, err), (0, ""))
        lazy = json.loads(out.read_text(encoding="utf-8"))["plugins"]["lazy"]
        self.assertEqual(sorted(lazy["versions"]), ["1.2.0", "1.3.0"])
        self.t.plugin("lazy", manifest_v1("lazy", version="1.0.0"))
        code, _, err = self.run_main("build", "--previous", str(previous), "--out", str(out))
        self.assertEqual(code, 1)
        self.assertIn("plugins/lazy: 1.0.0 is below the published 1.2.0", err)
        previous.write_text("not json", encoding="utf-8")
        self.assertEqual(self.run_main("build", "--previous", str(previous))[0], 1)

    def test_the_compat_matrix_sets_works_with(self):
        old = build_index.build(self.t.root)
        self.t.plugin("lazy", manifest_v1("lazy", version="1.3.0"))
        compat = {
            "format": 1,
            "checked": "2026-12-30",
            "h7": ["0.5.0", "0.6.0-dev"],
            "plugins": {
                "lazy": {
                    "1.2.0": {"0.4.1": "pass"},
                    "1.3.0": {"0.6.0-dev": "pass", "0.4.1": "pass", "0.5.0": "fail"},
                },
                "git": {"0.4.0": {"0.5.0": "timeout"}},
                "gone": {"1.0.0": {"0.5.0": "pass"}},
            },
        }
        index = build_index.build(self.t.root, old, compat)
        lazy = index["plugins"]["lazy"]["versions"]
        self.assertEqual(lazy["1.3.0"]["works_with"], ["0.4.1", "0.6.0-dev"])
        self.assertEqual(lazy["1.2.0"]["works_with"], ["0.4.1"])
        # Checked and passed on none: an empty list, not a missing key.
        self.assertEqual(self.latest("git", index)["works_with"], [])
        # Not checked: no works_with.
        self.assertNotIn("works_with", self.latest("motion", index))
        self.assertNotIn("gone", index["plugins"])
        # Without the matrix, nothing is added.
        self.assertNotIn("works_with", self.latest("lazy", build_index.build(self.t.root)))

    def test_build_compat_reads_compat_json(self):
        compat = self.t.root / "compat.json"
        compat.write_text(
            json.dumps({"format": 1, "checked": "", "h7": ["0.5.0"],
                        "plugins": {"lazy": {"1.2.0": {"0.5.0": "pass"}}}}),
            encoding="utf-8",
        )
        out = self.t.root / "out.json"
        code, _, err = self.run_main("build", "--compat", str(compat), "--out", str(out))
        self.assertEqual((code, err), (0, ""))
        lazy = json.loads(out.read_text(encoding="utf-8"))["plugins"]["lazy"]
        self.assertEqual(lazy["versions"]["1.2.0"]["works_with"], ["0.5.0"])
        for text in ("not json", json.dumps({"format": 2, "plugins": {}})):
            compat.write_text(text, encoding="utf-8")
            code, _, err = self.run_main("build", "--compat", str(compat), "--out", str(out))
            self.assertEqual(code, 1, text)
            self.assertIn("compat.json", err)

    def test_build_writes_the_index_and_check_reads_it(self):
        out = self.t.root / "out" / "marketplace.json"
        code, text, err = self.run_main("build", "--out", str(out))
        self.assertEqual((code, err), (0, ""))
        self.assertIn("4 plugins", text)
        written = out.read_text(encoding="utf-8")
        self.assertEqual(json.loads(written), build_index.build(self.t.root))
        # Stable output: sorted keys, two-space indent, one final newline.
        self.assertEqual(written, build_index.render(build_index.build(self.t.root)))
        self.assertTrue(written.endswith("}\n"))
        self.assertEqual(self.run_main("check")[0], 0)

    def test_the_default_output_is_plugins_marketplace_json(self):
        self.assertEqual(self.run_main("build")[0], 0)
        self.assertTrue((self.t.plugins / "marketplace.json").is_file())

    def test_a_problem_writes_nothing_and_fails(self):
        self.t.plugin("stray", manifest_v1("stray"))
        code, _, err = self.run_main("build")
        self.assertEqual(code, 1)
        self.assertIn("plugins/stray: not in plugins/registry.toml", err)
        self.assertFalse((self.t.plugins / "marketplace.json").exists())
        self.assertEqual(self.run_main("check")[0], 1)

    def test_usage(self):
        for argv in (["publish"], ["build", "--out"], ["build", "--size", "x"], ["build", "--out", "a", "--out", "b"]):
            code, _, err = self.run_main(*argv)
            self.assertEqual(code, 2, argv)
            self.assertIn("usage:", err)


def manifest_v4(name, body="", version="1.0.0"):
    return (
        f'schema = 4\nname = "{name}"\nversion = "{version}"\ndescription = "{name} plugin"\n'
        f'authors = ["Ann"]\n\n[h7]\napi = "^3.0"\n\n' + textwrap.dedent(body)
    )


def scope_doc(key, scope):
    grants = json.loads((ROOT / "server/services/schema/gen/grants.json").read_text(encoding="utf-8"))
    return grants["services"][key]["scopes"][scope]["doc"]


class TrustCardTest(Base):
    """The trust card (plugin API v3 17.3) build_index.py writes next to
    ``trust``, as the host builds it."""

    def card(self, name, manifest, files=None, tier="community", compat=None):
        self.t.plugin(name, manifest, files)
        self.t.registry(f'[plugins.{name}]\ntier = "{tier}"\n')
        return build_index.build(self.t.root, None, compat)["plugins"][name]["trust_card"]

    def test_a_sandboxed_official_plugin(self):
        card = self.card(
            "notes",
            manifest_v4(
                "notes",
                """\
                [services]
                storage = { version = "^1", scopes = ["write"] }
                net = { version = "^1", scopes = ["request"], hosts = ["api.example.com"] }
                """,
            ),
            tier="official",
        )
        self.assertEqual(
            card,
            {
                "name": "notes",
                "version": "1.0.0",
                "can_do": [scope_doc("net", "request"), scope_doc("storage", "read"), scope_doc("storage", "write")],
                "network": ["api.example.com"],
                "programs": [],
                "outside_sandbox": [],
                "hooks": [],
                "tools": [],
                "jobs": [],
                "since": "",
                "adds": [],
                "drops": [],
                "authors": ["Ann"],
                "verified": True,
                "scan": "",
                "quality": card["quality"],
                "works_with": [],
                "commit": "",
                "attestation": "",
                "labels": ["sandboxed"],
            },
        )

    def test_a_plugin_with_an_acp_preset_runs_outside_the_sandbox(self):
        preset = (
            '[backend]\nid = "kiro"\nname = "Kiro"\nkind = "cli"\nprotocol = "acp"\n'
            '[install]\nprogram = "kiro-cli"\nargs = ["acp"]\n'
        )
        card = self.card(
            "kiro",
            manifest_v4("kiro", '[services]\nbackends = { version = "^1", scopes = ["preset"] }\n'),
            files={"backends/kiro.toml": preset},
        )
        self.assertEqual(card["can_do"], [scope_doc("backends", "preset"), scope_doc("backends", "read")])
        self.assertEqual(card["programs"], ["kiro-cli"])
        self.assertEqual(card["outside_sandbox"], ["kiro-cli acp"])
        self.assertEqual(card["labels"], [])
        self.assertFalse(card["verified"])

    def test_a_plugin_holding_hooks_check(self):
        card = self.card(
            "guard",
            manifest_v4(
                "guard",
                """\
                [services]
                git = { version = "^1" }

                [hooks.tool_check]
                why = "Stops pushes to main."
                """,
            ),
        )
        self.assertEqual(card["can_do"], [scope_doc("git", "read"), scope_doc("hooks", "check")])
        self.assertEqual(card["hooks"], [{"label": "tool_check", "detail": "Stops pushes to main."}])
        self.assertEqual(card["labels"], ["sandboxed"])

    def test_a_context_source_shows_context_provide(self):
        card = self.card(
            "jira",
            manifest_v4(
                "jira",
                """\
                [context.tickets]
                doc = "Open tickets"
                model_doc = "Search open tickets by title."
                kinds = ["text"]
                """,
            ),
        )
        self.assertIn(scope_doc("context", "provide"), card["can_do"])

    def published(self, name, version, fields, files=None):
        """A published signed index in a temp folder: ``name`` ``version``
        with ``fields``, its build holding ``files`` (the folder's files by
        default)."""
        import gzip
        import hashlib
        import tarfile

        files = files if files is not None else core.read_dir(self.t.plugins / name)
        raw = io.BytesIO()
        with tarfile.open(fileobj=raw, mode="w") as tar:
            for rel, data in sorted(files.items()):
                info = tarfile.TarInfo(rel)
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
        build = gzip.compress(raw.getvalue(), mtime=0)
        sha = hashlib.sha256(build).hexdigest()
        folder = self.t.root / "published"
        (folder / "builds").mkdir(parents=True, exist_ok=True)
        (folder / "builds" / f"{sha}.tar.gz").write_bytes(build)
        index = {"format": 3, "plugins": {name: {"versions": {version: {"sha256": sha, **fields}}}}}
        (folder / "marketplace.json").write_text(json.dumps(index), encoding="utf-8")
        return folder

    def test_the_checks_come_from_the_version_entry_and_the_signed_index(self):
        compat = {
            "format": 1,
            "checked": "2026-12-30",
            "h7": ["0.6.0"],
            "plugins": {"notes": {"1.0.0": {"0.6.0": "pass"}}},
        }
        self.t.plugin("notes", manifest_v4("notes"))
        self.t.registry('[plugins.notes]\ntier = "community"\n')
        recorded = {"scan": "passed", "commit": "abc", "attestation": "1", "quality": "gold"}
        signed = build_index.signed_checks(self.published("notes", "1.0.0", recorded))
        index = build_index.build(self.t.root, None, compat, signed)
        plugin = index["plugins"]["notes"]
        version = plugin["versions"]["1.0.0"]
        card = plugin["trust_card"]
        self.assertEqual(card["works_with"], ["0.6.0"])
        # Quality is the one this build works out, not the signed one.
        self.assertEqual(card["quality"], version["quality"] or "")
        self.assertEqual((card["scan"], card["commit"], card["attestation"]), ("passed", "abc", "1"))
        # They go on the card only.
        self.assertNotIn("scan", version)
        self.assertIsNone(version["commit"])

    def test_a_published_build_with_other_files_gives_no_scan(self):
        self.t.plugin("notes", manifest_v4("notes"))
        self.t.registry('[plugins.notes]\ntier = "community"\n')
        recorded = {"scan": "passed", "commit": "abc", "attestation": "1"}
        other = {"plugin.toml": manifest_v4("notes").encode(), "init.luau": b"return 1\n"}
        signed = build_index.signed_checks(self.published("notes", "1.0.0", recorded, other))
        card = build_index.build(self.t.root, None, None, signed)["plugins"]["notes"]["trust_card"]
        self.assertEqual((card["scan"], card["commit"], card["attestation"]), ("", "", ""))
        # Nor does a build without --published.
        card = build_index.build(self.t.root)["plugins"]["notes"]["trust_card"]
        self.assertEqual(card["scan"], "")

    def test_build_reads_the_published_index(self):
        self.t.plugin("notes", manifest_v4("notes"))
        self.t.registry('[plugins.notes]\ntier = "community"\n')
        folder = self.published("notes", "1.0.0", {"scan": "passed"})
        out = self.t.root / "out.json"
        code, _, err = self.run_main("build", "--out", str(out), "--published", str(folder))
        self.assertEqual(code, 0, err)
        card = json.loads(out.read_text(encoding="utf-8"))["plugins"]["notes"]["trust_card"]
        self.assertEqual(card["scan"], "passed")
        (folder / "marketplace.json").write_text("not json", encoding="utf-8")
        code, _, err = self.run_main("build", "--out", str(out), "--published", str(folder))
        self.assertEqual(code, 1)
        self.assertIn(str(folder), err)


class RepoTest(unittest.TestCase):
    """The repository's own plugins/ folder."""

    def test_the_repos_registry_has_no_problems(self):
        self.assertEqual(build_index.problems(ROOT), [])

    def test_every_repo_plugin_is_official(self):
        data = tomllib.loads((ROOT / "plugins" / "registry.toml").read_text(encoding="utf-8"))
        tiers = {name: entry.get("tier") for name, entry in data["plugins"].items()}
        self.assertTrue(tiers)
        self.assertEqual({t for t in tiers.values()}, {"official"})

    def test_the_registry_lists_the_0_5_plugins(self):
        # Spec 16: the 20 kept plugins are Official; all but discord
        # (decision D1) are defaults. backend (/backend, #897) came after.
        # thinking and groups are not defaults on 0.6: the TUI draws the
        # words and groups the chat picker by folder. Nor are agents,
        # models and backend: the TUI has the threads list, plan, agent
        # cards, catalog Options and backend swap built in.
        # telemetry (the opt-in token count, owner decision 28 Dec) is new
        # on 0.6, and a default. status is on the plugin API 3 again
        # (plan V1.19), and a default. dispatch (a maintainer tool), saver
        # (a toy) and motion (a demo screen) are in the library, not
        # defaults (#2098).
        kept = {
            "agents", "approvals", "autotitle", "backend", "chats", "discord", "dispatch",
            "fork", "git", "groups", "manager", "models", "motion",
            "notifications", "saver", "status", "themes", "thinking", "usage",
            "working", "worktrees", "telemetry",
        }
        data = tomllib.loads((ROOT / "plugins" / "registry.toml").read_text(encoding="utf-8"))
        entries = {name: entry for name, entry in data["plugins"].items() if "removed" not in entry}
        # sparkle went into motion (plan M8.9, decision D3).
        self.assertEqual(set(entries), kept)
        # None left: every kept plugin is on the plugin API v2.
        unported: set[str] = set()
        defaults = {name for name, entry in entries.items() if entry.get("default")}
        self.assertEqual(defaults, kept - {"discord", "groups", "thinking", "agents", "models", "backend", "dispatch", "saver", "motion"} - unported)
        # The five not defaults are built on H7 0.5 services and do not
        # start on 0.6: the registry says so, so 0.6 does not install them.
        for_05 = {name for name, entry in entries.items() if entry.get("h7") == "<0.6.0"}
        self.assertEqual(for_05, {"groups", "thinking", "agents", "models", "backend"})
        # Contract spec 9.3: the same five are incompatible from 0.6.0, each
        # with its reason, and the index says so.
        incompatible = {name for name, entry in entries.items() if entry.get("incompatible") == "0.6.0"}
        self.assertEqual(incompatible, for_05)
        built = build_index.build(ROOT)["plugins"]
        for name in incompatible:
            self.assertTrue(entries[name]["reason"].strip(), name)
            latest = built[name]["versions"][built[name]["latest"]]
            self.assertEqual(latest["starts_on"], ">=0.5.0, <0.6.0", name)
            self.assertEqual(built[name]["trust"], "official", name)
        for name in unported:
            manifest = tomllib.loads((ROOT / "plugins" / name / "plugin.toml").read_text(encoding="utf-8"))
            self.assertNotEqual(manifest.get("schema"), 3, f"make {name} a default and drop it from unported")


if __name__ == "__main__":
    unittest.main()
