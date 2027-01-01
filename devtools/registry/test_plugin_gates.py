"""The plugin publish gates, devtools/registry/gates.py (spec 14.2).

Dry runs on a good fixture plugin and on bad ones: each bad fixture breaks
one gate. No git, no network, no H7 build (the check and test gates that
need one run in plugins.yml).
"""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "devtools" / "registry" / "gates.py"

spec = importlib.util.spec_from_file_location("gates", SCRIPT)
gates = importlib.util.module_from_spec(spec)
sys.modules["gates"] = gates  # dataclasses look the module up
spec.loader.exec_module(gates)

GOOD_MANIFEST = """\
schema = 3
name = "{name}"
version = "{version}"
description = "A good plugin"

[services]
ui = "^2.0"
{services}

[settings.show_title]
type = "bool"
default = false

[keys.open]
default = "ctrl+o"
"""

GOOD_README = """\
# {name}

Press `open` to open it. The `show_title` setting shows the title.
"""

GOOD_CHANGELOG = """\
# Changelog

## {version}

- A change.
"""


class Tree:
    """A repo root holding plugins/ and .github/CODEOWNERS."""

    def __init__(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        (self.root / "plugins").mkdir()
        (self.root / ".github").mkdir()
        self.codeowners("/plugins/ @hkfe\n")
        self.registry("")

    def close(self):
        self.temp.cleanup()

    def codeowners(self, text):
        (self.root / ".github" / "CODEOWNERS").write_text(text, encoding="utf-8")

    def registry(self, text):
        (self.root / "plugins" / "registry.toml").write_text(textwrap.dedent(text), encoding="utf-8")

    def write(self, rel, data):
        path = self.root / "plugins" / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(data, bytes):
            path.write_bytes(data)
        else:
            path.write_text(data, encoding="utf-8")

    def grants(self, services, methods=None):
        """Writes grants.json with `services`: {key: {scope: {flags}}}, and
        params as {key: {"params": {...}}} under the "params" scope name.
        `methods` is grants.json's own `methods` table."""
        table = {}
        for key, scopes in services.items():
            scopes = dict(scopes)
            params = scopes.pop("params", {})
            table[key] = {
                "version": "1.0.0",
                "local": False,
                "scopes": {
                    name: {"basic": False, "implies": [], "grantable": True, "sensitive": False, "tiers": [], **flags}
                    for name, flags in scopes.items()
                },
                "params": params,
            }
        path = self.root / gates.GRANTS
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({"services": table, "methods": methods or {}}), encoding="utf-8")

    def good(self, name, version="1.0.0", services=""):
        self.write(f"{name}/plugin.toml", GOOD_MANIFEST.format(name=name, version=version, services=services))
        self.write(f"{name}/src/init.luau", "--!strict\nreturn {}\n")
        self.write(f"{name}/tests/main.spec.luau", "--!strict\n")
        self.write(f"{name}/README.md", GOOD_README.format(name=name))
        self.write(f"{name}/CHANGELOG.md", GOOD_CHANGELOG.format(version=version))
        self.write(f"{name}/assets/shot.png", b"\x89PNG")


class Base(unittest.TestCase):
    def setUp(self):
        self.head = Tree()
        self.base = Tree()
        self.addCleanup(self.head.close)
        self.addCleanup(self.base.close)

    def result(self, name):
        return gates.gate(name, self.head.root, self.base.root)

    def problems(self, name):
        return self.result(name).problems


class ChangedTest(unittest.TestCase):
    def test_plugin_folders_only(self):
        files = [
            "plugins/discord/init.luau",
            "plugins/discord/README.md",
            "plugins/git/plugin.toml",
            "plugins/registry.toml",
            "plugins/README.md",
            "server/h7-core/src/lib.rs",
            "plugin-registry/discord/init.luau",
        ]
        self.assertEqual(gates.changed(files), ["discord", "git"])


class GoodTest(Base):
    def test_a_good_first_publish_passes_but_needs_review(self):
        self.head.good("hello")
        result = self.result("hello")
        self.assertEqual(result.problems, [])
        self.assertEqual(result.review, ["first publish"])

    def test_a_good_update_passes_without_review(self):
        self.base.good("hello", "1.0.0")
        self.head.good("hello", "1.0.1")
        result = self.result("hello")
        self.assertEqual(result.problems, [])
        self.assertEqual(result.review, [])

    def test_an_unported_default_bumped_with_h7_is_not_a_publish(self):
        v1 = 'name = "agents"\nversion = "{}"\ndefault = true\n'
        self.base.write("agents/plugin.toml", v1.format("0.4.0"))
        self.head.write("agents/plugin.toml", v1.format("0.4.1"))
        self.head.registry("[plugins.agents]\ntier = \"official\"\ndefault = true\n")
        result = self.result("agents")
        self.assertEqual((result.problems, result.review), ([], []))
        # A new default in the 0.4 format still needs a maintainer.
        self.head.write("backend/plugin.toml", v1.format("0.4.1").replace("agents", "backend"))
        self.head.registry("[plugins.backend]\ntier = \"official\"\ndefault = true\n")
        result = self.result("backend")
        self.assertEqual((result.problems, result.review), ([], ["first publish"]))

    def test_an_unported_plugin_that_is_not_a_default_is_gated(self):
        v1 = 'name = "sparkle"\nversion = "{}"\n'
        self.base.write("sparkle/plugin.toml", v1.format("0.4.0"))
        self.head.write("sparkle/plugin.toml", v1.format("0.4.1"))
        self.head.registry("[plugins.sparkle]\ntier = \"official\"\n")
        self.assertIn("sparkle: tests: no tests/*.spec.luau", self.problems("sparkle"))

    def test_a_removed_plugin_has_nothing_to_gate(self):
        self.base.good("hello")
        result = self.result("hello")
        self.assertEqual((result.problems, result.review), ([], []))


