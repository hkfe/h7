"""The quality ladder, devtools/registry/quality.py: each check, a plugin
folder for each tier, the scope check against what the code uses, and
the quality build_index.py writes into the index. Temp trees only."""

import contextlib
import importlib.util
import io
import json
import re
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = ROOT / "devtools" / "registry"
sys.path.insert(0, str(HERE))


def load(name):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


quality = load("quality")
build_index = load("build_index")

MANIFEST = """\
schema = 3
name = "{name}"
version = "1.0.0"
description = "a plugin"
authors = ["someone"]
license = "MIT"
{extra}
[h7]
min = "0.6.0"
"""
SPEC = 'local h = H7Test.new()\nh:Load()\n'
README = "# {name}\n\nIt does one thing.\n"
EXPORTS = "--!strict\nexport type Exports = {\n\tLabel: (name: string) -> string,\n}\n"
HEALTH = 'return function()\n\treturn { { Level = "ok", Text = "fine" } }\nend\n'
PASSED = {"0.5.0": "fail", "0.6.0": "pass", "0.7.0-dev": "fail"}


class Folder:
    """A temp plugin folder."""

    def __init__(self, name="demo"):
        self.temp = tempfile.TemporaryDirectory()
        self.dir = Path(self.temp.name) / name
        self.dir.mkdir()
        self.name = name

    def write(self, rel, text):
        path = self.dir / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(textwrap.dedent(text), encoding="utf-8")

    def manifest(self, extra=""):
        self.write("plugin.toml", MANIFEST.format(name=self.name, extra=textwrap.dedent(extra)))
        return quality.tomllib.loads((self.dir / "plugin.toml").read_text(encoding="utf-8"))


def bronze(f, extra=""):
    """A plugin with specs and docs: bronze."""
    f.write("src/init.luau", "return nil\n")
    f.write("tests/demo.spec.luau", SPEC)
    f.write("README.md", README.format(name=f.name))
    return f.manifest(extra)


def silver(f):
    """Bronze, with health() and typed exports: silver."""
    manifest = bronze(f, '\n[exports]\nversion = "1.0.0"\n')
    f.write("src/health.luau", HEALTH)
    f.write("src/exports.luau", EXPORTS)
    return manifest


class Base(unittest.TestCase):
    def folder(self, name="demo"):
        f = Folder(name)
        self.addCleanup(f.temp.cleanup)
        return f


class TierTest(Base):
    def test_no_specs_is_no_tier(self):
        f = self.folder()
        manifest = bronze(f)
        (f.dir / "tests" / "demo.spec.luau").unlink()
        passed = quality.checks(f.dir, manifest)
        self.assertFalse(passed["specs"])
        self.assertIsNone(quality.tier(passed))

    def test_a_readme_that_skips_a_command_is_no_tier(self):
        f = self.folder()
        manifest = bronze(f, '\n[commands.hello]\ndescription = "says hello"\n')
        self.assertFalse(quality.checks(f.dir, manifest)["docs"])
        self.assertIsNone(quality.tier(quality.checks(f.dir, manifest)))
        f.write("README.md", "# demo\n\n`/hello` says hello.\n")
        self.assertEqual(quality.tier(quality.checks(f.dir, manifest)), "bronze")

    def test_specs_and_docs_are_bronze(self):
        f = self.folder()
        passed = quality.checks(f.dir, bronze(f))
        self.assertEqual(quality.tier(passed), "bronze")
        self.assertFalse(passed["health"])

    def test_health_typed_exports_and_minimal_scopes_are_silver(self):
        f = self.folder()
        passed = quality.checks(f.dir, silver(f))
        self.assertEqual(quality.tier(passed), "silver")
        self.assertEqual([c for c in quality.CHECKS if not passed[c]], ["compat"])

    def test_compat_green_on_top_is_gold(self):
        f = self.folder()
        self.assertEqual(quality.tier(quality.checks(f.dir, silver(f), PASSED)), "gold")

    def test_a_tier_needs_every_tier_below_it(self):
        everything = dict.fromkeys(quality.CHECKS, True)
        self.assertEqual(quality.tier(everything), "gold")
        self.assertEqual(quality.tier({**everything, "health": False}), "bronze")
        # Green compat does not lift a plugin that misses silver.
        self.assertEqual(quality.tier({**everything, "scopes": False, "compat": True}), "bronze")
        self.assertIsNone(quality.tier({**everything, "docs": False}))

    def test_extra_scope_stops_at_bronze(self):
        f = self.folder()
        silver(f)
        manifest = f.manifest('[services]\ngit = { version = "^1.0", scopes = ["write"] }\n\n[exports]\nversion = "1.0.0"\n')
        f.write("src/init.luau", 'local Git = h7:GetService("Git")\nGit:Status("."):Await()\n')
        self.assertEqual(quality.tier(quality.checks(f.dir, manifest, PASSED)), "bronze")


