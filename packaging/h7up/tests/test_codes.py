"""codes.py, the generated code table (error codes spec 7.3, 16): the exit
status of a run that ends in a code, and the copy h7pkg ships beside it."""

from __future__ import annotations

import re
import unittest
from pathlib import Path

from h7up import cli, codes, core

HERE = Path(__file__).resolve().parent.parent


class CodesTest(unittest.TestCase):
    def test_a_cancelled_run_exits_130(self):
        self.assertEqual(codes.exit_status("h7/cancelled"), 130)
        self.assertEqual(codes.INTERRUPTED, 130)

    def test_a_code_exits_with_its_class(self):
        self.assertEqual(codes.CODES["h7/internal"]["class"], "h7")
        self.assertEqual(codes.exit_status("h7/internal"), 1)
        self.assertEqual(codes.exit_status("h7/bad_argument"), 2)
        self.assertEqual(codes.exit_status("h7/busy"), 11)

    def test_every_class_has_a_status(self):
        for code, spec in codes.CODES.items():
            self.assertIn(spec["class"], codes.EXIT, code)
        self.assertEqual(
            sorted(codes.EXIT.values()), [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]
        )

    def test_an_unknown_code_exits_1(self):
        self.assertEqual(codes.exit_status("h7/no_such_code"), 1)
        self.assertEqual(codes.exit_status("not a code"), 1)

    def test_an_old_name_exits_as_the_code_that_took_it_over(self):
        old, entry = next(iter(codes.RENAMED.items()))
        self.assertEqual(codes.exit_status(old), codes.exit_status(entry["new"]))

    def test_h7pkg_ships_the_same_file(self):
        mine = (HERE / "codes.py").read_bytes()
        theirs = (HERE.parent / "h7pkg" / "codes.py").read_bytes()
        self.assertEqual(mine, theirs)


class CodedFailureTest(unittest.TestCase):
    """h7 update says each failure with its code and exits with its class's
    status (error codes spec 16)."""

    def run_cli(self, *argv: str) -> tuple[int, list[str]]:
        said: list[str] = []
        return cli.run(list(argv), say=said.append), said

    def test_each_code_exits_with_its_class(self):
        self.assertEqual(codes.exit_status(core.Codes.USAGE), 2)
        self.assertEqual(codes.exit_status(core.Codes.MANAGED), 5)
        self.assertEqual(codes.exit_status(core.Codes.FAILED), 5)
        self.assertEqual(codes.exit_status(core.Codes.IO), 5)
        for code in vars(core.Codes).values():
            if isinstance(code, str) and "/" in code:
                self.assertEqual(codes.CODES[code]["area"], "update", code)

    def test_a_usage_error_still_exits_2_with_its_code(self):
        for argv in (["update", "--check", "--rollback"], ["update", "--pr", "x"], ["update", "--bogus"]):
            with self.subTest(argv=argv):
                status, said = self.run_cli(*argv)
                self.assertEqual(status, 2, said)
                self.assertTrue(said[-2].startswith("h7 update: "), said)
                self.assertTrue(said[-2].endswith(f": {core.Codes.USAGE}"), said)
                self.assertEqual(said[-1], "  next:   run h7 update --help to see what it takes")

    def test_install_py_says_the_code_without_h7_updates_next_step(self):
        status, said = self.run_cli("install")
        self.assertEqual(status, 2)
        self.assertEqual(said, [f"install.py: --clone is missing: {core.Codes.USAGE}"])

    def test_a_failure_says_error_then_its_code_then_the_next_step(self):
        self.assertEqual(
            core.coded("error: no build", core.Codes.FAILED),
            [
                f"error: no build: {core.Codes.FAILED}",
                "  next:   read the message, fix what it names, then run h7 update again",
            ],
        )
        said: list[str] = []
        self.assertEqual(core.fail(said.append, core.Codes.IO, "error: disk full", step=False), 5)
        self.assertEqual(said, [f"error: disk full: {core.Codes.IO}"])

    def test_no_code_is_written_out_by_hand(self):
        # Lint L6 of the error codes spec: every code in packaging/ comes
        # from the generated table. Tests may name codes.
        literal = re.compile(r"[\"']h7/")
        found = []
        for path in sorted(HERE.parent.rglob("*.py")):
            # Only the parts inside packaging/ count: a checkout under a
            # folder named tests must not skip every file.
            parts = path.relative_to(HERE.parent).parts
            if path.name == "codes.py" or "tests" in parts[:-1]:
                continue
            for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
                if literal.search(line):
                    found.append(f"{path.relative_to(HERE.parent)}:{number}: {line.strip()}")
        self.assertEqual(found, [])


if __name__ == "__main__":
    unittest.main()