class NameTest(Base):
    def test_a_docs_page_name_is_refused(self):
        guide = self.head.root / "docs" / "plugins" / "guide"
        guide.mkdir(parents=True)
        (guide / "testing.md").write_text("---\ntitle: T\n---\n", encoding="utf-8")
        for name in ["testing", "directory", "api"]:
            self.head.good(name)
            self.assertEqual(
                self.problems(name),
                [f"{name}: name: /docs/plugins/{name} is a page of the author docs, so a plugin cannot be called {name}"],
            )

    def test_an_update_is_not_refused_for_its_name(self):
        guide = self.head.root / "docs" / "plugins" / "guide"
        guide.mkdir(parents=True)
        (guide / "themes.md").write_text("---\ntitle: T\n---\n", encoding="utf-8")
        self.base.good("themes", "1.0.0")
        self.head.good("themes", "1.0.1")
        self.assertEqual(self.problems("themes"), [])

    def test_the_repo_guides_are_reserved(self):
        names = gates.reserved_names(ROOT)
        for name in ["testing", "first-plugin", "reactive-ui", "components", "directory", "api", "index"]:
            self.assertIn(name, names)


class DocsTest(Base):
    def test_no_readme(self):
        self.head.good("hello")
        (self.head.root / "plugins/hello/README.md").unlink()
        self.assertEqual(self.problems("hello"), ["hello: docs: no README.md"])

    def test_readme_must_mention_settings_and_actions(self):
        self.head.good("hello")
        self.head.write("hello/README.md", "# hello\n")
        self.assertEqual(
            self.problems("hello"),
            [
                "hello: docs: README.md does not mention the setting show_title",
                "hello: docs: README.md does not mention the action open",
            ],
        )

    def test_a_ui_plugin_needs_a_screenshot(self):
        self.head.good("hello")
        (self.head.root / "plugins/hello/assets/shot.png").unlink()
        self.assertEqual(
            self.problems("hello"),
            ["hello: screenshots: a plugin with the UI service needs a .png or .gif in assets/"],
        )

    def test_screenshot_size_limits(self):
        self.head.good("hello")
        self.head.write("hello/assets/big.gif", b"x" * (2 * 1024 * 1024 + 1))
        self.assertEqual(self.problems("hello"), ["hello: screenshots: assets/big.gif is over 2 MiB"])
        for i in range(5):
            self.head.write(f"hello/assets/{i}.png", b"x" * (2 * 1024 * 1024))
        (self.head.root / "plugins/hello/assets/big.gif").unlink()
        self.assertEqual(self.problems("hello"), ["hello: screenshots: assets/ is over 8 MiB"])


class TestsGateTest(Base):
    def test_at_least_one_spec(self):
        self.head.good("hello")
        (self.head.root / "plugins/hello/tests/main.spec.luau").unlink()
        self.assertEqual(self.problems("hello"), ["hello: tests: no tests/*.spec.luau"])


class EagerWarningTest(Base):
    def eager(self, load, schema=4):
        self.head.good("hello")
        manifest = self.head.root / "plugins/hello/plugin.toml"
        text = manifest.read_text(encoding="utf-8").replace("schema = 3\n", f"schema = {schema}\n", 1)
        manifest.write_text(text + "\n[load]\n" + load, encoding="utf-8")
        return self.result("hello")

    def test_schema_3_eager_is_told_to_move_to_schema_4_first(self):
        result = self.eager("eager = true\n", schema=3)
        self.assertEqual(result.problems, [])
        self.assertEqual(len(result.warnings), 1)
        self.assertIn("schema 4", result.warnings[0])
        self.assertIn("schema 3", result.warnings[0])
        self.assertEqual(self.eager("eager = false\n", schema=3).warnings, [])

    def test_eager_without_eager_why_is_a_warning_not_a_problem(self):
        result = self.eager("eager = true\n")
        self.assertEqual(result.problems, [])
        self.assertEqual(len(result.warnings), 1)
        self.assertTrue(result.warnings[0].startswith("hello: warning: eager: "), result.warnings)
        self.assertIn("eager_why", result.warnings[0])

    def test_eager_with_eager_why_or_no_eager_is_quiet(self):
        self.assertEqual(self.eager('eager = true\neager_why = "It draws the status bar."\n').warnings, [])
        self.assertEqual(self.eager('eager = true\neager_why = "  "\n').warnings[0][:22], "hello: warning: eager:")
        self.assertEqual(self.eager("eager = false\n").warnings, [])
        self.head.good("plain")
        self.assertEqual(self.result("plain").warnings, [])

    def test_the_warning_is_printed_and_the_gates_pass(self):
        self.base.good("hello", "1.0.0")
        self.head.good("hello", "1.0.1")
        manifest = self.head.root / "plugins/hello/plugin.toml"
        manifest.write_text(manifest.read_text(encoding="utf-8") + "\n[load]\neager = true\n", encoding="utf-8")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = gates.main(["check", "--root", str(self.head.root), "--base", str(self.base.root), "hello"])
        self.assertEqual(code, 0, out.getvalue())
        self.assertIn("hello: warning: eager: ", out.getvalue())
        self.assertIn("ok hello", out.getvalue())