class ExportsTest(Base):
    def exports(self, text=None):
        f = self.folder()
        manifest = bronze(f, '\n[exports]\nversion = "1.0.0"\n')
        if text is not None:
            f.write("src/exports.luau", text)
        return quality.checks(f.dir, manifest)["exports"]

    def test_no_exports_passes(self):
        f = self.folder()
        self.assertTrue(quality.checks(f.dir, bronze(f))["exports"])

    def test_exports_need_a_typed_exports_file(self):
        self.assertFalse(self.exports())
        self.assertFalse(self.exports("return {}\n"))
        self.assertFalse(self.exports("-- export type Exports = {}\nreturn {}\n"))
        self.assertTrue(self.exports(EXPORTS))


class CompatTest(unittest.TestCase):
    def test_green_is_a_pass_on_the_newest_release_checked(self):
        self.assertTrue(quality.compat_green(PASSED))
        self.assertFalse(quality.compat_green({"0.5.0": "pass", "0.6.0": "fail"}))
        self.assertFalse(quality.compat_green({"0.6.0": "timeout"}))

    def test_a_staging_build_alone_is_not_green(self):
        self.assertFalse(quality.compat_green({"0.7.0-dev": "pass"}))
        self.assertFalse(quality.compat_green(None))
        self.assertFalse(quality.compat_green({}))

    def test_specs_that_never_passed_fail_the_specs_check(self):
        f = Folder()
        self.addCleanup(f.temp.cleanup)
        manifest = bronze(f)
        self.assertTrue(quality.checks(f.dir, manifest, {"0.6.0": "pass"})["specs"])
        self.assertFalse(quality.checks(f.dir, manifest, {"0.6.0": "fail", "0.7.0-dev": "timeout"})["specs"])


