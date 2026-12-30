"""The revocation feed, devtools/registry/revoke.py: the source list round
trips into the feed, seq grows, expires is set, the signature verifies
with the published key, and a bad entry stops the run. Temp trees only."""

import contextlib
import datetime
import importlib.util
import io
import json
import shutil
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = ROOT / "devtools" / "registry"
sys.path.insert(0, str(HERE))


def load(name):
    spec = importlib.util.spec_from_file_location(name, HERE / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


revoke = load("revoke")
sp = revoke.sp

CI_SEED = bytes([2]) * 32
OTHER_SEED = bytes([3]) * 32
NOW = datetime.datetime(2026, 12, 30, 6, 17, tzinfo=datetime.timezone.utc)

ENTRY = """\
[[revoked]]
name = "notes"
versions = ">=1.0.0, <1.2.3"
floor = "1.2.3"
reason = "sends note text to a third-party host"
action = "disable"
since = 2026-12-30
"""


def keys_toml(seed=CI_SEED, index=True) -> str:
    return (
        "[[key]]\n"
        'id = "ci-test"\n'
        f'public = "{sp.public_key(seed).hex()}"\n'
        'tiers = ["community", "verified"]\n' + ("index = true\n" if index else "")
    )


class Feed:
    """A temp source list and keys, and each run's output folder."""

    def __init__(self, test: unittest.TestCase, source: str = ENTRY, index: bool = True):
        self.dir = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.dir, True)
        self.source = self.dir / "revoked.toml"
        self.source.write_text(source, encoding="utf-8")
        self.keys_path = self.dir / "keys.toml"
        self.keys_path.write_text(keys_toml(index=index), encoding="utf-8")
        self.runs = 0

    def keys(self):
        return sp.read_keys(self.keys_path)

    def publish(self, previous=None, now=NOW, seed=CI_SEED):
        self.runs += 1
        out = self.dir / f"out{self.runs}"
        result = revoke.publish(
            source=self.source, previous=previous, keys=self.keys(), key_id="ci-test",
            seed=seed, out=out, now=now,
        )
        return out, result


def feed_of(out: Path) -> dict:
    return json.loads((out / "revoked.json").read_text(encoding="utf-8"))


class SourceTest(unittest.TestCase):
    def read(self, text: str):
        path = Path(tempfile.mkdtemp()) / "revoked.toml"
        self.addCleanup(shutil.rmtree, path.parent, True)
        path.write_text(textwrap.dedent(text), encoding="utf-8")
        return revoke.read_source(path)

    def test_a_range_and_floor_round_trip(self):
        f = Feed(self)
        out, _ = f.publish()
        self.assertEqual(
            feed_of(out)["entries"],
            [
                {
                    "name": "notes",
                    "versions": ">=1.0.0, <1.2.3",
                    "floor": "1.2.3",
                    "reason": "sends note text to a third-party host",
                    "action": "disable",
                    "since": "2026-12-30",
                }
            ],
        )

    def test_floor_is_optional_and_warn_is_an_action(self):
        (e,) = self.read('[[revoked]]\nname = "git"\nversions = "=0.3.1"\nreason = "slow"\naction = "warn"\nsince = 2026-12-01\n')
        self.assertNotIn("floor", e)
        self.assertEqual(e["action"], "warn")

    def test_an_empty_list_is_an_empty_feed(self):
        self.assertEqual(self.read("# nothing revoked\n"), [])
        f = Feed(self, source="")
        out, _ = f.publish()
        self.assertEqual(feed_of(out)["entries"], [])

    def test_the_checked_in_list_reads(self):
        revoke.read_source(ROOT / "plugins" / "revoked.toml")

    def test_an_invalid_entry_fails(self):
        bad = {
            "unknown key": ENTRY + 'extra = "x"\n',
            "no reason": ENTRY.replace('reason = "sends note text to a third-party host"\n', ""),
            "not a plugin name": ENTRY.replace('"notes"', '"Notes!"'),
            "not a semver range": ENTRY.replace('">=1.0.0, <1.2.3"', '"one"'),
            "is not a version": ENTRY.replace('"1.2.3"', '"soon"'),
            "is in the revoked range": ENTRY.replace('floor = "1.2.3"', 'floor = "1.1.0"'),
            "is not one of": ENTRY.replace('"disable"', '"delete"'),
            "not a TOML date": ENTRY.replace("2026-12-30", '"2026-12-30"'),
            "one line": ENTRY.replace('"sends note text to a third-party host"', '"  "'),
            "listed twice": ENTRY + "\n" + ENTRY,
        }
        for want, text in bad.items():
            with self.subTest(want):
                with self.assertRaisesRegex(revoke.RevokeError, want):
                    self.read(text)
        with self.assertRaisesRegex(revoke.RevokeError, "not a TOML date"):
            self.read(ENTRY.replace("since = 2026-12-30", "since = 2026-12-30T00:00:00Z"))

    def test_an_invalid_entry_fails_the_job(self):
        f = Feed(self, source=ENTRY.replace('"disable"', '"delete"'))
        err = io.StringIO()
        with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
            code = revoke.main(["check", str(f.source)])
        self.assertEqual(code, 1)
        self.assertIn("action 'delete'", err.getvalue())
        key = f.dir / "ci.key"
        key.write_text(CI_SEED.hex(), encoding="utf-8")
        args = ["publish", "--source", str(f.source), "--keys", str(f.keys_path), "--key-id", "ci-test"]
        with contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()):
            code = revoke.main(args + ["--key-file", str(key), "--out", str(f.dir / "out")])
        self.assertEqual(code, 1)
        self.assertFalse((f.dir / "out" / "revoked.json").exists())