class SemverTest(Base):
    def test_the_version_must_go_up(self):
        self.base.good("hello", "1.0.0")
        self.head.good("hello", "1.0.0")
        self.assertEqual(self.problems("hello"), ["hello: semver: version 1.0.0 is not above 1.0.0"])
        self.head.good("hello", "0.9.0")
        self.assertEqual(self.problems("hello"), ["hello: semver: version 0.9.0 is not above 1.0.0"])

    def test_a_bad_version(self):
        self.head.good("hello", "one")
        self.assertIn("hello: semver: version one is not semver", self.problems("hello")[0])

    def test_an_unparsable_base_version_fails_closed(self):
        # Without a base the bump rules (a new sensitive scope needs a
        # major bump) cannot be checked, so the gate does not pass.
        self.base.good("hello", "old")
        self.head.good("hello", "1.0.1", 'exec = { version = "^1.0", scopes = ["run"] }')
        problems = self.problems("hello")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("hello: semver: the base version old is not semver", problems[0])

    def test_the_changelog_needs_the_version(self):
        self.base.good("hello", "1.0.0")
        self.head.good("hello", "1.0.1")
        self.head.write("hello/CHANGELOG.md", GOOD_CHANGELOG.format(version="1.0.0"))
        self.assertEqual(self.problems("hello"), ["hello: changelog: CHANGELOG.md has no entry for 1.0.1"])

    def test_the_changelog_must_be_inside_the_plugin_folder(self):
        self.head.good("other")
        self.head.good("hello")
        manifest = (self.head.root / "plugins/hello/plugin.toml").read_text(encoding="utf-8")
        self.head.write("hello/plugin.toml", 'changelog = "../other/CHANGELOG.md"\n' + manifest)
        (self.head.root / "plugins/hello/CHANGELOG.md").unlink()
        self.assertEqual(
            self.problems("hello"),
            ["hello: changelog: ../other/CHANGELOG.md is outside the plugin folder"],
        )

    def test_a_service_change_needs_a_minor_bump(self):
        self.base.good("hello", "1.0.0")
        self.head.good("hello", "1.0.1", 'net = { version = "^2.0", hosts = ["api.github.com"] }')
        self.assertEqual(
            self.problems("hello"),
            ["hello: semver: services, scopes or parameters changed: 1.0.1 needs at least 1.1.0"],
        )
        self.head.good("hello", "1.1.0", 'net = { version = "^2.0", hosts = ["api.github.com"] }')
        self.assertEqual(self.problems("hello"), [])

    def test_a_why_or_range_change_is_not_a_service_change(self):
        self.base.good("hello", "1.0.0", 'git = { version = "^2.0", scopes = ["read"], why = "a" }')
        self.head.good("hello", "1.0.1", 'git = { version = "^2.1", scopes = ["read"], why = "b" }')
        self.assertEqual(self.problems("hello"), [])

    def test_a_new_sensitive_scope_needs_a_major_bump(self):
        # exec run is sensitive in the repo's grants.json.
        self.base.good("hello", "1.2.0")
        exec_run = 'exec = { version = "^1.0", scopes = ["run"], programs = ["gh"] }'
        self.head.good("hello", "1.3.0", exec_run)
        self.assertEqual(
            self.problems("hello"),
            ["hello: semver: new sensitive scope exec.run: 1.3.0 needs at least 2.0.0"],
        )
        self.head.good("hello", "2.0.0", exec_run)
        self.assertEqual(self.problems("hello"), [])

    def test_a_listed_sensitive_scope_of_a_held_service_needs_a_major_bump(self):
        self.base.good("hello", "1.2.0", 'git = { version = "^1.0" }')
        self.head.good("hello", "1.3.0", 'git = { version = "^1.0", scopes = ["write"] }')
        self.assertEqual(
            self.problems("hello"),
            ["hello: semver: new sensitive scope git.write: 1.3.0 needs at least 2.0.0"],
        )

    def test_basic_scopes_are_not_sensitive(self):
        # git with no scopes holds read, its basic scope; exec with no
        # scopes holds nothing (default-deny, contract spec 7.3).
        self.base.good("hello", "1.2.0")
        self.head.good("hello", "1.3.0", 'git = { version = "^1.0" }\nexec = { version = "^1.0", programs = ["gh"] }')
        self.assertEqual(self.problems("hello"), [])

    def test_implied_scopes_count(self):
        self.base.grants({"vault": {"open": {"implies": ["peek"]}, "peek": {"sensitive": True}}})
        self.base.good("hello", "1.2.0")
        self.head.good("hello", "1.3.0", 'vault = { version = "^1.0", scopes = ["open"] }')
        self.assertEqual(
            self.problems("hello"),
            ["hello: semver: new sensitive scope vault.peek: 1.3.0 needs at least 2.0.0"],
        )

    def test_below_1_0_the_breaking_bump_is_the_minor(self):
        # Cargo's rule, as service ranges use: ^0.3 does not take 0.4.
        self.base.good("hello", "0.3.1")
        self.head.good("hello", "0.4.0", 'exec = { version = "^1.0", scopes = ["run"], programs = ["gh"] }')
        self.assertEqual(self.problems("hello"), [])

    def test_no_plugin_may_hold_a_scope_that_is_not_grantable(self):
        manage = 'plugins = { version = "^1.0", scopes = ["manage"] }'
        for name in ("mgr", "com"):
            self.head.good(name, "1.0.0", manage)
        self.head.registry('[plugins.mgr]\ntier = "official"\n[plugins.com]\ntier = "community"\n')
        self.head.codeowners("/plugins/ @hkfe\n/plugins/com/ @someone\n")
        self.assertEqual(self.problems("mgr"), ["mgr: scopes: the manage scope of plugins is not open to plugins"])
        self.assertEqual(self.problems("com"), ["com: scopes: the manage scope of plugins is not open to plugins"])

    def test_a_tiered_scope_is_only_for_its_tiers(self):
        self.base.grants({"vault": {"admin": {"tiers": ["official"]}}})
        admin = 'vault = { version = "^1.0", scopes = ["admin"] }'
        for name in ("mgr", "com", "ver"):
            self.head.good(name, "1.0.0", admin)
        self.head.registry(
            """
            [plugins.mgr]
            tier = "official"
            [plugins.com]
            tier = "community"
            [plugins.ver]
            tier = "community"
            verified = true
            """
        )
        self.head.codeowners("/plugins/ @hkfe\n/plugins/com/ @someone\n/plugins/ver/ @someone\n")
        self.assertEqual(self.problems("mgr"), [])
        self.assertEqual(
            self.problems("com"),
            ["com: scopes: the admin scope of vault is only for official plugins, and com is community"],
        )
        self.assertEqual(
            self.problems("ver"),
            ["ver: scopes: the admin scope of vault is only for official plugins, and ver is verified"],
        )

    def test_the_tiers_come_from_the_base_grants(self):
        self.base.grants({"vault": {"admin": {"tiers": ["official", "verified"]}}})
        self.head.grants({"vault": {"admin": {"tiers": ["official"]}}})
        self.head.good("ver", "1.0.0", 'vault = { version = "^1.0", scopes = ["admin"] }')
        self.head.registry('[plugins.ver]\ntier = "community"\nverified = true\n')
        self.head.codeowners("/plugins/ @hkfe\n/plugins/ver/ @someone\n")
        self.assertEqual(self.problems("ver"), [])

    def test_sensitive_comes_from_the_base_grants(self):
        self.base.grants({"net": {"request": {"basic": True, "sensitive": True}}})
        self.base.good("hello", "1.0.0")
        self.head.good("hello", "1.1.0", 'net = { version = "^1.0", hosts = ["a.example"] }')
        self.assertEqual(
            self.problems("hello"),
            ["hello: semver: new sensitive scope net.request: 1.1.0 needs at least 2.0.0"],
        )

    def test_a_change_cannot_lower_a_sensitivity_for_itself(self):
        self.base.grants({"exec": {"run": {"sensitive": True}}})
        self.head.grants({"exec": {"run": {"sensitive": False}}})
        self.base.good("hello", "1.2.0")
        self.head.good("hello", "1.3.0", 'exec = { version = "^1.0", scopes = ["run"], programs = ["gh"] }')
        self.assertEqual(
            self.problems("hello"),
            ["hello: semver: new sensitive scope exec.run: 1.3.0 needs at least 2.0.0"],
        )

    def test_a_base_without_grants_uses_the_checkouts(self):
        self.assertFalse((self.base.root / gates.GRANTS).exists())
        self.assertEqual(gates.grants(self.base.root), gates.grants(ROOT))
        self.assertTrue(gates.grants(ROOT)["exec"]["scopes"]["run"]["sensitive"])

    def test_schema_1_and_2_permissions_count_as_services(self):
        self.base.write("old/plugin.toml", 'name = "old"\nversion = "0.1.0"\npermissions = ["run"]\nrun = ["git"]\n')
        self.head.write("old/plugin.toml", 'name = "old"\nversion = "0.1.1"\npermissions = ["run"]\nrun = ["git", "gh"]\n')
        self.assertEqual(gates.services({"permissions": ["run"], "run": ["git"]}), {"run": {"programs": ["git"]}})
        result = self.result("old")
        self.assertIn("old: semver: services, scopes or parameters changed: 0.1.1 needs at least 0.2.0", result.problems)
        self.assertEqual(result.review, ["new run.programs: gh"])


