import io
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

import watch

TABLE = """# Fixtures

| File | Recorded with | What it shows |
|---|---|---|
| `a.jsonl` | 2.1.337, iteration 01 | a reply about 9.9.9 |
| `b.jsonl` | 2.1.346, iteration 02 | more |
| `c.jsonl` | iteration 01, shortened | no version |

| File | What it shows |
|---|---|
| `d.jsonl` | built by hand, 3.0.0 is not a recording |
"""


class WatchTest(unittest.TestCase):
    def run_main(self, *args):
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            code = watch.main(list(args))
        return code, out.getvalue(), err.getvalue()

    def test_newest_comes_from_the_recorded_column_only(self):
        self.assertEqual(watch.newest_recorded(TABLE), (2, 1, 346))

    def test_versions_compare_as_numbers(self):
        self.assertGreater(watch.version("2.1.1000"), watch.version("2.1.346"))
        self.assertGreater(watch.version("10.0.0"), watch.version("9.99.99"))
        self.assertIsNone(watch.version("2.1"))
        self.assertIsNone(watch.version("2.1.3-beta"))

    def test_main_says_whether_to_run_the_drift_check(self):
        with tempfile.TemporaryDirectory() as temp:
            readme = Path(temp) / "README.md"
            readme.write_text(TABLE, encoding="utf-8")
            self.assertEqual(self.run_main("2.1.347", str(readme))[:2], (0, "2.1.346\n"))
            self.assertEqual(self.run_main("2.1.346", str(readme))[0], 1)
            self.assertEqual(self.run_main("2.1.300", str(readme))[0], 1)
            self.assertEqual(self.run_main("nonsense", str(readme))[0], 2)
            readme.write_text("no table\n", encoding="utf-8")
            self.assertEqual(self.run_main("2.1.347", str(readme))[0], 2)

    def test_the_repo_s_fixtures_have_a_recorded_version(self):
        self.assertIsNotNone(watch.newest_recorded(watch.README.read_text(encoding="utf-8")))


if __name__ == "__main__":
    unittest.main()
