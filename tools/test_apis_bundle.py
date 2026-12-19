"""apis/ and the type bundle made from it, .github/scripts/apis_bundle.py.

The layout checks run on the real apis/ folder; the bundle checks also run on
a small fixture. luau-lsp itself runs in CI (the `luau` job), not here.
"""

import importlib.util
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "apis_bundle.py"

spec = importlib.util.spec_from_file_location("apis_bundle", SCRIPT)
apis_bundle = importlib.util.module_from_spec(spec)
sys.modules["apis_bundle"] = apis_bundle  # dataclasses look it up
spec.loader.exec_module(apis_bundle)

APIS = ROOT / "apis"


def write(root: Path, rel: str, text: str) -> None:
    path = root / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


INDEX = (
    'epoch = 2\nshared = ["_shared/Core.d.luau"]\ntest = ["_test/T.d.luau"]\n'
    '[sets]\ncore = ["UI"]\nplugin = ["Log"]\n'
    '[sensitivity]\nbasic = "listed together"\npowerful = "one line each, marked"\n'
)
LOG_TOML = (
    'name = "Log"\nkey = "log"\nversion = "2.0.0"\nset = "plugin"\nsensitivity = "basic"\n'
    '[scopes.write]\nplain = "Writes"\nsensitivity = "powerful"\n'
)
LOG = (
    "--!strict\ndeclare extern type Log with\n"
    "\t--- @scope write\n\t--- @since 2.0\n\tfunction Put(self, text: string): ()\n"
    "\t--- @signal\n\t--- @since 2.0\n\tWritten: Signal<string>\n"
    "end\n"
)


def fixture(root: Path) -> None:
    write(root, "apis.toml", INDEX)
    write(root, "_shared/Core.d.luau", "--!strict\n-- core\nexport type Json = any\n")
    write(root, "_test/T.d.luau", "--!strict\ndeclare function it(name: string): ()\n")
    write(root, "ui/service.toml", 'name = "UI"\nkey = "ui"\nversion = "2.0.0"\nset = "core"\nsensitivity = "basic"\n')
    write(root, "ui/UI.d.luau", "--!strict\ndeclare extern type UI with\nend\n")
    write(root, "ui/View.d.luau", "--!strict\nexport type Props = {}\n")
    write(root, "ui/CHANGELOG.md", "# UI\n\n## [2.0.0]\n\n### Added\n- UI.\n")
    write(root, "log/service.toml", LOG_TOML)
    write(root, "log/Log.d.luau", LOG)
    write(root, "log/CHANGELOG.md", "# Log\n\n## [2.0.0]\n\n### Added\n- Log.\n")


class LayoutTest(unittest.TestCase):
    """The real apis/ folder."""

    def test_the_real_folder_is_valid(self):
        self.assertEqual(apis_bundle.check(APIS), [])

    def test_27_services_in_five_sets(self):
        services = apis_bundle.services(APIS)
        self.assertEqual(len(services), 27)
        index = tomllib.loads((APIS / "apis.toml").read_text(encoding="utf-8"))
        self.assertEqual(index["epoch"], 2)
        self.assertEqual(list(index["sets"]), ["core", "capability", "plugin", "power", "extra"])

    def test_every_service_has_a_changelog_entry_for_its_version(self):
        for svc in apis_bundle.services(APIS):
            text = (APIS / svc.key / "CHANGELOG.md").read_text(encoding="utf-8")
            self.assertIn(f"## [{svc.version}]", text, svc.key)
            self.assertEqual(svc.version, "2.0.0", svc.key)


    def test_sessions_bypass_is_powerful(self):
        meta = tomllib.loads((APIS / "sessions" / "service.toml").read_text(encoding="utf-8"))
        self.assertEqual(meta["scopes"]["bypass"].get("sensitivity"), "powerful")

    def test_author_bundle_has_no_test_harness(self):
        self.assertNotIn("H7Test", apis_bundle.bundle(APIS))
        self.assertIn("declare H7Test", apis_bundle.bundle(APIS, test=True))

    def test_every_scope_is_tagged(self):
        # check() refuses an untagged scope; spot-check the tags it reads.
        text = (APIS / "sessions" / "Sessions.d.luau").read_text(encoding="utf-8")
        self.assertIn("--- @scope drive", text)
        self.assertIn('--- @scope bypass if mode is "bypassPermissions"', text)
        self.assertIn("--- @signal", text)

    def test_session_fields_need_read(self):
        # A Session reaches plugins through Window.Session and others, so
        # every field but Id carries the read scope itself.
        lines = (APIS / "sessions" / "Sessions.d.luau").read_text(encoding="utf-8").splitlines()
        start = lines.index("declare extern type Session with")
        doc: list[str] = []
        fields = 0
        for line in lines[start + 1:lines.index("end", start)]:
            if line.lstrip().startswith("---"):
                doc.append(line.strip())
                continue
            if line.startswith("\t") and ":" in line and not line.lstrip().startswith("function"):
                name = line.strip().split(":")[0]
                fields += 1
                if name != "Id":
                    self.assertIn("--- @scope read", doc, name)
            doc = []
        self.assertGreater(fields, 10)

    def test_usage_limits_have_both_reset_times(self):
        text = (APIS / "sessions" / "Sessions.d.luau").read_text(encoding="utf-8")
        self.assertIn("SessionResetsAtMs: number?", text)
        self.assertIn("WeeklyResetsAtMs: number?", text)


    def test_profiler_has_what_the_profile_tab_sorts_by(self):
        text = (APIS / "plugins" / "Plugins.d.luau").read_text(encoding="utf-8")
        for field in ("Trigger: string?", "TotalMs: number", "RecomputesPerSec: number", "MemoryBytes: number"):
            self.assertIn(field, text)