class PublishTest(unittest.TestCase):
    def test_expires_is_7_days_after_publishing(self):
        out, _ = Feed(self).publish()
        feed = feed_of(out)
        self.assertEqual(feed["format"], 1)
        self.assertEqual(feed["published"], "2026-12-30T06:17:00Z")
        self.assertEqual(feed["expires"], "2027-01-06T06:17:00Z")

    def test_the_signature_verifies_with_the_published_public_key(self):
        f = Feed(self)
        out, _ = f.publish()
        data, sig = (out / "revoked.json").read_bytes(), (out / "revoked.json.sig").read_bytes()
        self.assertEqual(json.loads(sig)["key"], "ci-test")
        self.assertIsNone(sp.feed_problem(f.keys(), data, sig))
        detached = json.loads(sig)
        public = f.keys()["ci-test"].public
        self.assertTrue(sp.verify(public, sp.FEED_CONTEXT + data, bytes.fromhex(detached["signature"])))
        # Not an index signature: the contexts differ.
        self.assertFalse(sp.verify(public, sp.INDEX_CONTEXT + data, bytes.fromhex(detached["signature"])))
        tampered = data.replace(b"disable", b"warn")
        self.assertIn("the signature does not match", sp.feed_problem(f.keys(), tampered, sig))

    def test_seq_grows_on_each_publish(self):
        f = Feed(self)
        first, _ = f.publish()
        seq = feed_of(first)["seq"]
        self.assertEqual(seq, int(NOW.timestamp()))
        f.source.write_text(ENTRY.replace("disable", "warn"), encoding="utf-8")
        second, result = f.publish(previous=first, now=NOW + datetime.timedelta(hours=1))
        self.assertTrue(result["new"])
        self.assertEqual(feed_of(second)["seq"], seq + 1)
        f.source.write_text(ENTRY, encoding="utf-8")
        third, _ = f.publish(previous=second, now=NOW + datetime.timedelta(hours=2))
        self.assertEqual(feed_of(third)["seq"], seq + 2)

    def test_an_unchanged_feed_is_kept_then_republished_after_2_days(self):
        f = Feed(self)
        first, _ = f.publish()
        kept, result = f.publish(previous=first, now=NOW + datetime.timedelta(days=1, hours=23))
        self.assertFalse(result["new"])
        for name in ("revoked.json", "revoked.json.sig"):
            self.assertEqual((kept / name).read_bytes(), (first / name).read_bytes())
        again, result = f.publish(previous=kept, now=NOW + datetime.timedelta(days=2))
        self.assertTrue(result["new"])
        feed = feed_of(again)
        self.assertEqual(feed["seq"], feed_of(first)["seq"] + 1)
        self.assertEqual(feed["expires"], "2027-01-08T06:17:00Z")

    def test_a_previous_feed_that_does_not_verify_stops_the_run(self):
        f = Feed(self)
        first, _ = f.publish()
        text = (first / "revoked.json").read_text(encoding="utf-8").replace("disable", "warn")
        (first / "revoked.json").write_text(text, encoding="utf-8", newline="\n")
        with self.assertRaisesRegex(revoke.RevokeError, "the published feed does not verify"):
            f.publish(previous=first)

    def test_a_key_that_may_not_sign_the_index_is_refused(self):
        f = Feed(self, index=False)
        with self.assertRaisesRegex(revoke.RevokeError, "may not sign the index"):
            f.publish()
        f = Feed(self)
        with self.assertRaisesRegex(sp.SignError, "is not this key"):
            f.publish(seed=OTHER_SEED)

    def test_verify_dir_checks_the_feed_beside_the_index(self):
        f = Feed(self)
        out, _ = f.publish()
        sig = (out / "revoked.json.sig").read_bytes()
        problem = sp.feed_problem(f.keys(), b"{}", sig)
        self.assertEqual(problem, "revoked.json: the signature does not match")
        # sign_plugin.py verify (the publish job's last check) names a
        # tampered feed beside the index.
        (out / "revoked.json").write_bytes(b"{}\n")
        (out / "marketplace.json").write_bytes(b"{}\n")
        (out / "marketplace.json.sig").write_bytes(b"")
        self.assertIn("revoked.json: the signature does not match", sp.verify_dir(out, f.keys()))


if __name__ == "__main__":
    unittest.main()