class ScopesTest(Base):
    def extra(self, services, code, load=""):
        f = self.folder()
        f.write("src/init.luau", code)
        manifest = f.manifest(f"{load}\n[services]\n{services}\n")
        return quality.extra_scopes(f.dir, manifest)

    def test_write_for_code_that_only_reads_is_extra(self):
        code = 'local Git = h7:GetService("Git")\nlocal s = Git:Status("."):Await()\n'
        self.assertEqual(self.extra('git = { version = "^1.0", scopes = ["write"] }', code), ["git write"])
        self.assertEqual(self.extra('git = { version = "^1.0", scopes = ["read"] }', code), [])

    def test_a_call_that_needs_the_scope_keeps_it(self):
        code = 'local G = h7:GetService("Git")\nG:AddWorktree(main, "b", path, nil):Await()\n'
        self.assertEqual(self.extra('git = { version = "^1.0", scopes = ["write"] }', code), [])

    def test_comments_and_strings_do_not_count(self):
        code = (
            'local Git = h7:GetService("Git")\n'
            "-- Git:AddWorktree(x)\n"
            "--[[ Git:AddWorktree(y) ]]\n"
            'print("Git:AddWorktree(z)")\n'
        )
        self.assertEqual(self.extra('git = { version = "^1.0", scopes = ["write"] }', code), ["git write"])

    def test_an_object_member_needs_its_service_scope(self):
        services = 'sessions = { version = "^2.0", scopes = ["drive"] }'
        self.assertEqual(self.extra(services, "inv.Session:Send(text)\n"), [])
        self.assertEqual(self.extra(services, "local id = inv.Session.Id\n"), ["sessions drive"])
        # Reading .Session needs sessions read.
        self.assertEqual(self.extra('sessions = { version = "^2.0", scopes = ["read"] }', "local s = inv.Session\n"), [])

    def test_a_scope_for_some_values_counts(self):
        services = 'sessions = { version = "^2.0", scopes = ["bypass"] }'
        self.assertEqual(self.extra(services, "session:SetMode(chosen.Id)\n"), [])

    def test_an_event_trigger_reads_its_signal(self):
        services = 'sessions = { version = "^2.0", scopes = ["read"] }'
        self.assertEqual(self.extra(services, "return nil\n"), ["sessions read"])
        load = '\n[load]\non = ["event:Sessions.TurnEnded"]\n'
        self.assertEqual(self.extra(services, "return nil\n", load), [])

    def test_specs_do_not_count(self):
        f = self.folder()
        f.write("src/init.luau", "return nil\n")
        f.write("tests/demo.spec.luau", 'local Git = h7:GetService("Git")\nGit:AddWorktree(a, b, c, nil)\n')
        manifest = f.manifest('\n[services]\ngit = { version = "^1.0", scopes = ["write"] }\n')
        self.assertEqual(quality.extra_scopes(f.dir, manifest), ["git write"])

    def test_a_scope_no_member_is_known_to_need_is_never_extra(self):
        self.assertEqual(self.extra('notes = { version = "^1.0", scopes = ["pin"] }', "return nil\n"), [])

    def test_the_official_plugins_have_no_extra_scope(self):
        for folder in sorted((ROOT / "plugins").iterdir()):
            if (folder / "plugin.toml").is_file():
                manifest = quality.tomllib.loads((folder / "plugin.toml").read_text(encoding="utf-8"))
                self.assertEqual(quality.extra_scopes(folder, manifest), [], folder.name)


class TablesTest(unittest.TestCase):
    def test_scopes_match_the_host(self):
        text = (ROOT / "server/plugins/host/src/manifest/parse/services.rs").read_text(encoding="utf-8")
        table = text[text.index("pub(crate) const SERVICES") : text.index("/// The service with this")]
        found = {}
        for block in re.split(r"\n    def\(", table)[1:]:
            key = re.search(r'"(\w+)"', block).group(1)
            scopes = tuple(re.findall(r'\("(\w+)", &\[', block))
            if scopes:
                found[key] = scopes
        self.assertEqual(found, quality.SCOPES)

    def test_needs_come_from_the_bundle_and_the_schema(self):
        needs = set(quality.needs())
        self.assertIn(quality.Need("Git", "AddWorktree", "git", "write", True), needs)
        self.assertIn(quality.Need("Git", "Status", "git", "read", True), needs)
        self.assertIn(quality.Need("Session", "SetMode", "sessions", "bypass", False), needs)
        self.assertIn(quality.Need("ChatRow", "Tool", "sessions", "read", False), needs)
        self.assertIn(quality.Need("Sessions", "TurnEnded", "sessions", "read", True), needs)
        # Parameters are not scopes.
        self.assertFalse([n for n in needs if n.key == "net"])

    def test_schema_calls_are_named_as_in_code(self):
        schema = {
            "service": {"name": "Git", "key": "git"},
            "calls": {
                "delete_branch": {"requires": {"tool": "git:write"}},
                "status": {"requires": {"tool": "git:read", "workspace": "read"}},
                "other": {"requires": {"tool": "thread:send"}},
            },
        }
        self.assertEqual(
            quality.schema_needs(schema),
            [quality.Need("Git", "DeleteBranch", "git", "write", True), quality.Need("Git", "Status", "git", "read", True)],
        )
        self.assertEqual(quality.schema_needs({"service": {"name": "Thread", "key": "thread"}}), [])

    def test_strip_keeps_code_and_empties_strings(self):
        src = 'a.b("x.y") -- c.d\n--[==[ e.f ]==] g[[h.i]]:j `k.l`'
        no_comments, code = quality.strip(src)
        self.assertEqual(code, 'a.b("") \n g"":j ""')
        self.assertIn('"x.y"', no_comments)
        self.assertNotIn("c.d", no_comments)