class CheckTest(unittest.TestCase):
    """What check() refuses, on a fixture."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        fixture(self.root)

    def tearDown(self):
        self.tmp.cleanup()

    def test_fixture_is_valid(self):
        self.assertEqual(apis_bundle.check(self.root), [])

    def test_missing_changelog(self):
        (self.root / "log" / "CHANGELOG.md").unlink()
        self.assertTrue(any("log/CHANGELOG.md" in p for p in apis_bundle.check(self.root)))

    def test_changelog_without_the_version(self):
        write(self.root, "log/CHANGELOG.md", "# Log\n\n## [1.0.0]\n")
        self.assertTrue(any("2.0.0" in p for p in apis_bundle.check(self.root)))

    def test_key_must_match_folder(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('key = "log"', 'key = "logs"'))
        self.assertTrue(any("key" in p for p in apis_bundle.check(self.root)))

    def test_set_must_match_index(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('set = "plugin"', 'set = "core"'))
        self.assertTrue(any("set" in p for p in apis_bundle.check(self.root)))

    def test_folder_not_in_index(self):
        write(self.root, "stray/service.toml", 'name = "Stray"\nkey = "stray"\nversion = "2.0.0"\nset = "core"\n')
        self.assertTrue(any("stray" in p for p in apis_bundle.check(self.root)))

    def test_shared_files_must_be_top_level(self):
        # Under [sets] they would read as a set of services.
        write(self.root, "apis.toml", 'epoch = 2\n[sets]\ncore = ["UI"]\nplugin = ["Log"]\n'
              'shared = ["_shared/Core.d.luau"]\ntest = ["_test/T.d.luau"]\n[sensitivity]\nbasic = "x"\n')
        problems = apis_bundle.check(self.root)
        self.assertTrue(any("shared" in p and "top level" in p for p in problems), problems)

    def test_declare_class_is_refused(self):
        # Luau replaced it with `declare extern type <Name> with`.
        write(self.root, "log/Log.d.luau", "--!strict\ndeclare class Log\nend\n")
        problems = apis_bundle.check(self.root)
        self.assertTrue(any("log/Log.d.luau" in p and "declare extern type" in p for p in problems), problems)

    def test_definition_must_be_strict(self):
        write(self.root, "log/Log.d.luau", "declare extern type Log with\nend\n")
        self.assertTrue(any("--!strict" in p for p in apis_bundle.check(self.root)))


class CheckMoreTest(unittest.TestCase):
    """Bad input is reported as a problem line, never raised."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        fixture(self.root)

    def tearDown(self):
        self.tmp.cleanup()

    def problems(self):
        return apis_bundle.check(self.root)

    def assertProblem(self, *parts):
        problems = self.problems()
        self.assertTrue(any(all(part in p for part in parts) for p in problems), problems)

    def test_missing_service_toml(self):
        (self.root / "log" / "service.toml").unlink()
        self.assertProblem("log/service.toml", "missing")

    def test_epoch_must_be_2(self):
        write(self.root, "apis.toml", INDEX.replace("epoch = 2", "epoch = 3"))
        self.assertProblem("epoch must be 2")

    def test_name_must_match_index(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('name = "Log"', 'name = "Logs"'))
        self.assertProblem("log/service.toml", "name is 'Logs'")

    def test_missing_main_definition(self):
        (self.root / "log" / "Log.d.luau").unlink()
        self.assertProblem("apis/log/Log.d.luau", "missing")

    def test_version_must_be_a_string(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('version = "2.0.0"', "version = 2"))
        self.assertProblem("log/service.toml", "version must be a string")

    def test_malformed_index(self):
        write(self.root, "apis.toml", "epoch = = 2\n")
        self.assertProblem("apis.toml", "not valid TOML")

    def test_malformed_service_toml(self):
        write(self.root, "log/service.toml", "name = [\n")
        self.assertProblem("log/service.toml", "not valid TOML")

    def test_missing_index(self):
        (self.root / "apis.toml").unlink()
        self.assertProblem("apis.toml", "missing")

    def test_name_listed_twice(self):
        write(self.root, "apis.toml", INDEX.replace('plugin = ["Log"]', 'plugin = ["Log", "UI"]'))
        self.assertProblem("UI is listed twice")

    def test_test_harness_list_must_not_be_empty(self):
        write(self.root, "apis.toml", INDEX.replace('test = ["_test/T.d.luau"]', "test = []"))
        self.assertProblem("`test` must be a non-empty list")

    def test_unknown_sensitivity(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('sensitivity = "powerful"', 'sensitivity = "huge"'))
        self.assertProblem("[scopes.write] sensitivity 'huge'")

    def test_scope_tag_must_name_a_scope(self):
        write(self.root, "log/Log.d.luau", LOG.replace("@scope write", "@scope wirte"))
        problems = self.problems()
        self.assertTrue(any("'wirte'" in p for p in problems), problems)
        self.assertTrue(any("'write' has no `--- @scope write`" in p for p in problems), problems)

    def test_scope_tag_may_name_another_services_scope(self):
        write(self.root, "ui/UI.d.luau", "--!strict\ndeclare extern type UI with\n"
              '\t--- @scope log.write if mode is "x"\n\t--- @since 2.0\n\tfunction Go(self): ()\nend\n')
        self.assertEqual(self.problems(), [])
        write(self.root, "ui/UI.d.luau", "--!strict\ndeclare extern type UI with\n"
              "\t--- @scope log.read\n\t--- @since 2.0\n\tfunction Go(self): ()\nend\n")
        self.assertProblem("apis/log/service.toml has no scope or parameter 'read'")

    def test_signal_needs_its_tag(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n", ""))
        self.assertProblem("Log.d.luau:7", "needs `--- @signal`")

    def test_signal_tag_only_on_signals(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @scope write\n", "\t--- @scope write\n\t--- @signal\n"))
        self.assertProblem("@signal on a member that is not a Signal")

    def test_scope_tag_must_sit_on_a_member(self):
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @scope write\n", "") + "--- @scope write\n")
        problems = self.problems()
        self.assertTrue(any("not in the doc comment of a member" in p for p in problems), problems)
        self.assertTrue(any("'write' has no `--- @scope write`" in p for p in problems), problems)

    def test_detached_cross_service_tag(self):
        write(self.root, "ui/UI.d.luau", "--!strict\ndeclare extern type UI with\nend\n--- @scope log.write\n")
        self.assertProblem("UI.d.luau:4", "not in the doc comment of a member")
        write(self.root, "ui/UI.d.luau", "--!strict\n--- @scope log.write\n\ndeclare extern type UI with\nend\n")
        self.assertProblem("UI.d.luau:2", "not in the doc comment of a member")

    def test_implies_must_name_a_scope_of_the_service(self):
        write(self.root, "log/service.toml", LOG_TOML + 'implies = ["read"]\n')
        self.assertProblem("[scopes.write] implies 'read'", "not a scope of this service")
        write(self.root, "log/service.toml", LOG_TOML + 'implies = "write"\n')
        self.assertProblem("[scopes.write] implies must be a list")

    def test_implies_has_no_cycle(self):
        write(self.root, "log/service.toml", LOG_TOML + 'implies = ["read"]\n'
              '[scopes.read]\nplain = "Reads"\nimplies = ["write"]\n')
        write(self.root, "log/Log.d.luau", LOG.replace("\t--- @signal\n", "\t--- @scope read\n\t--- @signal\n"))
        self.assertProblem("implies has a cycle")
        write(self.root, "log/service.toml", LOG_TOML + 'implies = ["write"]\n')
        self.assertProblem("implies has a cycle: write -> write")
        write(self.root, "log/service.toml", LOG_TOML.replace("[scopes.write]", '[scopes.read]\nplain = "R"\n[scopes.write]')
              + 'implies = ["read"]\n')
        self.assertEqual(self.problems(), [])

    def test_signal_tag_ignores_spacing(self):
        write(self.root, "log/Log.d.luau", LOG.replace("Written: Signal<string>", "Written:  Signal <string>"))
        self.assertEqual(self.problems(), [])
        write(self.root, "log/Log.d.luau", LOG.replace("Written: Signal<string>", "Written :Signal<string>")
              .replace("\t--- @signal\n", ""))
        self.assertProblem("needs `--- @signal`")

    def test_folder_names_by_exact_case(self):
        # Windows opens _Shared/Core.d.luau as _shared/Core.d.luau; Linux not.
        (self.root / "_shared").rename(self.root / "_Shared")
        self.assertProblem("apis/_shared/Core.d.luau", "missing")

    def test_scope_cannot_lower_sensitivity(self):
        write(self.root, "apis.toml", INDEX.replace('basic = "listed together"\n', 'basic = "a"\nsensitive = "b"\n'))
        write(self.root, "log/service.toml", LOG_TOML.replace('sensitivity = "basic"', 'sensitivity = "sensitive"')
              .replace('sensitivity = "powerful"', 'sensitivity = "basic"'))
        self.assertProblem("[scopes.write] sensitivity 'basic' is lower")

    def test_sensitivity_must_be_a_string(self):
        write(self.root, "log/service.toml", LOG_TOML.replace('sensitivity = "basic"', 'sensitivity = ["basic"]'))
        self.assertProblem("log/service.toml", "sensitivity ['basic']")

    def test_harness_entries_must_be_strings(self):
        write(self.root, "apis.toml", INDEX.replace('test = ["_test/T.d.luau"]', "test = [3]"))
        self.assertProblem("`test` must be a non-empty list")

    def test_main_definition_by_exact_case(self):
        (self.root / "log" / "Log.d.luau").rename(self.root / "log" / "log.d.luau")
        self.assertProblem("apis/log/Log.d.luau", "missing")

    def test_blank_expectation_is_refused(self):
        write(self.root, "_fail/x.luau", "--!strict\n-- expect:  \nlocal _x: number = 1\n")
        self.assertProblem("_fail/x.luau", "expect")

    def test_fail_snippet_needs_an_expectation(self):
        write(self.root, "_fail/x.luau", "--!strict\nlocal _x: number = 1\n")
        self.assertProblem("_fail/x.luau", "expect")

    def test_definition_files_by_exact_name(self):
        # Windows globs case-insensitively; only lowercase .d.luau counts.
        write(self.root, "ui/Extra.D.LUAU", "not luau")
        write(self.root, "ui/a.d.luau", "--!strict\n")
        names = [p.name for p in apis_bundle.service_files(self.root, apis_bundle.services(self.root)[0])]
        self.assertEqual(names, ["UI.d.luau", "View.d.luau", "a.d.luau"])


class BundleTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        fixture(self.root)

    def tearDown(self):
        self.tmp.cleanup()

    def test_order_is_shared_then_sets_in_index_order(self):
        files = [p.relative_to(self.root).as_posix() for p in apis_bundle.bundle_files(self.root)]
        self.assertEqual(files, ["_shared/Core.d.luau", "ui/UI.d.luau", "ui/View.d.luau", "log/Log.d.luau"])

    def test_bundle_has_one_strict_line_and_names_each_file(self):
        text = apis_bundle.bundle(self.root)
        self.assertTrue(text.startswith("--!strict\n"))
        self.assertEqual(text.count("--!strict"), 1)
        self.assertIn("-- apis/ui/UI.d.luau", text)
        self.assertLess(text.index("export type Json"), text.index("declare extern type UI"))
        self.assertNotIn("declare function it", text)

    def test_test_bundle_appends_the_harness(self):
        text = apis_bundle.bundle(self.root, test=True)
        self.assertEqual(text.count("--!strict"), 1)
        self.assertGreater(text.index("declare function it"), text.index("declare extern type Log"))

    def test_probe_gets_every_service(self):
        probe = apis_bundle.probe(self.root)
        self.assertTrue(probe.startswith("--!strict\n"))
        self.assertIn('local _UI: UI = h7:GetService("UI")', probe)
        self.assertIn('local _Log: Log = h7:GetService("Log")', probe)

    def test_write_outputs(self):
        with tempfile.TemporaryDirectory() as out:
            apis_bundle.write_outputs(self.root, Path(out))
            names = sorted(p.name for p in Path(out).iterdir())
            self.assertEqual(names, ["h7-test.d.luau", "h7.d.luau", "probe-test.luau", "probe.luau"])

    def test_probe_test_uses_the_harness(self):
        self.assertIn("H7Test.new()", apis_bundle.probe_test())


if __name__ == "__main__":
    unittest.main()