NO_REMOTE = """
[errors.no_remote]
title = "The remote is missing"
message = "No remote named {remote}"
next = "add the remote with git remote add"
class = "state"
severity = "warn"
fixer = "person"
fields = ["remote"]
"""

PUSH_FAILED = """
[errors.push_failed]
title = "The push failed"
message = "The push failed"
fix = "read the push's output first"
class = "plugin"
severity = "error"
"""


class CodesTest(Base):
    def coded(self, tree, version, errors):
        """A good plugin `hello` at `version`, on plugin API 3, declaring
        `errors`."""
        tree.good("hello", version)
        path = tree.root / "plugins" / "hello" / "plugin.toml"
        text = path.read_text(encoding="utf-8").replace("schema = 3", "schema = 4")
        path.write_text(text + errors, encoding="utf-8")

    def test_complete_codes_pass(self):
        self.coded(self.head, "1.0.0", NO_REMOTE + PUSH_FAILED)
        self.assertEqual(self.problems("hello"), [])

    def test_an_incomplete_code_fails(self):
        bad = """
[errors.bad]
title = "Bad"
message = "Bad {thing} in {place}"
class = "h7"
severity = "fatal"
fixer = "person"
link = "fatal"
fields = ["place"]
once = ["when"]
"""
        self.coded(self.head, "1.0.0", bad)
        self.assertEqual(
            self.problems("hello"),
            [
                "hello: codes: [errors.bad] class = 'h7' is not one of backend, config, grant, info, input, limit, network, plugin, setup, state, transient",
                "hello: codes: [errors.bad] severity = 'fatal' is not one of error, info, warn",
                "hello: codes: [errors.bad] sets link, which only H7's own codes may",
                "hello: codes: [errors.bad] needs next: what the person can do now",
                "hello: codes: [errors.bad] names {thing} but fields does not list thing",
                "hello: codes: [errors.bad] names {when} but fields does not list when",
            ],
        )

    def test_a_code_needs_its_title_message_class_and_severity_and_an_authors_fix(self):
        self.coded(self.head, "1.0.0", "\n[errors.bare]\nnext = \"n\"\n")
        self.assertEqual(
            self.problems("hello"),
            [
                "hello: codes: [errors.bare] needs title",
                "hello: codes: [errors.bare] needs message",
                "hello: codes: [errors.bare] needs class",
                "hello: codes: [errors.bare] needs severity",
                "hello: codes: [errors.bare] needs fix: fixer is author",
            ],
        )

    def test_a_word_that_is_not_a_string_is_a_problem_not_a_crash(self):
        self.coded(self.head, "1.0.0", PUSH_FAILED.replace('class = "plugin"', 'class = ["x"]'))
        self.assertEqual(
            self.problems("hello"),
            [
                "hello: codes: [errors.push_failed] needs class",
                "hello: codes: [errors.push_failed] class = ['x'] is not one of backend, config, grant, info, input, limit, network, plugin, setup, state, transient",
            ],
        )

    def test_an_api_2_manifest_is_not_held_to_the_api_3_keys(self):
        self.head.good("hello", "1.0.0")
        path = self.head.root / "plugins" / "hello" / "plugin.toml"
        old = '\n[errors.old]\nlevel = "error"\nmessage = "Old"\nhelp = "h"\n'
        path.write_text(path.read_text(encoding="utf-8") + old, encoding="utf-8")
        self.assertEqual(self.problems("hello"), [])

    def test_a_removed_code_on_a_minor_bump_fails(self):
        self.coded(self.base, "1.2.0", NO_REMOTE + PUSH_FAILED)
        self.coded(self.head, "1.3.0", NO_REMOTE)
        self.assertEqual(
            self.problems("hello"),
            ["hello: codes: hello/push_failed removed with no replaces naming it: 1.3.0 needs at least 2.0.0"],
        )
        self.coded(self.head, "2.0.0", NO_REMOTE)
        self.assertEqual(self.problems("hello"), [])

    def test_a_removed_code_another_replaces_needs_no_breaking_bump(self):
        self.coded(self.base, "1.2.0", NO_REMOTE + PUSH_FAILED)
        for replaces in ('"push_failed"', '"hello/push_failed"'):
            took = NO_REMOTE.replace('fields = ["remote"]', f'fields = ["remote"]\nreplaces = [{replaces}]')
            self.coded(self.head, "1.2.1", took)
            self.assertEqual(self.problems("hello"), [], replaces)

    def test_below_1_0_a_removed_code_needs_the_minor(self):
        self.coded(self.base, "0.3.1", NO_REMOTE + PUSH_FAILED)
        self.coded(self.head, "0.3.2", NO_REMOTE)
        self.assertEqual(
            self.problems("hello"),
            ["hello: codes: hello/push_failed removed with no replaces naming it: 0.3.2 needs at least 0.4.0"],
        )
        self.coded(self.head, "0.4.0", NO_REMOTE)
        self.assertEqual(self.problems("hello"), [])


