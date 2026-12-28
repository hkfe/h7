"""The nightly test plan, .github/scripts/nightly_plan.py, on made-up
workspaces (no cargo, no network)."""

import datetime
import importlib.util
import io
import json
import tempfile
import textwrap
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "nightly_plan.py"

spec = importlib.util.spec_from_file_location("nightly_plan", SCRIPT)
nightly_plan = importlib.util.module_from_spec(spec)
spec.loader.exec_module(nightly_plan)

JAN_1 = datetime.date(2027, 1, 1)


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(textwrap.dedent(text), encoding="utf-8")


class Workspace:
    """A temp repo with a root Cargo.toml, crates and devtools/fuzz."""

    def __init__(self, crates, targets, cfgs=None):
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)
        cfgs = cfgs or {}
        members = ", ".join(f'"{d}"' for d in crates)
        write(self.root / "Cargo.toml", f"[workspace]\nmembers = [{members}]\n")
        for member, package in crates.items():
            text = f'[package]\nname = "{package}"\n'
            for cfg in cfgs.get(member, []):
                text += f"\n[target.'cfg({cfg})'.dependencies]\n{cfg} = \"1\"\n"
            write(self.root / member / "Cargo.toml", text)
        bins = "".join(f'\n[[bin]]\nname = "{t}"\npath = "fuzz_targets/{t}.rs"\n' for t in targets)
        write(self.root / "devtools" / "fuzz" / "Cargo.toml", '[package]\nname = "h7-fuzz"\n' + bins)

    def plan(self, date=JAN_1, **options):
        return nightly_plan.plan(self.root, date, **options)

    def close(self):
        self.dir.cleanup()


CRATES = {
    "server/kernel": "h7-kernel",
    "server/wire": "h7-wire",
    "server/store": "h7-store",
    "server/backends/claude": "h7-backend-claude",
    "server/backends/codex": "h7-backend-codex",
    "server/services/gen": "h7-services-gen",
    "server/services/gen/sample": "h7-services-gen-sample",
    "server/h7-core": "h7-core",
    "devtools/fake-claude": "fake-claude",
}
TARGETS = [f"t{i:02}" for i in range(14)]


class PlanTest(unittest.TestCase):
    def setUp(self):
        self.ws = Workspace(CRATES, TARGETS, {"server/backends/claude": ["h7_loom"], "server/wire": ["shuttle"]})
        self.addCleanup(self.ws.close)

    def test_six_fuzz_targets_a_night_and_every_target_within_three_nights(self):
        seen = set()
        for night in range(3):
            tonight = self.ws.plan(JAN_1 + datetime.timedelta(days=night))["fuzz"]
            self.assertEqual(len(tonight), 6)
            self.assertEqual(len(set(tonight)), 6)
            seen.update(tonight)
        self.assertEqual(seen, set(TARGETS))

    def test_the_rotation_moves_on_across_the_new_year(self):
        dec_31 = self.ws.plan(datetime.date(2026, 12, 31))["fuzz"]
        jan_1 = self.ws.plan(datetime.date(2027, 1, 1))["fuzz"]
        start = TARGETS.index(dec_31[0])
        self.assertEqual(TARGETS.index(jan_1[0]), (start + 6) % len(TARGETS))

    def test_the_same_date_gives_the_same_plan(self):
        day = datetime.date(2027, 3, 9)
        self.assertEqual(self.ws.plan(day), self.ws.plan(day))

    def test_fewer_targets_than_a_night_runs_them_all(self):
        ws = Workspace(CRATES, ["b", "a"])
        self.addCleanup(ws.close)
        self.assertEqual(ws.plan()["fuzz"], ["a", "b"])

    def test_sanitizer_and_mutants_take_only_06_crates_and_differ_on_a_night(self):
        packages = {"h7-kernel", "h7-wire", "h7-store", "h7-backend-claude", "h7-backend-codex", "h7-services-gen"}
        sanitized, mutated = set(), set()
        for night in range(len(packages)):
            p = self.ws.plan(JAN_1 + datetime.timedelta(days=night))
            self.assertNotEqual(p["sanitizer"], p["mutants"])
            sanitized.add(p["sanitizer"]["package"])
            mutated.add(p["mutants"]["package"])
        self.assertEqual(sanitized, packages)
        self.assertEqual(mutated, packages)

    def test_loom_and_shuttle_crates_come_from_their_cfg_dependencies(self):
        p = self.ws.plan()
        self.assertEqual(p["loom"], [{"dir": "server/backends/claude", "package": "h7-backend-claude"}])
        self.assertEqual(p["shuttle"], [{"dir": "server/wire", "package": "h7-wire"}])

    def test_overrides_replace_their_part_of_the_plan(self):
        p = self.ws.plan(fuzz="t03, t09", sanitizer="h7-store", mutants="server/kernel", loom="h7-backend-claude")
        self.assertEqual(p["fuzz"], ["t03", "t09"])
        self.assertEqual(p["sanitizer"]["package"], "h7-store")
        self.assertEqual(p["mutants"]["package"], "h7-kernel")
        self.assertEqual(p["loom"][0]["package"], "h7-backend-claude")

    def test_an_override_that_names_nothing_real_is_an_error(self):
        cases = [
            {"fuzz": "nope"},
            {"sanitizer": "h7-core"},
            {"mutants": "h7-services-gen-sample"},
            {"shuttle": "h7-store"},
            {"suites": "deep,bogus"},
        ]
        for options in cases:
            with self.subTest(options), self.assertRaises(nightly_plan.PlanError):
                self.ws.plan(**options)

    def test_suites_always_include_ignores_in_a_fixed_order(self):
        self.assertEqual(self.ws.plan()["suites"], ["ignores", "deep", "fuzz"])
        self.assertEqual(self.ws.plan(suites="fuzz")["suites"], ["ignores", "fuzz"])
        self.assertEqual(self.ws.plan(suites="fuzz,deep")["suites"], ["ignores", "deep", "fuzz"])

    def test_smoke_runs_one_deep_shard_and_one_fuzz_target(self):
        smoke = self.ws.plan(smoke=True)
        full = self.ws.plan()
        self.assertEqual(smoke["deep"], [1])
        self.assertEqual(smoke["deep_shards"], full["deep_shards"])
        self.assertEqual(smoke["fuzz"], full["fuzz"][:1])

    def test_smoke_cuts_fuzzing_to_two_minutes(self):
        self.assertEqual(self.ws.plan()["fuzz_seconds"], 900)
        self.assertEqual(self.ws.plan(smoke=True)["fuzz_seconds"], 120)

    def test_the_command_prints_the_plan_or_fails_with_status_2(self):
        out = io.StringIO()
        with redirect_stdout(out):
            code = nightly_plan.main(["--root", str(self.ws.root), "--date", "2027-01-01", "--smoke"])
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out.getvalue()), self.ws.plan(smoke=True))
        with redirect_stderr(io.StringIO()):
            self.assertEqual(nightly_plan.main(["--root", str(self.ws.root), "--fuzz", "nope"]), 2)


if __name__ == "__main__":
    unittest.main()
