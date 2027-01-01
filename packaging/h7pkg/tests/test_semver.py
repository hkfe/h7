"""h7pkg.semver against the shared cases in devtools/qa/fixtures/semver.json, which
h7-manifest (the Rust semver crate) checks too. Runs on Python 3.9."""

from __future__ import annotations

import json
import unittest
from pathlib import Path

from h7pkg.semver import Req, SemverError, Version

REPO = Path(__file__).resolve().parents[3]
CASES = json.loads((REPO / "devtools" / "qa" / "fixtures" / "semver.json").read_text(encoding="utf-8"))


class SharedCases(unittest.TestCase):
    def test_matches(self):
        for req, version, expected in CASES["matches"]:
            with self.subTest(req=req, version=version):
                self.assertIs(Req.parse(req).matches(Version.parse(version)), expected)

    def test_invalid_requirements(self):
        for req in CASES["invalid_reqs"]:
            with self.subTest(req=req), self.assertRaises(SemverError):
                Req.parse(req)

    def test_valid_requirements(self):
        for req in CASES["valid_reqs"]:
            with self.subTest(req=req):
                Req.parse(req)

    def test_invalid_versions(self):
        for version in CASES["invalid_versions"]:
            with self.subTest(version=version), self.assertRaises(SemverError):
                Version.parse(version)

    def test_valid_versions(self):
        for version in CASES["valid_versions"]:
            with self.subTest(version=version):
                self.assertEqual(str(Version.parse(version)), version)

    def test_order(self):
        versions = [Version.parse(v) for v in CASES["order"]]
        for low, high in zip(versions, versions[1:]):
            with self.subTest(low=str(low), high=str(high)):
                self.assertLess(low, high)
                self.assertGreater(high, low)
                self.assertFalse(high <= low)
        self.assertEqual(sorted(reversed(versions)), versions)


class Details(unittest.TestCase):
    def test_build_metadata_sorts_last_and_matching_ignores_it(self):
        a, b = Version.parse("1.2.3+a"), Version.parse("1.2.3+b")
        self.assertNotEqual(a, b)
        self.assertLess(a, b)
        self.assertEqual(a.precedence(b), 0)
        self.assertTrue(Req.parse("=1.2.3").matches(b))

    def test_star_matches_any_release(self):
        self.assertEqual(Req.parse("*").comparators, ())
        self.assertEqual(str(Req.parse("*")), "*")

    def test_display(self):
        self.assertEqual(str(Req.parse(">= 1.0 ,<2")), ">=1.0, <2")
        self.assertEqual(str(Req.parse("1.2.*")), "1.2.*")
        self.assertEqual(str(Req.parse("0.3")), "^0.3")

    def test_not_text(self):
        with self.assertRaises(SemverError):
            Req.parse(3)
        with self.assertRaises(SemverError):
            Version.parse(None)

    def test_too_many_comparators(self):
        Req.parse(", ".join([">=1"] * 32))
        with self.assertRaises(SemverError):
            Req.parse(", ".join([">=1"] * 33))


if __name__ == "__main__":
    unittest.main()