class AgentToolsTest(Base):
    # The tools service's parameter comes from the [tools.<name>] tables,
    # not from [services.tools].
    def tools_plugin(self, tree, version, tools):
        tree.good("hello", version)
        manifest = GOOD_MANIFEST.format(name="hello", version=version, services='tools = { version = "^2.0" }')
        for name, read_only in tools.items():
            manifest += f"\n[tools.{name}]\ndescription = \"A tool\"\nread_only = {str(read_only).lower()}\n"
        tree.write("hello/plugin.toml", manifest)
        tree.write("hello/README.md", GOOD_README.format(name="hello") + "".join(f"\nThe `{n}` tool.\n" for n in tools))

    def test_a_new_tool_needs_a_minor_bump_and_review(self):
        self.tools_plugin(self.base, "1.0.0", {"status": True})
        self.tools_plugin(self.head, "1.0.1", {"status": True, "delete_everything": True})
        result = self.result("hello")
        self.assertEqual(result.problems, ["hello: semver: services, scopes or parameters changed: 1.0.1 needs at least 1.1.0"])
        self.assertEqual(result.review, ["new tools.read_only: delete_everything", "new tools.tools: delete_everything"])
        self.tools_plugin(self.head, "1.1.0", {"status": True, "delete_everything": True})
        self.assertEqual(self.result("hello").problems, [])

    def test_a_read_only_flip_needs_a_minor_bump(self):
        self.tools_plugin(self.base, "1.0.0", {"status": False})
        self.tools_plugin(self.head, "1.0.1", {"status": True})
        result = self.result("hello")
        self.assertEqual(result.problems, ["hello: semver: services, scopes or parameters changed: 1.0.1 needs at least 1.1.0"])
        self.assertEqual(result.review, ["new tools.read_only: status"])

    def test_dropping_read_only_needs_no_review(self):
        self.tools_plugin(self.base, "1.0.0", {"status": True})
        self.tools_plugin(self.head, "1.1.0", {"status": False})
        result = self.result("hello")
        self.assertEqual(result.problems, [])
        self.assertEqual(result.review, [])

    def test_the_tools_parameter_comes_from_the_tool_tables(self):
        manifest = {"services": {"tools": "^2.0"}, "tools": {"b": {"read_only": True}, "a": {}}}
        self.assertEqual(gates.services(manifest), {"tools": {"tools": ["a", "b"], "read_only": ["b"]}})


class GrantDiffTest(Base):
    """The diff the host shows on update (plugin API v3 17.2), and the bump
    it implies."""

    NET_A = 'net = { version = "^1.0", scopes = ["request"], hosts = ["a.example"] }'
    NET_AB = 'net = { version = "^1.0", scopes = ["request"], hosts = ["a.example", "api.github.com"] }'

    def hooked(self, tree, version, points):
        tree.good("hello", version)
        manifest = GOOD_MANIFEST.format(name="hello", version=version, services="")
        manifest += "".join(f'\n[hooks.{p}]\nwhy = "A reason."\n' for p in points)
        tree.write("hello/plugin.toml", manifest)

    def diff(self, before, after):
        table = gates.grants(ROOT)
        return gates.grant_diff(before, after, table)

    def test_each_field(self):
        table_rows = [
            ({}, {"git": {"version": "^1.0", "scopes": ["write"]}}, "added_scopes", ["git.read", "git.write"]),
            ({"git": {"version": "^1.0", "scopes": ["write"]}}, {"git": {"version": "^1.0"}}, "removed_scopes", ["git.write"]),
            ({"net": {"scopes": ["request"], "hosts": ["a"]}}, {"net": {"scopes": ["request"], "hosts": ["a", "b"]}}, "added_hosts", ["b"]),
            ({"exec": {"scopes": ["run"], "programs": ["git"]}}, {"exec": {"scopes": ["run"], "programs": ["gh", "git"]}}, "added_programs", ["gh"]),
            ({}, {"files": {"read": ["$data/cache"]}}, "added_paths", ["files.read $data/cache"]),
        ]
        for old, new, field, want in table_rows:
            d = self.diff({"services": old}, {"services": new})
            self.assertEqual(d[field], want, field)
        d = self.diff({}, {"hooks": {"tool_check": {"why": "a"}}})
        self.assertEqual(d["added_hooks"], ["tool_check"])
        d = self.diff({}, {"tools": {"count": {"description": "c"}}})
        self.assertEqual((d["added_tools"], d["sensitive"]), (["count"], []))

    def test_only_a_path_outside_data_is_sensitive(self):
        d = self.diff({}, {"services": {"files": {"read": ["$data/cache"]}}})
        self.assertEqual(d["sensitive"], [])
        d = self.diff({}, {"services": {"files": {"read": ["$workspace"]}}})
        self.assertEqual(d["sensitive"], ["new path files.read $workspace"])

    def test_a_data_path_needs_only_a_minor_bump(self):
        self.base.good("hello", "1.2.0")
        self.head.good("hello", "1.2.1", 'files = { version = "^1.0", write = ["$data/cache"] }')
        self.assertEqual(
            self.problems("hello"),
            ["hello: semver: services, scopes or parameters changed: 1.2.1 needs at least 1.3.0"],
        )
        self.head.good("hello", "1.3.0", 'files = { version = "^1.0", write = ["$data/cache"] }')
        self.assertEqual(self.problems("hello"), [])

    def test_hosts_the_grant_does_not_hold_are_no_addition(self):
        d = self.diff({"services": {}}, {"services": {"net": {"hosts": ["a"]}}})
        self.assertEqual((d["added_hosts"], d["sensitive"]), ([], []))

    def test_a_host_only_addition_needs_a_breaking_bump(self):
        self.base.good("hello", "1.2.0", self.NET_A)
        self.head.good("hello", "1.3.0", self.NET_AB)
        self.assertEqual(
            self.problems("hello"),
            ["hello: semver: new host api.github.com: 1.3.0 needs at least 2.0.0"],
        )
        self.head.good("hello", "2.0.0", self.NET_AB)
        self.assertEqual(self.problems("hello"), [])

    def test_a_new_hook_point_needs_a_breaking_bump_and_review(self):
        self.hooked(self.base, "1.2.0", [])
        self.hooked(self.head, "1.3.0", ["tool_check"])
        result = self.result("hello")
        self.assertEqual(result.problems, ["hello: semver: new hook point tool_check: 1.3.0 needs at least 2.0.0"])
        self.assertEqual(result.review, ["new hook point tool_check"])
        self.hooked(self.head, "2.0.0", ["tool_check"])
        self.assertEqual(self.problems("hello"), [])

    def test_a_removed_hook_point_needs_a_minor_bump(self):
        self.hooked(self.base, "1.2.0", ["tool_check"])
        self.hooked(self.head, "1.2.1", [])
        self.assertEqual(self.problems("hello"), ["hello: semver: hook points changed: 1.2.1 needs at least 1.3.0"])
        self.hooked(self.head, "1.3.0", [])
        self.assertEqual(self.result("hello").problems, [])
        self.assertEqual(self.result("hello").review, [])

    def test_a_removed_scope_needs_only_a_minor_bump(self):
        self.base.good("hello", "1.2.0", 'git = { version = "^1.0", scopes = ["write"] }')
        self.head.good("hello", "1.3.0", 'git = { version = "^1.0" }')
        self.assertEqual(self.problems("hello"), [])


