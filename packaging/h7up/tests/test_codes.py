"""codes.py, the generated code table (error codes spec 7.3, 16): the exit
status of a run that ends in a code, and the copy h7pkg ships beside it."""

from __future__ import annotations

import unittest
from pathlib import Path

from h7up import codes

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


if __name__ == "__main__":
    unittest.main()
