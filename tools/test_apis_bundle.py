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


def fixture(root: Path) -> None:
    write(root, "apis.toml", 'epoch = 2\nshared = ["_shared/Core.d.luau"]\ntest = ["_test/T.d.luau"]\n'
          '[sets]\ncore = ["UI"]\nplugin = ["Log"]\n')
    write(root, "_shared/Core.d.luau", "--!strict\n-- core\nexport type Json = any\n")
    write(root, "_test/T.d.luau", "--!strict\ndeclare function it(name: string): ()\n")
    write(root, "ui/service.toml", 'name = "UI"\nkey = "ui"\nversion = "2.0.0"\nset = "core"\n')
    write(root, "ui/UI.d.luau", "--!strict\ndeclare extern type UI with\nend\n")
    write(root, "ui/View.d.luau", "--!strict\nexport type Props = {}\n")
    write(root, "ui/CHANGELOG.md", "# UI\n\n## [2.0.0]\n\n### Added\n- UI.\n")
    write(root, "log/service.toml", 'name = "Log"\nkey = "log"\nversion = "2.0.0"\nset = "plugin"\n')
    write(root, "log/Log.d.luau", "--!strict\ndeclare extern type Log with\nend\n")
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
        write(self.root, "log/service.toml", 'name = "Log"\nkey = "logs"\nversion = "2.0.0"\nset = "plugin"\n')
        self.assertTrue(any("key" in p for p in apis_bundle.check(self.root)))

    def test_set_must_match_index(self):
        write(self.root, "log/service.toml", 'name = "Log"\nkey = "log"\nversion = "2.0.0"\nset = "core"\n')
        self.assertTrue(any("set" in p for p in apis_bundle.check(self.root)))

    def test_folder_not_in_index(self):
        write(self.root, "stray/service.toml", 'name = "Stray"\nkey = "stray"\nversion = "2.0.0"\nset = "core"\n')
        self.assertTrue(any("stray" in p for p in apis_bundle.check(self.root)))

    def test_shared_files_must_be_top_level(self):
        # Under [sets] they would read as a set of services.
        write(self.root, "apis.toml", 'epoch = 2\n[sets]\ncore = ["UI"]\nplugin = ["Log"]\n'
              'shared = ["_shared/Core.d.luau"]\ntest = ["_test/T.d.luau"]\n')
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
            self.assertEqual(names, ["h7-test.d.luau", "h7.d.luau", "probe.luau"])


if __name__ == "__main__":
    unittest.main()