class ReviewTest(Base):
    def test_a_new_service_or_scope_needs_review(self):
        self.base.good("hello", "1.0.0", 'git = { version = "^2.0", scopes = ["read"] }')
        # git write is sensitive: a breaking bump.
        self.head.good(
            "hello",
            "2.0.0",
            'git = { version = "^2.0", scopes = ["read", "write"] }\nnet = { version = "^2.0", hosts = ["a.example"] }',
        )
        result = self.result("hello")
        self.assertEqual(result.problems, [])
        self.assertEqual(result.review, ["new scope git.write", "new service net"])

    def test_dropping_a_scope_needs_no_review(self):
        self.base.good("hello", "1.0.0", 'git = { version = "^2.0", scopes = ["read", "write"] }')
        self.head.good("hello", "1.1.0", 'git = { version = "^2.0", scopes = ["read"] }')
        self.assertEqual(self.result("hello").review, [])


class CodeownersTest(Base):
    def test_a_community_plugin_needs_its_owner_line(self):
        self.head.good("hello")
        self.head.registry('[plugins.hello]\ntier = "community"\n')
        self.assertEqual(
            self.problems("hello"),
            ["hello: codeowners: .github/CODEOWNERS has no /plugins/hello/ line for its author"],
        )
        self.head.codeowners("/plugins/ @hkfe\n/plugins/hello/ @someone\n")
        self.assertEqual(self.problems("hello"), [])

    def test_maintainers_own_plugins(self):
        self.head.codeowners("# x\n/plugins/ @hkfe @Other\n/plugins/hello/ @someone\n")
        self.assertEqual(gates.maintainers(self.head.root), {"hkfe", "other"})

    def test_maintainers_own_the_registry(self):
        # The registry line names the maintainers; plugins/ itself may have
        # no owner, so changes to plugin code need no maintainer review.
        self.head.codeowners("/plugins/hello/ @someone\n/plugins/registry.toml @hkfe @Other\n")
        self.assertEqual(gates.maintainers(self.head.root), {"hkfe", "other"})
        self.head.codeowners("/plugins/ @first\n/plugins/registry.toml @hkfe\n")
        self.assertEqual(gates.maintainers(self.head.root), {"hkfe"})


class LevelsTest(Base):
    METHODS = {
        "threads.fork": {"tool": "threads:fork", "level": "proposed"},
        "threads.list_page": {"tool": "threads:read", "level": "internal", "internal_for": ["chats"]},
        "threads.list": {"tool": "threads:read"},
    }
    CODE = """\
--!strict
local Threads = h7:GetService("Threads")
-- Threads:Fork(1) in a comment is no call
--[[ Threads:Fork(2)
]]
Threads:List({})
Threads:Fork({})
h7:GetService("Threads"):ListPage({})
"""

    def setUp(self):
        super().setUp()
        self.base.grants({}, self.METHODS)

    def test_a_proposed_call_is_refused(self):
        self.head.good("hello")
        self.head.write("hello/src/init.luau", self.CODE)
        self.assertEqual(
            self.problems("hello"),
            [
                "hello: levels: src/init.luau:7: Threads:Fork is proposed, and the registry takes only stable calls",
                "hello: levels: src/init.luau:8: Threads:ListPage is internal, for chats only",
            ],
        )

    def test_an_internal_call_is_taken_from_the_plugin_it_is_for(self):
        self.head.good("chats")
        self.head.write("chats/src/init.luau", self.CODE)
        self.assertEqual(
            self.problems("chats"),
            ["chats: levels: src/init.luau:7: Threads:Fork is proposed, and the registry takes only stable calls"],
        )

    def test_stable_calls_pass(self):
        self.head.good("hello")
        self.head.write("hello/src/init.luau", '--!strict\nlocal T = h7:GetService("Threads")\nT:List({})\n')
        self.assertEqual(self.problems("hello"), [])

    def test_the_levels_come_from_the_base_grants(self):
        self.head.grants({}, {"threads.fork": {"tool": "threads:fork"}})
        self.head.good("hello")
        self.head.write("hello/src/init.luau", '--!strict\nlocal T = h7:GetService("Threads")\nT:Fork({})\n')
        self.assertEqual(
            self.problems("hello"),
            ["hello: levels: src/init.luau:3: Threads:Fork is proposed, and the registry takes only stable calls"],
        )


