"""The plugin API contract fixtures, devtools/qa/fixtures/manifest/api-*: each case
is well formed, and its expectation agrees with its manifest. The validator
that must pass them lives elsewhere; this keeps the fixtures themselves
honest. Needs Python 3.11 (tomllib)."""

import json
import re
import unittest
from pathlib import Path

try:
    import tomllib
except ImportError:  # Python < 3.11: the CI job runs this file on 3.12.
    tomllib = None

ROOT = Path(__file__).resolve().parents[3]
FIXTURES = ROOT / "devtools" / "qa" / "fixtures" / "manifest"
CONTRACT = ROOT / "docs" / "plugins" / "contract.md"
NAME = re.compile(r"^[a-z][a-z0-9-]{0,39}$")
CODE = re.compile(r"^[a-z0-9-]+/[a-z0-9_]+$")


def cases():
    return sorted(FIXTURES.glob("api-*.toml"))


def lookup(table, path):
    for part in path:
        if not isinstance(table, dict) or part not in table:
            raise KeyError(path)
        table = table[part]
    return table


@unittest.skipIf(tomllib is None, "needs tomllib (Python 3.11+)")
class ContractFixturesTest(unittest.TestCase):
    def test_there_are_cases(self):
        self.assertGreaterEqual(len(cases()), 10)

    def test_every_case_has_an_expectation_and_back(self):
        tomls = {p.name[: -len(".toml")] for p in cases()}
        jsons = {p.name[: -len(".expected.json")] for p in FIXTURES.glob("api-*.expected.json")}
        self.assertEqual(tomls, jsons)

    def test_each_case(self):
        for path in cases():
            with self.subTest(case=path.name):
                manifest = tomllib.loads(path.read_text(encoding="utf-8"))
                expected = json.loads(path.with_name(path.name[: -len(".toml")] + ".expected.json").read_text(encoding="utf-8"))
                self.assertEqual(manifest.get("schema"), 2)
                self.assertRegex(manifest["name"], NAME)
                self.assertEqual("api-" + manifest["name"], path.stem)
                self.assertIn(expected["valid"], (True, False))
                if expected["valid"]:
                    self.assertEqual(set(expected), {"valid", "normalized"})
                    self.assertTrue(expected["normalized"])
                    for key in expected["normalized"]:
                        # The section a normalized key names is in the manifest.
                        self.assertIn(key.split(".")[0], manifest)
                else:
                    self.assertEqual(set(expected), {"valid", "problem", "key"})
                    self.assertRegex(expected["problem"], CODE)
                    self.assertIsInstance(expected["key"], list)
                    # The offending key is really in the manifest.
                    lookup(manifest, expected["key"])

    def test_the_contract_names_every_section_the_cases_use(self):
        text = CONTRACT.read_text(encoding="utf-8")
        for section in ["[storage]", "[exports]", "[events.<name>]", "network = { hosts", "[hooks]", "secret = true"]:
            self.assertIn(section, text)


if __name__ == "__main__":
    unittest.main()
