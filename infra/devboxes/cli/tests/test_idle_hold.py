"""The box's side of the hold: shared/nixos/modules/devbox-hold-state.sh,
which the idle check (idle-stop.nix) runs on the VM's devbox-hold-until
tag, and its agreement with the CLI's cli/hold.py. Needs bash; the NixOS VM
test covers the idle check around it."""

import os
import shutil
import subprocess
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from cli import hold  # noqa: E402

SCRIPT = Path(__file__).resolve().parents[2] / "shared" / "nixos" / "modules" / "devbox-hold-state.sh"
NOW = 1_800_000_000


def find_bash():
    bash = shutil.which("bash")
    # On Windows, System32's bash.exe is WSL, which cannot see this path.
    if bash and sys.platform == "win32" and "system32" in os.path.normcase(bash):
        return None
    return bash


BASH = find_bash()


@unittest.skipUnless(BASH, "needs bash")
class HoldStateScriptTest(unittest.TestCase):
    def state(self, value, now=NOW):
        result = subprocess.run([BASH, str(SCRIPT), value, str(now)], stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, check=True)
        return result.stdout.decode().strip()

    def test_forever(self):
        self.assertEqual(self.state("forever"), "forever")
        self.assertEqual(self.state(" forever\n"), "forever")

    def test_until_a_future_time(self):
        self.assertEqual(self.state(str(NOW + 3600)), "until %d" % (NOW + 3600))
        self.assertEqual(self.state("0%d" % (NOW + 1)), "until %d" % (NOW + 1))

    def test_an_expired_hold_is_no_hold(self):
        self.assertEqual(self.state(str(NOW)), "expired %d" % NOW)
        self.assertEqual(self.state(str(NOW - 1)), "expired %d" % (NOW - 1))
        self.assertEqual(self.state("0"), "expired 0")

    def test_no_tag(self):
        self.assertEqual(self.state(""), "none")
        self.assertEqual(self.state("   "), "none")

    def test_a_malformed_tag_is_no_hold(self):
        for bad in ["soon", "Forever", "forever!", "-5", "1e9", "12 34", "1234567890123", "$(id)", "0x10"]:
            self.assertEqual(self.state(bad), "malformed", bad)

    def test_the_cli_reads_tags_the_same_way(self):
        for value in ["forever", " forever ", str(NOW + 5), str(NOW), "", "soon", "-5", "1234567890123", "007"]:
            kind = hold.read(value, NOW)[0]
            self.assertEqual(self.state(value).split()[0], kind, value)


if __name__ == "__main__":
    unittest.main()
