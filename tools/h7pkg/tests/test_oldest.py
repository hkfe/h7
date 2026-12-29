"""The plugin handler on the oldest Python it supports (3.9). CI runs this
file on the oldest Python of its matrix as well; the rest of the handler's
tests need 3.11 (they load devtools/scripts/registry.py). There, without tomllib,
config.toml goes through the fallback reader."""

from __future__ import annotations

import io
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

from h7pkg import cli, core

CONFIG = r"""# mine
model = 'opus'

[plugins] # where plugins come from
registry = 'C:\my-registry'   # a literal string: backslashes as they are
registry_ref = "main"
disabled = ['saver']

[plugins.allowed]
old = ["model"]

[working]
registry = "not this one"
"""


class OldestPythonTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.home = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def test_the_config_is_read(self):
        (self.home / "config.toml").write_text(CONFIG, encoding="utf-8")
        config = core.read_config(self.home)
        self.assertEqual((config.get("registry"), config.get("registry_ref")), ("C:\\my-registry", "main"))
        self.assertEqual(core.Registry.locate(self.home, None, None, {}).base, "C:\\my-registry")

    def test_the_fallback_reader_alone(self):
        found = core.simple_plugins_table(CONFIG)
        self.assertEqual(found, {"registry": "C:\\my-registry", "registry_ref": "main"})

    def test_list_runs_on_an_empty_home(self):
        out = io.StringIO()
        with redirect_stdout(out):
            code, _ = cli.run(["list"], {"H7_HOME": str(self.home)})
        self.assertEqual(code, 0)


if __name__ == "__main__":
    unittest.main()