class TokensTest(Base):
    FS = 'files = { version = "^1.0", read = ["$workspace"], write = ["$home/.config/hello"] }'

    def test_a_community_plugin_may_not_declare_home_paths(self):
        self.head.good("hello", services=self.FS)
        self.head.registry('[plugins.hello]\ntier = "community"\n')
        self.head.codeowners("/plugins/ @hkfe\n/plugins/hello/ @someone\n")
        self.assertEqual(
            self.problems("hello"),
            ["hello: tokens: files write lists $home/.config/hello, but a community plugin may not use $home"],
        )

    def test_a_plugin_with_no_entry_publishes_as_community(self):
        self.head.good("hello", services=self.FS)
        self.assertEqual(
            self.problems("hello"),
            ["hello: tokens: files write lists $home/.config/hello, but a community plugin may not use $home"],
        )

    def test_verified_and_official_plugins_may(self):
        self.head.good("hello", services=self.FS)
        self.head.registry('[plugins.hello]\ntier = "official"\n')
        self.assertEqual(self.problems("hello"), [])
        self.head.registry('[plugins.hello]\ntier = "community"\nverified = true\n')
        self.head.codeowners("/plugins/ @hkfe\n/plugins/hello/ @someone\n")
        self.assertEqual(self.problems("hello"), [])

    def test_the_base_entry_decides_the_tier(self):
        # A pull request cannot raise its own tier.
        self.base.good("hello", "1.0.0")
        self.base.registry('[plugins.hello]\ntier = "community"\n')
        # New paths outside $data are a sensitive addition: a breaking bump.
        self.head.good("hello", "2.0.0", self.FS)
        self.head.registry('[plugins.hello]\ntier = "official"\n')
        self.assertEqual(
            self.problems("hello"),
            ["hello: tokens: files write lists $home/.config/hello, but a community plugin may not use $home"],
        )

    def test_the_limits_come_from_the_base_grants(self):
        params = {
            "read": {"kind": "paths", "token_tiers": {"$home": ["official"]}},
            "write": {"kind": "paths", "token_tiers": {}},
        }
        self.base.grants({"files": {"params": params}})
        self.assertEqual(gates.token_tiers(gates.grants(self.base.root)), {"files": {"read": {"$home": ["official"]}}})
        self.head.good("hello", services='files = { version = "^1.0", read = ["$home"], write = ["$home"] }')
        self.head.registry('[plugins.hello]\ntier = "community"\nverified = true\n')
        self.head.codeowners("/plugins/ @hkfe\n/plugins/hello/ @someone\n")
        self.assertEqual(
            self.problems("hello"),
            ["hello: tokens: files read lists $home, but a verified plugin may not use $home"],
        )

    def test_the_repo_grants_limit_home_paths(self):
        # Spec 9.2: $home in files read or write needs Verified or Official.
        home = {"$home": ["official", "verified", "unverified"]}
        self.assertEqual(gates.token_tiers(gates.grants(ROOT)), {"files": {"read": home, "write": home}})


class StartsTest(Base):
    def test_incompatible_and_removed_plugins_need_not_start(self):
        for name in ("git", "old", "gone"):
            self.head.good(name)
        self.head.registry(
            """
            [plugins.git]
            tier = "official"
            [plugins.old]
            tier = "official"
            incompatible = "0.6.0"
            reason = "uses the 0.5 sessions API"
            [plugins.gone]
            removed = "merged into git"
            [plugins.ghost]
            tier = "official"
            """
        )
        self.assertEqual(gates.starts(self.head.root), ["git"])
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(gates.main(["starts", "--root", str(self.head.root)]), 0)
        self.assertEqual(out.getvalue(), "plugins/git\n")

    def test_the_repo_leaves_out_the_0_5_plugins_not_yet_ported(self):
        found = set(gates.starts(ROOT))
        self.assertTrue(found)
        self.assertFalse(found & {"agents", "backend", "groups", "models", "thinking"})


class ApprovedTest(unittest.TestCase):
    def review(self, user, state, commit="abc"):
        return {"user": {"login": user}, "state": state, "commit_id": commit}

    def test_a_maintainer_approved_the_head(self):
        self.assertTrue(gates.approved([self.review("hkfe", "APPROVED")], "abc", {"hkfe"}))

    def test_others_and_old_commits_do_not_count(self):
        self.assertFalse(gates.approved([self.review("someone", "APPROVED")], "abc", {"hkfe"}))
        self.assertFalse(gates.approved([self.review("hkfe", "APPROVED", "old")], "abc", {"hkfe"}))

    def test_a_maintainer_author_needs_no_review(self):
        # GitHub refuses a review of your own pull request.
        self.assertTrue(gates.approved([], "abc", {"hkfe"}, author="HKFE"))
        self.assertFalse(gates.approved([], "abc", {"hkfe"}, author="someone"))

    def comment(self, user, body, at="2026-12-21T10:00:00Z"):
        return {"user": {"login": user}, "body": body, "created_at": at}

    def test_a_maintainer_approve_comment_names_the_head(self):
        head = "abcdef1234567890"
        self.assertTrue(gates.approved([], head, {"hkfe"}, comments=[self.comment("hkfe", "/approve abcdef1")]))
        self.assertTrue(gates.approved([], head, {"hkfe"}, comments=[self.comment("hkfe", "ok\n/approve " + head)]))
        for body in ("/approve", "/approve abcdef", "/approve 1234567", "lgtm /approve abcdef1"):
            self.assertFalse(gates.approved([], head, {"hkfe"}, comments=[self.comment("hkfe", body)]), body)
        self.assertFalse(gates.approved([], head, {"hkfe"}, comments=[self.comment("someone", "/approve abcdef1")]))

    def test_a_later_change_request_overrides_an_approve_comment(self):
        head = "abcdef1234567890"
        approve = self.comment("hkfe", "/approve abcdef1", "2026-12-21T10:00:00Z")
        block = {**self.review("hkfe", "CHANGES_REQUESTED", head), "submitted_at": "2026-12-21T11:00:00Z"}
        self.assertFalse(gates.approved([block], head, {"hkfe"}, comments=[approve]))
        later = self.comment("hkfe", "/approve abcdef1", "2026-12-21T12:00:00Z")
        self.assertTrue(gates.approved([block], head, {"hkfe"}, comments=[approve, later]))

    def test_a_later_change_request_wins(self):
        reviews = [self.review("hkfe", "APPROVED"), self.review("hkfe", "COMMENTED"), self.review("hkfe", "CHANGES_REQUESTED")]
        self.assertFalse(gates.approved(reviews, "abc", {"hkfe"}))
        self.assertTrue(gates.approved(reviews + [self.review("HKFE", "APPROVED")], "abc", {"hkfe"}))