class IndexTest(Base):
    def tree(self):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        root = Path(t.name)
        (root / "plugins").mkdir()
        (root / "plugins" / "registry.toml").write_text(
            '[plugins.demo]\ntier = "community"\n\n[plugins.plain]\ntier = "community"\n', encoding="utf-8"
        )
        return root

    def plugin(self, root, name, build):
        f = Folder(name)
        self.addCleanup(f.temp.cleanup)
        build(f)
        for path in f.dir.rglob("*"):
            if path.is_file():
                target = root / "plugins" / name / path.relative_to(f.dir)
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(path.read_bytes())

    def test_each_built_version_gets_quality(self):
        root = self.tree()
        self.plugin(root, "demo", silver)
        self.plugin(root, "plain", lambda f: f.manifest())
        self.assertEqual(build_index.problems(root), [])
        plugins = build_index.build(root)["plugins"]
        self.assertEqual(plugins["demo"]["versions"]["1.0.0"]["quality"], "silver")
        self.assertIsNone(plugins["plain"]["versions"]["1.0.0"]["quality"])
        # The signer's tier is left alone.
        self.assertEqual(plugins["demo"]["tier"], "community")

    def test_the_compat_matrix_makes_gold(self):
        root = self.tree()
        self.plugin(root, "demo", silver)
        self.plugin(root, "plain", lambda f: f.manifest())
        compat = {"format": 1, "checked": "2026-12-30", "h7": ["0.6.0"], "plugins": {"demo": {"1.0.0": PASSED}}}
        plugins = build_index.build(root, compat=compat)["plugins"]
        self.assertEqual(plugins["demo"]["versions"]["1.0.0"]["quality"], "gold")

    def test_a_kept_version_keeps_its_quality(self):
        root = self.tree()
        self.plugin(root, "demo", silver)
        self.plugin(root, "plain", lambda f: f.manifest())
        previous = build_index.build(root)
        previous["plugins"]["demo"]["versions"]["0.9.0"] = {"quality": "gold", "hash": "x"}
        plugins = build_index.build(root, previous)["plugins"]
        self.assertEqual(plugins["demo"]["versions"]["0.9.0"]["quality"], "gold")
        self.assertEqual(plugins["demo"]["versions"]["1.0.0"]["quality"], "silver")


class MainTest(Base):
    def test_prints_the_tier_and_what_it_misses(self):
        f = self.folder()
        silver(f)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(quality.main([str(f.dir)]), 0)
        self.assertEqual(out.getvalue(), "demo 1.0.0: silver (misses compat)\n")

    def test_reads_the_compat_matrix(self):
        f = self.folder()
        silver(f)
        path = f.dir.parent / "compat.json"
        path.write_text(json.dumps({"format": 1, "plugins": {"demo": {"1.0.0": PASSED}}}), encoding="utf-8")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(quality.main(["--compat", str(path), str(f.dir)]), 0)
        self.assertEqual(out.getvalue(), "demo 1.0.0: gold\n")

    def test_names_an_extra_scope(self):
        f = self.folder()
        bronze(f, '\n[services]\ngit = { version = "^1.0", scopes = ["write"] }\n')
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            quality.main([str(f.dir)])
        self.assertIn("  scopes: no code needs git write\n", out.getvalue())

    def test_usage(self):
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(quality.main([]), 2)
            self.assertEqual(quality.main(["--compat"]), 2)


if __name__ == "__main__":
    unittest.main()