class MainTest(Base):
    def run_main(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = gates.main(list(argv))
        return code, out.getvalue(), err.getvalue()

    def test_dry_run_on_good_and_bad_plugins(self):
        self.head.good("good")
        self.head.good("bad")
        (self.head.root / "plugins/bad/README.md").unlink()
        outputs = self.head.root / "outputs"
        summary = self.head.root / "summary.md"
        code, out, _ = self.run_main(
            "check", "--root", str(self.head.root), "--base", str(self.base.root),
            "--outputs", str(outputs), "--summary", str(summary), "good", "bad",
        )
        self.assertEqual(code, 1)
        self.assertIn("bad: docs: no README.md", out)
        self.assertEqual([l for l in out.splitlines() if l.startswith("good: ") and "needs review" not in l], [])
        self.assertIn("ok good", out)
        lines = outputs.read_text(encoding="utf-8")
        self.assertIn("needs_review=true\n", lines)
        text = summary.read_text(encoding="utf-8")
        self.assertIn("| good | passed | first publish |", text)
        self.assertIn("| bad | failed | first publish |", text)

    def test_only_good_plugins_pass(self):
        self.base.good("good", "1.0.0")
        self.head.good("good", "1.0.1")
        outputs = self.head.root / "outputs"
        code, out, _ = self.run_main(
            "check", "--root", str(self.head.root), "--base", str(self.base.root), "--outputs", str(outputs), "good",
        )
        self.assertEqual(code, 0, out)
        self.assertIn("needs_review=false\n", outputs.read_text(encoding="utf-8"))

    def test_changed_prints_names(self):
        files = self.head.root / "files"
        files.write_text("plugins/a/x.luau\nplugins/registry.toml\nplugins/b/plugin.toml\n", encoding="utf-8")
        outputs = self.head.root / "outputs"
        code, out, _ = self.run_main("changed", "--files", str(files), "--outputs", str(outputs))
        self.assertEqual((code, out), (0, "a\nb\n"))
        self.assertEqual(outputs.read_text(encoding="utf-8"), "root=.\nnames=a b\n")

    def test_a_change_to_the_gates_checks_the_fixture(self):
        for path in (
            "devtools/registry/gates.py",
            ".github/workflows/plugins.yml",
            "devtools/registry/fixture/plugins/hello/src/init.luau",
            "server/services/schema/gen/grants.json",
            "plugins/registry.toml",
        ):
            self.assertEqual(gates.targets([path, "server/x.rs"]), (gates.FIXTURE, ["hello"]), path)
        # A changed plugin is checked instead of the fixture.
        self.assertEqual(gates.targets(["devtools/registry/gates.py", "plugins/git/init.luau"]), (".", ["git"]))
        self.assertEqual(gates.targets(["devtools/registry/build_index.py"]), (".", []))

    def test_the_fixture_passes_every_gate(self):
        result = gates.gate("hello", ROOT / gates.FIXTURE, self.base.root)
        self.assertEqual((result.problems, result.review), ([], ["first publish"]))

    def test_approved_by_author_and_comment(self):
        empty = self.head.root / "reviews.json"
        empty.write_text("[]", encoding="utf-8")
        comments = self.head.root / "comments.json"
        comments.write_text(json.dumps([{"user": {"login": "hkfe"}, "body": "/approve abc1234", "created_at": "2026-12-21T10:00:00Z"}]), encoding="utf-8")
        args = ["approved", "--root", str(self.head.root), "--reviews", str(empty), "--head", "abc1234def"]
        self.assertEqual(self.run_main(*args)[0], 1)
        self.assertEqual(self.run_main(*args, "--author", "hkfe")[0], 0)
        self.assertEqual(self.run_main(*args, "--comments", str(comments))[0], 0)

    def test_approved_exit_codes(self):
        reviews = self.head.root / "reviews.json"
        reviews.write_text(json.dumps([{"user": {"login": "hkfe"}, "state": "APPROVED", "commit_id": "abc"}]), encoding="utf-8")
        code, _, _ = self.run_main("approved", "--root", str(self.head.root), "--reviews", str(reviews), "--head", "abc")
        self.assertEqual(code, 0)
        code, out, _ = self.run_main("approved", "--root", str(self.head.root), "--reviews", str(reviews), "--head", "def")
        self.assertEqual(code, 1)
        self.assertIn("@hkfe", out)

    def test_approved_reads_the_maintainers_from_root(self):
        # CI passes the base's CODEOWNERS as --root: an owner line only in
        # the head does not make its author a maintainer.
        self.head.codeowners("/plugins/ @hkfe @mallory\n")
        reviews = self.head.root / "reviews.json"
        reviews.write_text("[]", encoding="utf-8")
        args = ["approved", "--reviews", str(reviews), "--head", "abc", "--author", "mallory"]
        self.assertEqual(self.run_main(*args, "--root", str(self.base.root))[0], 1)
        self.assertEqual(self.run_main(*args, "--root", str(self.head.root))[0], 0)

    def test_the_repo_codeowners_names_the_maintainers(self):
        self.assertIn("hkfe", gates.maintainers(ROOT))

    def test_only_maintainers_own_the_gates(self):
        # A pull request runs its own copy of these: a change needs @hkfe.
        lines = dict(gates.codeowner_lines(ROOT))
        for pattern in ("/devtools/registry/", "/.github/workflows/plugins.yml", "/.github/workflows/ci.yml", "/.github/CODEOWNERS"):
            self.assertEqual(lines.get(pattern), ["hkfe"], pattern)


if __name__ == "__main__":
    unittest.main()
