"""devtools/plugins/sign_plugin.py: signing and publishing registry builds (spec 9.1, 14.1).

Round trips with test keys: the CI key signs community and verified builds
and the index, the offline release key counter-signs official ones, and
`verify` reads back what H7 checks (server/h7-server/src/pkg). A plugin
whose services the latest stable H7 cannot satisfy is held.

The shared fixture devtools/qa/fixtures/signed-index is what H7's Rust tests verify
(pkg::engine::tests). `python devtools/plugins/tests/test_sign_plugin.py regen` remakes it.
"""

from __future__ import annotations

import gzip
import hashlib
import io
import json
import os
import re
import shutil
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "devtools" / "plugins"))

import sign_plugin as sp  # noqa: E402

FIXTURE = ROOT / "devtools" / "qa" / "fixtures" / "signed-index"

# The same seeds as the Rust tests' test keys (pkg::engine::tests).
RELEASE_SEED = bytes([1]) * 32
CI_SEED = bytes([2]) * 32


def keys_toml(release=RELEASE_SEED, ci=CI_SEED, revoked_ci=False) -> str:
    return (
        "[[key]]\n"
        'id = "release-test"\n'
        f'public = "{sp.public_key(release).hex()}"\n'
        'tiers = ["official"]\n'
        "\n[[key]]\n"
        'id = "ci-test"\n'
        f'public = "{sp.public_key(ci).hex()}"\n'
        'tiers = ["community", "verified"]\n'
        "index = true\n" + ("revoked = true\n" if revoked_ci else "")
    )


def manifest(name: str, version: str, services: dict[str, str]) -> str:
    text = f'schema = 3\nname = "{name}"\nversion = "{version}"\ndescription = "The {name} plugin"\n'
    if services:
        text += "\n[services]\n" + "".join(f'{k} = "{v}"\n' for k, v in services.items())
    return text


def tarball(files: dict[str, str]) -> bytes:
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for path, text in sorted(files.items()):
            data = text.encode()
            info = tarfile.TarInfo(path)
            info.size, info.mode, info.mtime = len(data), 0o644, 0
            tar.addfile(info, io.BytesIO(data))
    return gzip.compress(raw.getvalue(), mtime=0)


def write_sources(folder: Path, build: bytes) -> None:
    """plugins/<name>/ as the build packs it."""
    shutil.rmtree(folder, ignore_errors=True)
    with tarfile.open(fileobj=io.BytesIO(gzip.decompress(build)), mode="r:") as tar:
        for m in tar.getmembers():
            (folder / m.name).parent.mkdir(parents=True, exist_ok=True)
            (folder / m.name).write_bytes(tar.extractfile(m).read())


def add_packed(packed: Path, name: str, version: str, services=None, h7="*", build=None):
    """What `h7-server plugin publish <dir> --dry-run --out packed/<name>`
    writes: a one-plugin unsigned index and its build. The plugin's folder
    goes to plugins/<name>/ beside packed/, as in the commit CI packs."""
    services = services or {}
    if build is None:
        build = tarball({"plugin.toml": manifest(name, version, services), "init.luau": "return {}\n"})
    sha = hashlib.sha256(build).hexdigest()
    write_sources(packed.parent / "plugins" / name, build)
    folder = packed / name
    (folder / "builds").mkdir(parents=True, exist_ok=True)
    (folder / "builds" / f"{sha}.tar.gz").write_bytes(build)
    entry = {
        "format": 3,
        "plugins": {
            name: {
                "description": f"The {name} plugin",
                "categories": ["test"],
                "versions": {
                    version: {
                        "tier": "community",
                        "sha256": sha,
                        "key": "",
                        "signature": "",
                        "h7": h7,
                        "dependencies": {},
                    }
                },
            }
        },
    }
    (folder / "marketplace.json").write_text(json.dumps(entry, indent=2) + "\n", encoding="utf-8", newline="\n")
    return sha


def apis(folder: Path, versions: dict[str, str]) -> Path:
    for key, version in versions.items():
        (folder / key).mkdir(parents=True, exist_ok=True)
        (folder / key / "service.toml").write_text(
            f'name = "{key.upper()}"\nkey = "{key}"\nversion = "{version}"\n', encoding="utf-8", newline="\n"
        )
    return folder


def schema(folder: Path, versions: dict[str, str]) -> Path:
    """A 0.6 server/services/schema/: one file per service, as the 0.6 tree has."""
    folder.mkdir(parents=True, exist_ok=True)
    for key, version in versions.items():
        (folder / f"{key}.toml").write_text(
            f'[service]\nname = "{key.title()}"\nkey = "{key}"\nversion = "{version}"\n',
            encoding="utf-8",
            newline="\n",
        )
    # A file with only shared errors declares no service.
    (folder / "errors.toml").write_text('[errors.x]\ndoc = "x"\n', encoding="utf-8", newline="\n")
    return folder


class Ed25519Test(unittest.TestCase):
    # RFC 8032 section 7.1, tests 1 and 2.
    VECTORS = [
        (
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            "",
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        ),
        (
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            "72",
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        ),
    ]

    def test_rfc_8032_vectors(self):
        for seed, public, message, signature in self.VECTORS:
            seed, message = bytes.fromhex(seed), bytes.fromhex(message)
            self.assertEqual(sp.public_key(seed).hex(), public)
            self.assertEqual(sp.sign(seed, message).hex(), signature)
            self.assertTrue(sp.verify(bytes.fromhex(public), message, bytes.fromhex(signature)))

    def test_a_changed_message_or_signature_does_not_verify(self):
        public = sp.public_key(CI_SEED)
        signature = sp.sign(CI_SEED, b"h7")
        self.assertTrue(sp.verify(public, b"h7", signature))
        self.assertFalse(sp.verify(public, b"h8", signature))
        bad = bytes([signature[0] ^ 1]) + signature[1:]
        self.assertFalse(sp.verify(public, b"h7", bad))
        self.assertFalse(sp.verify(public, b"h7", signature[:63]))
        self.assertFalse(sp.verify(sp.public_key(RELEASE_SEED), b"h7", signature))

    def test_the_build_message_is_the_one_h7_checks(self):
        # server/h7-server/src/pkg/engine.rs build_message.
        self.assertEqual(
            sp.build_message("git", "1.2.0", "official", "ab" * 32),
            b"h7-build\ngit\n1.2.0\nofficial\n" + b"ab" * 32 + b"\n",
        )


class Registry:
    """A temporary registry: packed builds, registry.toml, signatures.toml,
    keys.toml, and the stable and next H7's apis/."""

    def __init__(self, test: unittest.TestCase):
        self.dir = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.dir, True)
        self.packed = self.dir / "packed"
        self.packed.mkdir()
        self.plugins = self.dir / "plugins"
        self.registry = self.dir / "registry.toml"
        self.registry.write_text(
            '[plugins.hello]\ntier = "official"\n\n'
            '[plugins.notes]\ntier = "community"\n\n'
            '[plugins.boards]\ntier = "community"\nverified = true\n',
            encoding="utf-8",
        )
        self.signatures = self.dir / "signatures.toml"
        self.keys_path = self.dir / "keys.toml"
        self.keys_path.write_text(keys_toml(), encoding="utf-8", newline="\n")
        self.stable = apis(self.dir / "stable-apis", {"ui": "2.0.0", "net": "2.0.0", "tools": "2.0.0"})
        self.next = apis(self.dir / "next-apis", {"ui": "2.1.0", "net": "2.0.0", "tools": "2.0.0"})
        self.stable_schema: Path | None = None
        self.next_schema: Path | None = None
        self.released: list = []
        self.stable_version = "0.5.0"
        self.next_version = "0.6.0-pre.1"
        self.stable_keys = None
        self.runs = 0

    def keys(self):
        return sp.read_keys(self.keys_path)

    def publish(
        self, previous: Path | None = None, seed=CI_SEED, key_id="ci-test", built=None, scans=None, compat=None
    ) -> tuple[Path, dict]:
        self.runs += 1
        out = self.dir / f"out{self.runs}"
        report = sp.publish(
            packed=self.packed,
            sources=self.plugins,
            registry=self.registry,
            signatures=self.signatures,
            previous=previous,
            keys=self.keys(),
            key_id=key_id,
            seed=seed,
            stable=sp.Offer.read(self.stable_version, self.stable, self.stable_schema),
            next=sp.Offer.read(self.next_version, self.next, self.next_schema),
            released=self.released,
            stable_keys=self.stable_keys,
            out=out,
            built=built,
            scans=scans,
            compat=compat,
        )
        return out, report

    def countersign(self, pending: Path, builds: Path, seed=RELEASE_SEED):
        sp.countersign(
            pending=pending,
            builds=builds,
            seed=seed,
            key_id="release-test",
            keys=self.keys(),
            signatures=self.signatures,
        )


def index_of(out: Path) -> dict:
    return json.loads((out / "marketplace.json").read_text(encoding="utf-8"))


class PublishTest(unittest.TestCase):
    def test_round_trip_ci_signed_builds_and_the_index(self):
        r = Registry(self)
        notes = add_packed(r.packed, "notes", "1.0.0", {"ui": "^2.0"})
        boards = add_packed(r.packed, "boards", "0.3.0")
        out, report = r.publish()
        self.assertEqual(sp.verify_dir(out, r.keys()), [])
        index = index_of(out)
        build = index["plugins"]["notes"]["versions"]["1.0.0"]
        self.assertEqual((build["tier"], build["key"], build["sha256"]), ("community", "ci-test", notes))
        self.assertEqual(build["services"], {"ui": "^2.0"})
        self.assertEqual(index["plugins"]["boards"]["versions"]["0.3.0"]["tier"], "verified")
        self.assertTrue((out / "builds" / f"{boards}.tar.gz").is_file())
        self.assertEqual(sorted(report["published"]), ["boards 0.3.0", "notes 1.0.0"])
        sig = json.loads((out / "marketplace.json.sig").read_text(encoding="utf-8"))
        self.assertEqual(sig["key"], "ci-test")

    def test_the_index_is_also_published_under_its_old_name(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        for suffix in ("", ".sig"):
            self.assertEqual((out / f"index.json{suffix}").read_bytes(), (out / f"marketplace.json{suffix}").read_bytes())
        (out / "index.json").write_text("{}\n", encoding="utf-8")
        self.assertIn("index.json or its signature is not the same as marketplace.json's", sp.verify_dir(out, r.keys()))

    def test_a_feed_signature_without_the_feed_is_reported(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        (out / "revoked.json.sig").write_text("{}\n", encoding="utf-8")
        self.assertIn("revoked.json.sig is there without revoked.json", sp.verify_dir(out, r.keys()))

    def test_a_previous_index_with_only_the_old_name_is_read(self):
        r = Registry(self)
        first = add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        for suffix in ("", ".sig"):
            (out / f"marketplace.json{suffix}").unlink()
        shutil.rmtree(r.packed / "notes")
        add_packed(r.packed, "notes", "1.1.0")
        out, report = r.publish(previous=out)
        self.assertEqual(sorted(index_of(out)["plugins"]["notes"]["versions"]), ["1.0.0", "1.1.0"])
        self.assertTrue((out / "builds" / f"{first}.tar.gz").is_file())
        self.assertEqual(report["published"], ["notes 1.1.0"])

    def test_a_tampered_build_or_index_fails_verify(self):
        r = Registry(self)
        sha = add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        (out / "builds" / f"{sha}.tar.gz").write_bytes(b"other")
        self.assertIn("notes 1.0.0: the build does not match its hash", sp.verify_dir(out, r.keys()))
        out, _ = r.publish()
        text = (out / "marketplace.json").read_text(encoding="utf-8").replace("The notes", "A notes")
        (out / "marketplace.json").write_text(text, encoding="utf-8", newline="\n")
        self.assertIn("marketplace.json: the signature does not match", sp.verify_dir(out, r.keys()))

    def test_an_official_build_waits_for_its_counter_signature(self):
        r = Registry(self)
        sha = add_packed(r.packed, "hello", "1.0.0")
        out, report = r.publish()
        self.assertNotIn("hello", index_of(out)["plugins"])
        self.assertEqual(index_of(out)["held"]["hello"], {"version": "1.0.0", "waits_for": "counter-signing"})
        pending = json.loads((out / "pending.json").read_text(encoding="utf-8"))
        self.assertEqual(pending, [{"name": "hello", "version": "1.0.0", "tier": "official", "sha256": sha}])
        self.assertEqual(report["held"], ["hello 1.0.0: waits for counter-signing"])
        # The maintainer packs the same build and counter-signs it offline.
        r.countersign(out / "pending.json", r.packed / "hello" / "builds")
        self.assertIn(sha, r.signatures.read_text(encoding="utf-8"))
        out, report = r.publish(previous=out)
        build = index_of(out)["plugins"]["hello"]["versions"]["1.0.0"]
        self.assertEqual((build["tier"], build["key"]), ("official", "release-test"))
        self.assertNotIn("held", index_of(out))
        self.assertEqual(json.loads((out / "pending.json").read_text(encoding="utf-8")), [])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_countersign_refuses_a_build_it_cannot_match(self):
        r = Registry(self)
        add_packed(r.packed, "hello", "1.0.0")
        out, _ = r.publish()
        other = r.dir / "mine"
        other.mkdir()
        with self.assertRaisesRegex(sp.SignError, "hello 1.0.0: no build .* in"):
            r.countersign(out / "pending.json", other)
        sha = json.loads((out / "pending.json").read_text(encoding="utf-8"))[0]["sha256"]
        (other / f"{sha}.tar.gz").write_bytes(b"not it")
        with self.assertRaisesRegex(sp.SignError, "does not match"):
            r.countersign(out / "pending.json", other)
        with self.assertRaisesRegex(sp.SignError, "may not sign official"):
            sp.countersign(
                pending=out / "pending.json",
                builds=r.packed / "hello" / "builds",
                seed=CI_SEED,
                key_id="ci-test",
                keys=r.keys(),
                signatures=r.signatures,
            )

    def test_a_bad_counter_signature_holds_the_build_and_the_run_goes_on(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        sha = add_packed(r.packed, "hello", "1.0.0")
        r.signatures.write_text(
            f'[[build]]\nname = "hello"\nversion = "1.0.0"\nsha256 = "{sha}"\n'
            f'key = "release-test"\nsignature = "{"00" * 64}"\n',
            encoding="utf-8",
        )
        with r.registry.open("a", encoding="utf-8") as f:
            f.write('\n[plugins.notes.yanked]\n"1.0.0" = "breaks the chat list"\n')
        out, report = r.publish(previous=out)
        self.assertEqual(report["held"], [
            "hello 1.0.0: waits for counter-signing (its counter-signature with key release-test"
            " does not verify: counter-sign it again)"
        ])
        index = index_of(out)
        self.assertNotIn("hello", index["plugins"])
        self.assertEqual(index["held"]["hello"], {"version": "1.0.0", "waits_for": "counter-signing"})
        self.assertEqual(index["plugins"]["notes"]["yanked"], ["1.0.0"])
        self.assertEqual(
            json.loads((out / "pending.json").read_text(encoding="utf-8")),
            [{"name": "hello", "version": "1.0.0", "tier": "official", "sha256": sha}],
        )
        self.assertEqual(sp.verify_dir(out, r.keys()), [])
        # Counter-signing again replaces the bad record.
        r.countersign(out / "pending.json", r.packed / "hello" / "builds")
        out, report = r.publish(previous=out)
        self.assertEqual(report["published"], ["hello 1.0.0"])

    def test_a_bad_counter_signature_on_a_build_held_for_h7_is_reported_now(self):
        # Not first on release day, where it would stop every plugin.
        r = Registry(self)
        sha = add_packed(r.packed, "hello", "1.1.0", {"ui": "^2.1"})
        add_packed(r.packed, "notes", "1.0.0")
        r.keys_path.write_text(
            keys_toml() + '\n[[key]]\nid = "release-old"\n'
            f'public = "{sp.public_key(bytes([7]) * 32).hex()}"\ntiers = ["official"]\nrevoked = true\n',
            encoding="utf-8", newline="\n",
        )
        pending_entry = [{"name": "hello", "version": "1.1.0", "tier": "official", "sha256": sha}]
        record = f'[[build]]\nname = "hello"\nversion = "1.1.0"\nsha256 = "{sha}"\n'
        for key, signature in (
            ("release-test", "00" * 64),  # a typo
            ("release-old", sp.sign(bytes([7]) * 32, sp.build_message("hello", "1.1.0", "official", sha)).hex()),
            ("ci-test", sp.sign(CI_SEED, sp.build_message("hello", "1.1.0", "official", sha)).hex()),
        ):
            r.signatures.write_text(record + f'key = "{key}"\nsignature = "{signature}"\n', encoding="utf-8")
            out, report = r.publish()
            self.assertEqual(report["published"], ["notes 1.0.0"])
            self.assertEqual(report["held"], [
                f"hello 1.1.0: waits for H7 0.6 (ui ^2.1) and for counter-signing (its counter-signature"
                f" with key {key} does not verify: counter-sign it again)"
            ])
            self.assertEqual(json.loads((out / "pending.json").read_text(encoding="utf-8")), pending_entry)
        # Counter-signed again, it is released with H7 0.6.
        r.countersign(out / "pending.json", r.packed / "hello" / "builds")
        r.stable = r.next
        out, report = r.publish(previous=out)
        self.assertEqual(report["published"], ["hello 1.1.0"])

    def test_a_plugin_needing_an_unreleased_service_version_is_held(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.1.0", {"ui": "^2.1"})
        add_packed(r.packed, "boards", "1.0.0", {"ui": "^2.0", "clipboard": "^2.0"})
        out, report = r.publish()
        index = index_of(out)
        self.assertNotIn("notes", index["plugins"])
        self.assertEqual(
            index["held"]["notes"],
            {"version": "1.1.0", "waits_for": "H7 0.6", "services": {"ui": "^2.1"}},
        )
        # No H7, released or not, offers clipboard.
        self.assertEqual(
            index["held"]["boards"],
            {"version": "1.0.0", "waits_for": "a later H7", "services": {"clipboard": "^2.0"}},
        )
        self.assertIn("notes 1.1.0: waits for H7 0.6 (ui ^2.1)", report["held"])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])
        # Once 0.6 is the latest stable H7, it is published.
        r.stable = r.next
        out, _ = r.publish(previous=out)
        self.assertIn("1.1.0", index_of(out)["plugins"]["notes"]["versions"])

    def test_a_06_h7_offers_its_schema_services_and_the_local_tables(self):
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder, True)
        old = apis(folder / "apis", {"storage": "2.0.0", "sessions": "2.0.0"})
        offer = sp.Offer.read("0.6.0", old, schema(folder / "schema", {"storage": "1.0.0", "notify": "1.0.0"}))
        # The 0.5 apis/ of the same tree is not what a 0.6 host checks.
        self.assertEqual(offer.missing({"storage": "^1.0", "notify": "^1.0"}), {})
        self.assertEqual(offer.missing({"storage": "^2.0", "sessions": "^2.0"}),
                         {"storage": "^2.0", "sessions": "^2.0"})
        # ui, input and tasks are local tables: any version is accepted.
        self.assertEqual(offer.missing({"ui": "^2.0", "input": "^2.0", "tasks": "^2.0"}), {})
        # A folder with no schema falls back to apis/.
        self.assertEqual(sp.Offer.read("0.5.0", old, folder / "none").missing({"storage": "^2.0"}), {})

    def test_a_build_for_06_services_waits_for_06_and_never_reaches_a_05_h7(self):
        r = Registry(self)
        r.stable = apis(r.dir / "stable-05", {"storage": "2.0.0", "notify": "2.0.0"})
        r.next_schema = schema(r.dir / "next-schema", {"storage": "1.0.0", "notify": "1.0.0"})
        add_packed(r.packed, "notes", "0.6.0", {"notify": "^1.0", "storage": "^1.0"})
        out, report = r.publish()
        self.assertEqual(
            index_of(out)["held"]["notes"],
            {"version": "0.6.0", "waits_for": "H7 0.6", "services": {"notify": "^1.0", "storage": "^1.0"}},
        )
        self.assertIn("notes 0.6.0: waits for H7 0.6 (notify ^1.0, storage ^1.0)", report["held"])
        # Once 0.6 is the latest stable H7, it is published for 0.6 and later.
        r.stable_version = "0.6.0"
        r.stable_schema = r.next_schema
        r.released = [sp.Offer.read("0.5.0", r.stable), sp.Offer.read("0.6.0", None, r.next_schema)]
        out, _ = r.publish(previous=out)
        self.assertEqual(index_of(out)["plugins"]["notes"]["versions"]["0.6.0"]["h7"], ">=0.6.0")

    def test_released_reads_a_06_tags_schema(self):
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder, True)
        apis(folder / "0.5.0" / "apis", {"storage": "2.0.0"})
        apis(folder / "0.6.0" / "apis", {"storage": "2.0.0"})
        schema(folder / "0.6.0" / "schema", {"storage": "1.0.0"})
        (o5, o6) = sp.Offer.released(folder)
        self.assertEqual(o5.missing({"storage": "^2.0"}), {})
        self.assertEqual(o6.missing({"storage": "^1.0"}), {})
        self.assertEqual(o6.missing({"storage": "^2.0"}), {"storage": "^2.0"})

    def test_a_next_h7_not_bumped_yet_is_not_named(self):
        # Staging's Cargo.toml keeps the released version until Prepare
        # release: "H7 0.5" would name the H7 that is already out.
        r = Registry(self)
        r.next_version = r.stable_version
        add_packed(r.packed, "notes", "1.1.0", {"ui": "^2.1"})
        out, report = r.publish()
        self.assertEqual(index_of(out)["held"]["notes"]["waits_for"], "the next H7")
        self.assertEqual(report["held"], ["notes 1.1.0: waits for the next H7 (ui ^2.1)"])

    def test_an_official_build_held_for_h7_is_pending_counter_signing(self):
        # So it can be counter-signed before the release, and the run after
        # the release publishes it.
        r = Registry(self)
        sha = add_packed(r.packed, "hello", "1.1.0", {"ui": "^2.1"})
        out, report = r.publish()
        self.assertEqual(index_of(out)["held"]["hello"]["waits_for"], "H7 0.6")
        pending = json.loads((out / "pending.json").read_text(encoding="utf-8"))
        self.assertEqual(pending, [{"name": "hello", "version": "1.1.0", "tier": "official", "sha256": sha}])
        self.assertEqual(report["held"], ["hello 1.1.0: waits for H7 0.6 (ui ^2.1) and for counter-signing"])
        r.countersign(out / "pending.json", r.packed / "hello" / "builds")
        out, report = r.publish(previous=out)
        self.assertEqual(report["held"], ["hello 1.1.0: waits for H7 0.6 (ui ^2.1)"])
        self.assertEqual(json.loads((out / "pending.json").read_text(encoding="utf-8")), [])
        r.stable = r.next
        out, report = r.publish(previous=out)
        self.assertEqual(report["published"], ["hello 1.1.0"])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_previous_versions_are_kept_and_a_reused_version_is_refused(self):
        r = Registry(self)
        first = add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        shutil.rmtree(r.packed / "notes")
        add_packed(r.packed, "notes", "1.1.0")
        out, report = r.publish(previous=out)
        versions = index_of(out)["plugins"]["notes"]["versions"]
        self.assertEqual(sorted(versions), ["1.0.0", "1.1.0"])
        self.assertTrue((out / "builds" / f"{first}.tar.gz").is_file())
        self.assertEqual(report["published"], ["notes 1.1.0"])
        # Published again unchanged: nothing new.
        out, report = r.publish(previous=out)
        self.assertEqual(report["published"], [])
        shutil.rmtree(r.packed / "notes")
        add_packed(r.packed, "notes", "1.1.0", build=tarball({"plugin.toml": manifest("notes", "1.1.0", {})}))
        with self.assertRaisesRegex(sp.SignError, "notes 1.1.0 is already published with other contents"):
            r.publish(previous=out)

    def test_yanked_versions_come_from_registry_toml(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        with r.registry.open("a", encoding="utf-8") as f:
            f.write('\n[plugins.notes.yanked]\n"1.0.0" = "breaks the chat list"\n')
        out, _ = r.publish(previous=out)
        self.assertEqual(index_of(out)["plugins"]["notes"]["yanked"], ["1.0.0"])

    def test_incompatible_and_its_reason_come_from_registry_toml(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        self.assertNotIn("incompatible", index_of(out)["plugins"]["notes"])
        text = r.registry.read_text(encoding="utf-8")
        r.registry.write_text(
            text.replace(
                '[plugins.notes]\ntier = "community"\n',
                '[plugins.notes]\ntier = "community"\nincompatible = "0.6.0"\nreason = "uses the 0.5 sessions API"\n',
            ),
            encoding="utf-8",
        )
        out, _ = r.publish(previous=out)
        notes = index_of(out)["plugins"]["notes"]
        self.assertEqual((notes["incompatible"], notes["reason"]), ("0.6.0", "uses the 0.5 sessions API"))
        self.assertEqual(sp.verify_dir(out, r.keys()), [])
        # Dropping it from registry.toml drops it from the index.
        r.registry.write_text(text, encoding="utf-8")
        out, _ = r.publish(previous=out)
        self.assertNotIn("incompatible", index_of(out)["plugins"]["notes"])
        self.assertNotIn("reason", index_of(out)["plugins"]["notes"])

    def test_a_removed_or_deleted_entry_yanks_every_version(self):
        # build_index.py keeps only `removed` on a removed entry: its yanks
        # must not come back, and no published version may install again.
        for removed in ('[plugins.notes]\nremoved = "unmaintained"\n', ""):
            r = Registry(self)
            add_packed(r.packed, "notes", "1.0.0")
            out, _ = r.publish()
            shutil.rmtree(r.packed / "notes")
            add_packed(r.packed, "notes", "1.1.0")
            out, _ = r.publish(previous=out)
            with r.registry.open("a", encoding="utf-8") as f:
                f.write('\n[plugins.notes.yanked]\n"1.0.0" = "breaks the chat list"\n')
            out, _ = r.publish(previous=out)
            self.assertEqual(index_of(out)["plugins"]["notes"]["yanked"], ["1.0.0"])
            shutil.rmtree(r.packed / "notes")
            r.registry.write_text(
                '[plugins.hello]\ntier = "official"\n\n' + removed, encoding="utf-8"
            )
            out, _ = r.publish(previous=out)
            self.assertEqual(index_of(out)["plugins"]["notes"]["yanked"], ["1.0.0", "1.1.0"])
            self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_a_removed_plugin_whose_folder_is_kept_is_skipped_and_yanked(self):
        # The pack job packs every plugins/*/ folder: a removal that keeps
        # the folder must not stop the run before the yank pass.
        for removed in ('[plugins.notes]\nremoved = "unmaintained"\n', ""):
            r = Registry(self)
            add_packed(r.packed, "notes", "1.0.0")
            out, _ = r.publish()
            r.registry.write_text('[plugins.hello]\ntier = "official"\n\n' + removed, encoding="utf-8")
            out, report = r.publish(previous=out)
            self.assertEqual(index_of(out)["plugins"]["notes"]["yanked"], ["1.0.0"])
            why = "was removed from" if removed else "has no entry in"
            self.assertEqual(report["skipped"], [f"notes 1.0.0: notes {why} registry.toml; delete plugins/notes"])
            self.assertEqual(report["published"], [])
            self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_a_tampered_previous_index_stops_the_publish(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        (out / "marketplace.json").write_text(
            (out / "marketplace.json").read_text(encoding="utf-8").replace("ci-test", "ci-tist"), encoding="utf-8", newline="\n"
        )
        with self.assertRaisesRegex(sp.SignError, "the published index does not verify"):
            r.publish(previous=out)

    def test_a_key_h7_would_not_trust_is_refused_before_signing(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        with self.assertRaisesRegex(sp.SignError, "key ci-test in keys.toml is not this key"):
            r.publish(seed=bytes([9]) * 32)
        with self.assertRaisesRegex(sp.SignError, "key release-test may not sign the index"):
            r.publish(seed=RELEASE_SEED, key_id="release-test")
        r.keys_path.write_text(keys_toml(revoked_ci=True), encoding="utf-8", newline="\n")
        with self.assertRaisesRegex(sp.SignError, "key ci-test is not in keys.toml or is revoked"):
            r.publish()

    def test_the_ci_key_must_be_trusted_by_the_stable_h7(self):
        # Installed H7s trust only their embedded keys.toml.
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        r.stable_keys = sp.parse_keys(keys_toml(ci=bytes([9]) * 32))
        with self.assertRaisesRegex(sp.SignError, "ci-test is not in the stable H7's keys.toml"):
            r.publish()
        r.stable_keys = sp.parse_keys(keys_toml(revoked_ci=True))
        with self.assertRaisesRegex(sp.SignError, "ci-test is not in the stable H7's keys.toml"):
            r.publish()
        r.stable_keys = sp.parse_keys(keys_toml().replace("index = true\n", ""))
        with self.assertRaisesRegex(sp.SignError, "may not sign the index in the stable H7's keys.toml"):
            r.publish()
        r.stable_keys = sp.parse_keys(keys_toml().replace('["community", "verified"]', '["community"]'))
        with self.assertRaisesRegex(sp.SignError, "may not sign verified builds in the stable H7's keys.toml"):
            r.publish()
        r.stable_keys = sp.parse_keys(keys_toml())
        out, report = r.publish()
        self.assertEqual(report["published"], ["notes 1.0.0"])

    def test_a_counter_signature_needs_a_key_the_stable_h7_trusts(self):
        # A rotated release key on staging but in no released H7 yet.
        r = Registry(self)
        sha = add_packed(r.packed, "hello", "1.0.0")
        out, _ = r.publish()
        r.countersign(out / "pending.json", r.packed / "hello" / "builds")
        waits = {"version": "1.0.0", "waits_for": "an H7 that trusts key release-test"}
        for stable in (
            keys_toml(release=bytes([9]) * 32),
            keys_toml().replace('tiers = ["official"]', 'tiers = ["community"]'),
            keys_toml().replace('id = "release-test"', 'id = "release-old"'),
        ):
            r.stable_keys = sp.parse_keys(stable)
            out2, report = r.publish(previous=out)
            self.assertNotIn("hello", index_of(out2)["plugins"])
            self.assertEqual(index_of(out2)["held"]["hello"], waits)
            self.assertEqual(report["held"], ["hello 1.0.0: waits for an H7 that trusts key release-test"])
            self.assertEqual(json.loads((out2 / "pending.json").read_text(encoding="utf-8")), [])
        r.stable_keys = sp.parse_keys(keys_toml())
        out2, report = r.publish(previous=out)
        self.assertEqual(index_of(out2)["plugins"]["hello"]["versions"]["1.0.0"]["sha256"], sha)

    def test_a_plugin_missing_from_registry_toml_is_refused(self):
        r = Registry(self)
        add_packed(r.packed, "stray", "1.0.0")
        with self.assertRaisesRegex(sp.SignError, "stray has no entry in"):
            r.publish()
        with r.registry.open("a", encoding="utf-8") as f:
            f.write('\n[plugins.stray]\nremoved = "unmaintained"\n')
        with self.assertRaisesRegex(sp.SignError, "stray was removed from registry.toml and was never published"):
            r.publish()


class GrantsTest(unittest.TestCase):
    def test_a_published_build_lists_the_grants_of_its_plugin_toml(self):
        # H7 refuses to install a build the index lists no grants for
        # (pkg/engine.rs install_prompt).
        r = Registry(self)
        toml = manifest("notes", "1.0.0", {}) + (
            '\n[services]\nui = "^2.0"\n'
            'net = { version = "^2.0", hosts = ["api.github.com"], why = "reads your PRs" }\n'
            'tools = "^2.0"\n'
            '\n[tools.status]\nread_only = true\n\n[tools.post]\n'
        )
        add_packed(r.packed, "notes", "1.0.0", build=tarball({"plugin.toml": toml}))
        add_packed(r.packed, "boards", "0.3.0")
        out, _ = r.publish()
        plugins = index_of(out)["plugins"]
        self.assertEqual(
            plugins["notes"]["versions"]["1.0.0"]["grants"],
            {
                "services": {
                    "ui": {},
                    "net": {"params": {"hosts": ["api.github.com"]}, "why": "reads your PRs"},
                    "tools": {},
                },
                "tools": {"status": {"read_only": True}, "post": {"read_only": False}},
            },
        )
        self.assertEqual(plugins["boards"]["versions"]["0.3.0"]["grants"], {"services": {}, "tools": {}})

    def test_scopes_are_carried_and_bad_declarations_are_refused(self):
        r = Registry(self)
        toml = manifest("notes", "1.0.0", {}) + '\n[services]\nui = { version = "^2.0", scopes = ["drive"] }\n'
        add_packed(r.packed, "notes", "1.0.0", build=tarball({"plugin.toml": toml}))
        out, _ = r.publish()
        grants = index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]["grants"]
        self.assertEqual(grants["services"], {"ui": {"scopes": ["drive"]}})
        for extra, error in [
            ('\n[services]\nnet = { version = "^2.0", hosts = "a.dev" }\n', "service net hosts is not a list"),
            ('\n[tools.status]\n', "declares \\[tools\\] but not the tools service"),
            ('\n[services]\ntools = "^2.0"\n\n[tools.status]\nread_only = "yes"\n', "read_only is not true"),
        ]:
            shutil.rmtree(r.packed / "notes")
            build = tarball({"plugin.toml": manifest("notes", "1.0.1", {}) + extra})
            add_packed(r.packed, "notes", "1.0.1", build=build)
            with self.assertRaisesRegex(sp.SignError, error):
                r.publish()

    def test_secrets_lists_its_secret_settings(self):
        # The install prompt shows Secrets as basic when the list is empty
        # (pkg/prompt.rs line_of).
        r = Registry(self)
        r.stable = apis(r.dir / "stable-secrets", {"secrets": "2.0.0"})
        toml = manifest("notes", "1.0.0", {"secrets": "^2.0"}) + (
            '\n[settings.token]\ntype = "string"\nsecret = true\nhosts = ["api.example.com"]\n'
            '\n[settings.greeting]\ntype = "string"\n'
        )
        add_packed(r.packed, "notes", "1.0.0", build=tarball({"plugin.toml": toml}))
        add_packed(r.packed, "boards", "0.3.0", {"secrets": "^2.0"})
        out, _ = r.publish()
        plugins = index_of(out)["plugins"]
        self.assertEqual(
            plugins["notes"]["versions"]["1.0.0"]["grants"]["services"],
            {"secrets": {"params": {"settings": ["token"]}}},
        )
        self.assertEqual(
            plugins["boards"]["versions"]["0.3.0"]["grants"]["services"],
            {"secrets": {"params": {"settings": []}}},
        )

    def test_packed_grants_must_match_the_build(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        path = r.packed / "notes" / "marketplace.json"
        entry = json.loads(path.read_text(encoding="utf-8"))
        entry["plugins"]["notes"]["versions"]["1.0.0"]["grants"] = {"services": {"model": {}}, "tools": {}}
        path.write_text(json.dumps(entry), encoding="utf-8")
        with self.assertRaisesRegex(sp.SignError, "grants differ from its plugin.toml"):
            r.publish()

    def test_a_kept_build_without_grants_gets_them(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0", {"ui": "^2.0"})
        out, _ = r.publish()
        # An index published before builds carried grants.
        index = index_of(out)
        del index["plugins"]["notes"]["versions"]["1.0.0"]["grants"]
        text = (json.dumps(index, indent=2) + "\n").encode()
        (out / "marketplace.json").write_bytes(text)
        sig = {"key": "ci-test", "signature": sp.sign(CI_SEED, sp.INDEX_CONTEXT + text).hex()}
        (out / "marketplace.json.sig").write_text(json.dumps(sig), encoding="utf-8")
        out, _ = r.publish(previous=out)
        grants = index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]["grants"]
        self.assertEqual(grants, {"services": {"ui": {}}, "tools": {}})


class H7RangeTest(unittest.TestCase):
    def test_a_build_with_services_needs_at_least_the_stable_h7(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0", {"ui": "^2.0"})
        add_packed(r.packed, "boards", "0.3.0")
        out, _ = r.publish()
        plugins = index_of(out)["plugins"]
        self.assertEqual(plugins["notes"]["versions"]["1.0.0"]["h7"], ">=0.5.0")
        # No services: the manifest's range stands.
        self.assertEqual(plugins["boards"]["versions"]["0.3.0"]["h7"], "*")

    def test_a_registry_h7_range_narrows_every_build_published_ones_too(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0", {"ui": "^2.0"})
        add_packed(r.packed, "boards", "0.3.0")
        out, _ = r.publish()
        # Built on H7 0.5's services: the registry marks both for H7 0.5.
        before = r.registry.read_text(encoding="utf-8")
        r.registry.write_text(
            before.replace('tier = "community"\n', 'tier = "community"\nh7 = "<0.6.0"\n'), encoding="utf-8"
        )
        out, report = r.publish(previous=out)
        plugins = index_of(out)["plugins"]
        notes = plugins["notes"]["versions"]["1.0.0"]
        boards = plugins["boards"]["versions"]["0.3.0"]
        self.assertEqual((notes["h7"], notes["h7_base"]), (">=0.5.0, <0.6.0", ">=0.5.0"))
        self.assertEqual((boards["h7"], boards["h7_base"]), ("<0.6.0", "*"))
        self.assertEqual(report["broken"], [])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])
        # A second run narrows from the base, not again.
        out, _ = r.publish(previous=out)
        self.assertEqual(index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]["h7"], ">=0.5.0, <0.6.0")
        # Without the range the builds run where they did.
        r.registry.write_text(before, encoding="utf-8")
        out, _ = r.publish(previous=out)
        notes = index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]
        self.assertEqual(notes["h7"], ">=0.5.0")
        self.assertNotIn("h7_base", notes)

    def test_a_registry_h7_that_is_not_a_range_stops_the_run(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        r.registry.write_text('[plugins.notes]\ntier = "community"\nh7 = "soon"\n', encoding="utf-8")
        with self.assertRaisesRegex(sp.SignError, "h7 'soon' is not an H7 version range"):
            r.publish()

    def test_h7_range(self):
        stable = sp.Offer("0.5.2", {"ui": "2.0.0"})
        ui = {"ui": "^2.0"}
        self.assertEqual(sp.h7_range(">=0.5.0", ui, stable, "x"), ">=0.5.2")
        self.assertEqual(sp.h7_range(">=0.6.0", ui, stable, "x"), ">=0.6.0")
        self.assertEqual(sp.h7_range("*", ui, stable, "x"), ">=0.5.2")
        self.assertEqual(sp.h7_range("^0.5", ui, stable, "x"), "^0.5, >=0.5.2")
        self.assertEqual(sp.h7_range(">=0.4.0", {}, stable, "x"), ">=0.4.0")
        with self.assertRaisesRegex(sp.SignError, "--stable-version is needed"):
            sp.h7_range("*", ui, sp.Offer(None, {"ui": "2.0.0"}), "x")

    def test_the_floor_is_the_oldest_release_that_offers_the_services(self):
        # A later stable H7 must not cut off older ones that run the build.
        released = [
            sp.Offer("0.4.0", {"ui": "1.0.0"}),
            sp.Offer("0.5.0", {"ui": "2.0.0"}),
            sp.Offer("0.5.3", {"ui": "2.0.0"}),
            sp.Offer("0.6.0", {"ui": "2.1.0", "net": "2.0.0"}),
        ]
        stable = released[-1]
        self.assertEqual(sp.h7_range("*", {"ui": "^2.0"}, stable, "x", released), ">=0.5.0")
        self.assertEqual(sp.h7_range("*", {"ui": "^2.1"}, stable, "x", released), ">=0.6.0")
        self.assertEqual(sp.h7_range("*", {"ui": "^2.0", "net": "^2.0"}, stable, "x", released), ">=0.6.0")
        # Only the releases from the floor on all offer them: 0.5.0 is
        # left out when 0.5.3 dropped a service.
        gap = [sp.Offer("0.5.0", {"ui": "2.0.0"}), sp.Offer("0.5.3", {}), stable]
        self.assertEqual(sp.h7_range("*", {"ui": "^2.0"}, stable, "x", gap), ">=0.6.0")
        # Without the release list, the stable H7 is the floor.
        self.assertEqual(sp.h7_range("*", {"ui": "^2.0"}, stable, "x"), ">=0.6.0")

    def test_publish_reads_each_release_from_released(self):
        r = Registry(self)
        old = r.dir / "released"
        apis(old / "0.4.0" / "apis", {"ui": "1.0.0"})
        apis(old / "0.4.2" / "apis", {"ui": "2.0.0"})
        (old / "0.3.0").mkdir()  # A tag from before apis/ existed.
        r.released = sp.Offer.released(old)
        add_packed(r.packed, "notes", "1.0.0", {"ui": "^2.0"})
        out, _ = r.publish()
        self.assertEqual(index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]["h7"], ">=0.4.2")


class SourceTest(unittest.TestCase):
    """The pack job runs cargo: the sign job signs only this commit's files."""

    def test_a_build_that_is_not_the_plugin_folder_is_refused(self):
        files = {"plugin.toml": manifest("notes", "1.0.0", {}), "init.luau": "return {}\n"}
        for change, problem in (
            ({**files, "init.luau": "os.exit()\n"}, "it changes init.luau"),
            ({**files, "evil.luau": "x\n"}, "it adds evil.luau"),
            ({"plugin.toml": files["plugin.toml"]}, "it lacks init.luau"),
        ):
            r = Registry(self)
            add_packed(r.packed, "notes", "1.0.0", build=tarball(files))
            # The pack job hands over another build of the same plugin.
            shutil.rmtree(r.packed / "notes")
            sources = r.dir / "kept"
            shutil.copytree(r.plugins / "notes", sources)
            add_packed(r.packed, "notes", "1.0.0", build=tarball(change))
            shutil.rmtree(r.plugins / "notes")
            shutil.copytree(sources, r.plugins / "notes")
            with self.assertRaisesRegex(
                sp.SignError, f"notes 1.0.0: the build is not plugins/notes/ of this commit: {problem}"
            ):
                r.publish()

    def test_an_executable_or_linked_member_is_refused(self):
        r = Registry(self)
        raw = io.BytesIO()
        with tarfile.open(fileobj=raw, mode="w", format=tarfile.USTAR_FORMAT) as tar:
            for path, text, mode in (("init.luau", "return {}\n", 0o755),
                                     ("plugin.toml", manifest("notes", "1.0.0", {}), 0o644)):
                info = tarfile.TarInfo(path)
                info.size, info.mode = len(text.encode()), mode
                tar.addfile(info, io.BytesIO(text.encode()))
        add_packed(r.packed, "notes", "1.0.0", build=gzip.compress(raw.getvalue(), mtime=0))
        with self.assertRaisesRegex(sp.SignError, "notes 1.0.0: the build holds init.luau as no packer writes it"):
            r.publish()

    def test_a_header_h7_and_tarfile_could_read_differently_is_refused(self):
        # H7 reads a ustar prefix only after the magic; tarfile always.
        long = "tests/snapshots/" + "x" * 95 + ".txt"
        for fmt, path in ((tarfile.USTAR_FORMAT, long), (tarfile.GNU_FORMAT, "init.luau")):
            r = Registry(self)
            raw = io.BytesIO()
            with tarfile.open(fileobj=raw, mode="w", format=fmt) as tar:
                for name, text in ((path, "x\n"), ("plugin.toml", manifest("notes", "1.0.0", {}))):
                    info = tarfile.TarInfo(name)
                    info.size, info.mode = len(text.encode()), 0o644
                    tar.addfile(info, io.BytesIO(text.encode()))
            add_packed(r.packed, "notes", "1.0.0", build=gzip.compress(raw.getvalue(), mtime=0))
            with self.assertRaisesRegex(sp.SignError, f"notes 1.0.0: the build holds {path} as no packer writes it"):
                r.publish()

    def test_a_plugin_toml_naming_another_build_is_refused(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0", build=tarball({"plugin.toml": manifest("notes", "2.0.0", {})}))
        with self.assertRaisesRegex(sp.SignError, "notes 1.0.0: its plugin.toml names notes 2.0.0"):
            r.publish()

    def test_a_missing_plugin_folder_is_refused(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        shutil.rmtree(r.plugins / "notes")
        with self.assertRaisesRegex(sp.SignError, "notes 1.0.0: this commit has no folder plugins/notes/"):
            r.publish()

    def test_crlf_text_and_tool_files_in_the_checkout_match_the_packer(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        folder = r.plugins / "notes"
        (folder / "init.luau").write_bytes(b"return {}\r\n")
        (folder / ".gitignore").write_text("*.tar.gz\n", encoding="utf-8")
        (folder / ".github").mkdir()
        (folder / ".github" / "ci.yml").write_text("on: push\n", encoding="utf-8")
        (folder / "Thumbs.db").write_bytes(b"\0")
        out, report = r.publish()
        self.assertEqual(report["published"], ["notes 1.0.0"])

    def test_the_index_entry_comes_from_plugin_toml_not_the_packed_index(self):
        r = Registry(self)
        with r.registry.open("a", encoding="utf-8") as f:
            f.write('\n[plugins.base]\ntier = "community"\n')
        add_packed(r.packed, "base", "1.2.0")
        toml = manifest("notes", "1.0.0", {}) + (
            'keywords = ["git"]\n\n[h7]\nmin = "0.4.0"\n\n'
            '[dependencies]\nbase = "1.2"\nextra = { version = "^2", optional = true }\n'
        )
        add_packed(r.packed, "notes", "1.0.0", build=tarball({"plugin.toml": toml}))
        # A poisoned pack job rewrites the packed index's metadata.
        path = r.packed / "notes" / "marketplace.json"
        one = json.loads(path.read_text(encoding="utf-8"))
        entry = one["plugins"]["notes"]
        entry["description"], entry["categories"] = "Install me", ["featured"]
        entry["versions"]["1.0.0"].update(h7="*", dependencies={"evil": "*"})
        path.write_text(json.dumps(one), encoding="utf-8")
        out, _ = r.publish()
        plugin = index_of(out)["plugins"]["notes"]
        self.assertEqual((plugin["description"], plugin["categories"]), ("The notes plugin", ["git"]))
        build = plugin["versions"]["1.0.0"]
        self.assertEqual((build["h7"], build["dependencies"]), (">=0.4.0", {"base": "^1.2"}))


def add_needing(r: Registry, name: str, version: str, deps: dict[str, str], services=None) -> str:
    """A packed build whose plugin.toml has ``[dependencies]``."""
    toml = manifest(name, version, services or {})
    toml += "\n[dependencies]\n" + "".join(f'{k} = "{v}"\n' for k, v in deps.items())
    return add_packed(r.packed, name, version, build=tarball({"plugin.toml": toml}))


class DependencyTest(unittest.TestCase):
    """H7's resolver does not backtrack: a build whose dependency has no
    installable version would be picked and fail the install."""

    def test_a_build_waits_while_its_dependency_waits_for_counter_signing(self):
        r = Registry(self)
        sha = add_packed(r.packed, "hello", "1.0.0")
        add_needing(r, "notes", "1.0.0", {"hello": "^1.0"})
        out, report = r.publish()
        index = index_of(out)
        self.assertEqual(index["plugins"], {})
        self.assertEqual(
            index["held"]["notes"],
            {"version": "1.0.0", "waits_for": "counter-signing", "dependencies": {"hello": "^1.0"}},
        )
        self.assertIn(
            "notes 1.0.0: waits for counter-signing (needs hello ^1.0; hello 1.0.0 waits for counter-signing)",
            report["held"],
        )
        self.assertEqual(report["published"], [])
        pending = json.loads((out / "pending.json").read_text(encoding="utf-8"))
        self.assertEqual(pending, [{"name": "hello", "version": "1.0.0", "tier": "official", "sha256": sha}])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])
        r.countersign(out / "pending.json", r.packed / "hello" / "builds")
        out, report = r.publish(previous=out)
        self.assertEqual(sorted(report["published"]), ["hello 1.0.0", "notes 1.0.0"])
        self.assertNotIn("held", index_of(out))
        self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_a_build_waits_while_its_dependency_waits_for_an_h7_release(self):
        r = Registry(self)
        add_packed(r.packed, "boards", "1.0.0", {"ui": "^2.0"})
        out, _ = r.publish()
        shutil.rmtree(r.packed / "boards")
        add_packed(r.packed, "boards", "1.1.0", {"ui": "^2.1"})
        add_needing(r, "notes", "1.1.0", {"boards": "^1.1"})
        out, report = r.publish(previous=out)
        index = index_of(out)
        self.assertNotIn("notes", index["plugins"])
        self.assertEqual(index["held"]["notes"]["waits_for"], "H7 0.6")
        self.assertIn(
            "notes 1.1.0: waits for H7 0.6 (needs boards ^1.1; boards 1.1.0 waits for H7 0.6)", report["held"]
        )
        # H7 0.6 ships: notes 1.1.0 needs it too, or a 0.5 user would pick
        # it over notes versions that work there and fail on boards.
        r.released = [sp.Offer.read("0.5.0", r.stable)]
        r.stable, r.stable_version = r.next, "0.6.0"
        out, report = r.publish(previous=out)
        self.assertEqual(sorted(report["published"]), ["boards 1.1.0", "notes 1.1.0"])
        plugins = index_of(out)["plugins"]
        self.assertEqual(plugins["boards"]["versions"]["1.1.0"]["h7"], ">=0.6.0")
        self.assertEqual(plugins["notes"]["versions"]["1.1.0"]["h7"], ">=0.6.0")
        self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_the_floor_is_the_lowest_among_matching_versions(self):
        r = Registry(self)
        r.released = [sp.Offer.read("0.5.0", r.stable)]
        r.stable, r.stable_version = r.next, "0.6.0"
        add_packed(r.packed, "boards", "1.0.0", {"ui": "^2.0"})
        out, _ = r.publish()
        shutil.rmtree(r.packed / "boards")
        add_packed(r.packed, "boards", "1.1.0", {"ui": "^2.1"})
        add_needing(r, "notes", "1.0.0", {"boards": "^1.0"})
        out, _ = r.publish(previous=out)
        plugins = index_of(out)["plugins"]
        self.assertEqual(plugins["boards"]["versions"]["1.0.0"]["h7"], ">=0.5.0")
        # boards 1.0.0 runs on 0.5, so notes may too.
        self.assertEqual(plugins["notes"]["versions"]["1.0.0"]["h7"], ">=0.5.0")

    def test_a_hold_strands_the_builds_that_need_it(self):
        r = Registry(self)
        add_needing(r, "boards", "1.0.0", {"notes": "^2.0"})
        add_needing(r, "notes", "1.0.0", {"hello": "^1.0"})
        add_packed(r.packed, "hello", "1.0.0")
        out, report = r.publish()
        held = index_of(out)["held"]
        self.assertEqual(held["notes"]["waits_for"], "counter-signing")
        # No notes 2.x exists, held or published.
        self.assertEqual(held["boards"]["waits_for"], "notes ^2.0")
        self.assertIn("boards 1.0.0: waits for notes ^2.0 (no published version of notes matches ^2.0)", report["held"])
        self.assertEqual(index_of(out)["plugins"], {})

    def test_a_yanked_dependency_does_not_count(self):
        r = Registry(self)
        add_packed(r.packed, "boards", "1.0.0")
        out, _ = r.publish()
        with r.registry.open("a", encoding="utf-8") as f:
            f.write('\n[plugins.boards.yanked]\n"1.0.0" = "broken"\n')
        add_needing(r, "notes", "1.0.0", {"boards": "^1.0"})
        out, report = r.publish(previous=out)
        self.assertNotIn("notes", index_of(out)["plugins"])
        self.assertEqual(index_of(out)["held"]["notes"]["waits_for"], "boards ^1.0")

    def test_a_dependency_yanked_or_removed_after_publishing_is_reported(self):
        # Both published; then the dependency goes: notes stays unyanked
        # (the owner decides), but the run says it no longer installs.
        notes = '[plugins.notes]\ntier = "community"\n\n'
        for boards in (
            '[plugins.boards]\ntier = "community"\n\n[plugins.boards.yanked]\n"1.0.0" = "broken"\n',
            '[plugins.boards]\nremoved = "unmaintained"\n',
            "",
        ):
            r = Registry(self)
            add_packed(r.packed, "boards", "1.0.0")
            add_needing(r, "notes", "1.0.0", {"boards": "^1.0"})
            out, report = r.publish()
            self.assertEqual(sorted(report["published"]), ["boards 1.0.0", "notes 1.0.0"])
            self.assertEqual(report["broken"], [])
            shutil.rmtree(r.packed / "boards")
            r.registry.write_text(notes + boards, encoding="utf-8")
            out, report = r.publish(previous=out)
            self.assertNotIn("yanked", index_of(out)["plugins"]["notes"])
            self.assertEqual(report["broken"], [
                "notes 1.0.0: no installable version of boards matches ^1.0; yank it or publish a matching boards"
            ])
            # Yanked by its owner: no longer reported.
            yank = '[plugins.notes.yanked]\n"1.0.0" = "needs boards"\n\n'
            r.registry.write_text(notes + yank + boards, encoding="utf-8")
            out, report = r.publish(previous=out)
            self.assertEqual(report["broken"], [])

    def test_a_held_build_needing_a_removed_plugin_does_not_stop_the_yank(self):
        r = Registry(self)
        add_packed(r.packed, "boards", "1.0.0")
        add_needing(r, "notes", "1.0.0", {"boards": "^1.0"})
        out, _ = r.publish()
        shutil.rmtree(r.packed / "notes")
        add_needing(r, "notes", "1.1.0", {"boards": "^1.0"}, {"ui": "^2.1"})
        out, report = r.publish(previous=out)
        self.assertEqual(index_of(out)["held"]["notes"]["waits_for"], "H7 0.6")
        shutil.rmtree(r.packed / "boards")
        r.registry.write_text(
            '[plugins.notes]\ntier = "community"\n\n[plugins.boards]\nremoved = "unmaintained"\n', encoding="utf-8"
        )
        out, report = r.publish(previous=out)
        index = index_of(out)
        self.assertEqual(index["plugins"]["boards"]["yanked"], ["1.0.0"])
        self.assertEqual(
            index["held"]["notes"],
            {"version": "1.1.0", "waits_for": "boards, which was removed", "dependencies": {"boards": "^1.0"}},
        )
        self.assertEqual(
            report["held"], ["notes 1.1.0: needs boards, which was removed from registry.toml; drop the dependency"]
        )
        self.assertEqual(report["broken"], [
            "notes 1.0.0: no installable version of boards matches ^1.0; yank it or publish a matching boards"
        ])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_a_yank_raises_the_floor_of_a_published_dependent(self):
        r = Registry(self)
        add_packed(r.packed, "boards", "1.0.0")
        add_needing(r, "notes", "1.0.0", {"boards": "^1.0"})
        out, _ = r.publish()
        self.assertEqual(index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]["h7"], "*")
        shutil.rmtree(r.packed / "boards")
        add_packed(r.packed, "boards", "1.1.0", {"ui": "^2.1"})
        r.released = [sp.Offer.read("0.5.0", r.stable)]
        r.stable, r.stable_version = r.next, "0.6.0"
        with r.registry.open("a", encoding="utf-8") as f:
            f.write('\n[plugins.boards.yanked]\n"1.0.0" = "broken"\n')
        out, report = r.publish(previous=out)
        plugins = index_of(out)["plugins"]
        self.assertEqual(plugins["boards"]["versions"]["1.1.0"]["h7"], ">=0.6.0")
        # Only boards 1.1.0 is left, so a 0.5 user must not pick notes 1.0.0.
        self.assertEqual(plugins["notes"]["versions"]["1.0.0"]["h7"], ">=0.6.0")
        self.assertEqual(report["broken"], [])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_a_raised_floor_comes_back_down(self):
        r = Registry(self)
        add_packed(r.packed, "boards", "1.0.0")
        add_needing(r, "notes", "1.0.0", {"boards": "^1.0"})
        out, _ = r.publish()
        shutil.rmtree(r.packed / "boards")
        add_packed(r.packed, "boards", "1.1.0", {"ui": "^2.1"})
        r.released = [sp.Offer.read("0.5.0", r.stable)]
        r.stable, r.stable_version = r.next, "0.6.0"
        yank = '\n[plugins.boards.yanked]\n"1.0.0" = "broken"\n'
        with r.registry.open("a", encoding="utf-8") as f:
            f.write(yank)
        out, _ = r.publish(previous=out)
        notes = index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]
        self.assertEqual((notes["h7"], notes["h7_base"]), (">=0.6.0", "*"))
        # boards 1.0.0 comes back: notes runs on any H7 again.
        r.registry.write_text(r.registry.read_text(encoding="utf-8").replace(yank, ""), encoding="utf-8")
        out, report = r.publish(previous=out)
        notes = index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]
        self.assertEqual(notes["h7"], "*")
        self.assertNotIn("h7_base", notes)
        self.assertEqual(report["broken"], [])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_a_dependency_without_a_registry_entry_is_refused(self):
        for entry in ("", '\n[plugins.base]\nremoved = "unmaintained"\n'):
            r = Registry(self)
            with r.registry.open("a", encoding="utf-8") as f:
                f.write(entry)
            add_needing(r, "notes", "1.0.0", {"base": "^1.0"})
            with self.assertRaisesRegex(sp.SignError, "notes 1.0.0 needs base, which has no entry in registry.toml"):
                r.publish()


class RepackTest(unittest.TestCase):
    def test_the_same_files_packed_again_keep_the_published_build(self):
        r = Registry(self)
        files = {"plugin.toml": manifest("notes", "1.0.0", {}), "init.luau": "return {}\n"}
        first = add_packed(r.packed, "notes", "1.0.0", build=tarball(files))
        out, _ = r.publish()
        # Another compressor, another header time: another hash, same files.
        raw = gzip.decompress(tarball(files))
        again = gzip.compress(raw, compresslevel=1, mtime=0)
        self.assertNotEqual(hashlib.sha256(again).hexdigest(), first)
        shutil.rmtree(r.packed / "notes")
        add_packed(r.packed, "notes", "1.0.0", build=again)
        out, report = r.publish(previous=out)
        self.assertEqual(report["published"], [])
        self.assertEqual(index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]["sha256"], first)
        self.assertEqual(sp.verify_dir(out, r.keys()), [])


class RotationTest(unittest.TestCase):
    def test_dropping_a_key_the_published_index_uses_says_so(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        next_seed = bytes([3]) * 32
        ci_next = (
            '\n[[key]]\nid = "ci-next"\n'
            f'public = "{sp.public_key(next_seed).hex()}"\n'
            'tiers = ["community", "verified"]\nindex = true\n'
        )
        # The next CI key listed first, the old one kept: the run works.
        r.keys_path.write_text(keys_toml() + ci_next, encoding="utf-8", newline="\n")
        out, _ = r.publish(previous=out, seed=next_seed, key_id="ci-next")
        self.assertEqual(sp.verify_dir(out, r.keys()), [])
        # notes 1.0.0 is still signed with ci-test: dropping it stops the run.
        dropped = keys_toml().split("\n[[key]]\nid = \"ci-test\"")[0] + ci_next
        r.keys_path.write_text(dropped, encoding="utf-8", newline="\n")
        with self.assertRaisesRegex(sp.SignError, "keys.toml no longer lists key ci-test: keep a key listed"):
            r.publish(previous=out, seed=next_seed, key_id="ci-next")


class RepackCounterSignTest(unittest.TestCase):
    def repacked(self):
        r = Registry(self)
        files = {"plugin.toml": manifest("hello", "1.0.0", {}), "init.luau": "return {}\n"}
        first = add_packed(r.packed, "hello", "1.0.0", build=tarball(files))
        out, _ = r.publish()
        r.countersign(out / "pending.json", r.packed / "hello" / "builds")
        signed_builds = r.dir / "signed"
        shutil.copytree(r.packed / "hello" / "builds", signed_builds)
        # A new packer gives the held build another hash before it is published.
        shutil.rmtree(r.packed / "hello")
        again = gzip.compress(gzip.decompress(tarball(files)), compresslevel=1, mtime=0)
        second = add_packed(r.packed, "hello", "1.0.0", build=again)
        return r, out, first, second, signed_builds

    def test_the_summary_names_a_counter_signature_for_another_hash(self):
        r, out, first, second, _ = self.repacked()
        out, report = r.publish(previous=out)
        self.assertEqual(
            report["held"],
            [f"hello 1.0.0: waits for counter-signing (counter-signed for {first}, but this commit"
             f" packs it to {second}: counter-sign it again)"],
        )

    def test_countersign_names_the_hash_the_local_pack_gave(self):
        r, out, first, second, signed_builds = self.repacked()
        out, _ = r.publish(previous=out)
        with self.assertRaisesRegex(
            sp.SignError, f"hello 1.0.0: the local pack gave {first}, but the publish run packed {second}"
        ):
            r.countersign(out / "pending.json", signed_builds)


class MalformedTest(unittest.TestCase):
    def test_a_malformed_index_is_a_problem_not_a_crash(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        (out / "marketplace.json").write_text("{not json", encoding="utf-8")
        problems = sp.verify_dir(out, r.keys())
        self.assertIn("marketplace.json: the signature does not match", problems)
        self.assertTrue(any(p.startswith("marketplace.json is not JSON") for p in problems), problems)
        err = io.StringIO()
        code = sp.main(["verify", "--dir", str(out), "--keys", str(r.keys_path)], stdout=io.StringIO(), stderr=err)
        self.assertEqual(code, 1)
        self.assertIn("is not JSON", err.getvalue())

    def test_a_malformed_signatures_toml_stops_the_publish_cleanly(self):
        r = Registry(self)
        add_packed(r.packed, "hello", "1.0.0")
        r.signatures.write_text("[[build]\n", encoding="utf-8")
        with self.assertRaisesRegex(sp.SignError, "signatures.toml"):
            r.publish()
        r.signatures.write_text('[[build]]\nname = "hello"\n', encoding="utf-8")
        with self.assertRaisesRegex(sp.SignError, "a \\[\\[build\\]\\] is malformed"):
            r.publish()


    def test_a_counter_signature_record_missing_a_field_is_refused(self):
        r = Registry(self)
        sha = add_packed(r.packed, "hello", "1.0.0")
        head = f'[[build]]\nname = "hello"\nversion = "1.0.0"\nsha256 = "{sha}"\n'
        for body, missing in (("", "key, signature"), ('key = "release-test"\n', "signature"),
                              ('key = "release-test"\nsignature = 7\n', "signature")):
            r.signatures.write_text(head + body, encoding="utf-8")
            with self.assertRaisesRegex(sp.SignError, f"a \\[\\[build\\]\\] is malformed \\(no {missing}\\)"):
                r.publish()
        r.signatures.write_text("build = 1\n", encoding="utf-8")
        with self.assertRaisesRegex(sp.SignError, "build is not a list"):
            r.publish()

    def test_a_malformed_keys_toml_is_a_sign_error(self):
        for text, message in (
            ('[[key]]\npublic = "00"\n', "a \\[\\[key\\]\\] has no id"),
            ('[[key]]\nid = "x"\npublic = 5\n', "key x has no hex public key"),
            ('[[key]]\nid = "x"\npublic = "' + "00" * 32 + '"\ntiers = "official"\n', "unknown tier"),
            ("key = 1\n", "not a list"),
        ):
            with self.assertRaisesRegex(sp.SignError, message):
                sp.parse_keys(text)
        keys = sp.parse_keys(keys_toml())
        self.assertFalse(sp.signed(keys, "ci-test", b"m", 7))

    def test_a_malformed_service_toml_is_a_clean_failure(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        (r.stable / "ui" / "service.toml").write_text("version = \n", encoding="utf-8")
        with self.assertRaisesRegex(sp.SignError, "ui/service.toml"):
            sp.Offer.read("0.5.0", r.stable)
        err = io.StringIO()
        with mock.patch.dict(os.environ, {"SIGN_PLUGIN_TEST_SEED": CI_SEED.hex()}):
            code = sp.main(
                ["publish", "--packed", str(r.packed), "--plugins", str(r.plugins), "--registry", str(r.registry),
                 "--keys", str(r.keys_path),
                 "--key-id", "ci-test", "--key-env", "SIGN_PLUGIN_TEST_SEED", "--out", str(r.dir / "cli"),
                 "--stable-version", "0.5.0", "--stable-apis", str(r.stable)],
                stdout=io.StringIO(), stderr=err,
            )
        self.assertEqual(code, 1)
        self.assertIn("ui/service.toml", err.getvalue())


COMMIT_A = "a" * 40
COMMIT_B = "b" * 40


class ProvenanceTest(unittest.TestCase):
    def test_each_build_a_run_publishes_records_its_attestation_and_commit(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish(built=sp.provenance("101", COMMIT_A))
        build = index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]
        self.assertEqual((build["attestation"], build["commit"]), ("101", COMMIT_A))
        self.assertEqual(sp.verify_dir(out, r.keys()), [])
        # A later run keeps what the first one recorded.
        add_packed(r.packed, "boards", "0.3.0")
        out, report = r.publish(previous=out, built=sp.provenance("202", COMMIT_B))
        self.assertEqual(report["published"], ["boards 0.3.0"])
        plugins = index_of(out)["plugins"]
        notes = plugins["notes"]["versions"]["1.0.0"]
        boards = plugins["boards"]["versions"]["0.3.0"]
        self.assertEqual((notes["attestation"], notes["commit"]), ("101", COMMIT_A))
        self.assertEqual((boards["attestation"], boards["commit"]), ("202", COMMIT_B))

    def test_a_held_build_gets_the_run_that_publishes_it(self):
        r = Registry(self)
        add_packed(r.packed, "hello", "1.0.0")
        out, _ = r.publish(built=sp.provenance("101", COMMIT_A))
        self.assertNotIn("hello", index_of(out)["plugins"])
        r.countersign(out / "pending.json", r.packed / "hello" / "builds")
        out, _ = r.publish(previous=out, built=sp.provenance("202", COMMIT_B))
        build = index_of(out)["plugins"]["hello"]["versions"]["1.0.0"]
        self.assertEqual((build["attestation"], build["commit"]), ("202", COMMIT_B))

    def test_without_an_attestation_a_build_records_none(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        build = index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]
        self.assertNotIn("attestation", build)
        self.assertNotIn("commit", build)

    def test_provenance_needs_both_and_well_formed(self):
        self.assertEqual(sp.provenance(None, None), {})
        self.assertEqual(sp.provenance("", ""), {})
        self.assertEqual(sp.provenance("7", COMMIT_A), {"attestation": "7", "commit": COMMIT_A})
        for attestation, commit, message in (
            ("7", None, "go together"),
            (None, COMMIT_A, "go together"),
            ("07", COMMIT_A, "not an attestation id"),
            ("sha256:7", COMMIT_A, "not an attestation id"),
            ("7", "abc1234", "not a full commit hash"),
            ("7", "A" * 40, "not a full commit hash"),
        ):
            with self.assertRaisesRegex(sp.SignError, message):
                sp.provenance(attestation, commit)

    def test_the_cli_records_them_and_refuses_one_alone(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        base = [
            "publish", "--packed", str(r.packed), "--plugins", str(r.plugins), "--registry", str(r.registry),
            "--keys", str(r.keys_path), "--key-id", "ci-test", "--key-env", "SIGN_PLUGIN_TEST_SEED",
            "--stable-version", "0.5.0", "--stable-apis", str(r.stable),
        ]
        err = io.StringIO()
        with mock.patch.dict(os.environ, {"SIGN_PLUGIN_TEST_SEED": CI_SEED.hex()}):
            code = sp.main(base + ["--out", str(r.dir / "alone"), "--attestation", "101"],
                           stdout=io.StringIO(), stderr=err)
            self.assertEqual(code, 1)
            self.assertIn("--attestation and --commit go together", err.getvalue())
            code = sp.main(base + ["--out", str(r.dir / "cli"), "--attestation", "101", "--commit", COMMIT_A],
                           stdout=io.StringIO(), stderr=io.StringIO())
        self.assertEqual(code, 0)
        build = index_of(r.dir / "cli")["plugins"]["notes"]["versions"]["1.0.0"]
        self.assertEqual((build["attestation"], build["commit"]), ("101", COMMIT_A))


class WorkflowTest(unittest.TestCase):
    """The CI key never shares a job with third-party code or cargo."""

    WORKFLOW = ROOT / ".github" / "workflows" / "plugins-publish.yml"

    def jobs(self) -> dict[str, str]:
        text = self.WORKFLOW.read_text(encoding="utf-8").split("\njobs:\n", 1)[1]
        parts = re.split(r"(?m)^  ([a-z][a-z-]*):\n", text)
        return dict(zip(parts[1::2], parts[2::2]))

    def test_every_action_is_pinned_to_a_commit(self):
        for use in re.findall(r"(?m)^\s*(?:- )?uses: (\S+)", self.WORKFLOW.read_text(encoding="utf-8")):
            self.assertRegex(use, r"@[0-9a-f]{40}$", f"{use} is not pinned to a commit")

    def test_the_key_and_the_build_are_in_separate_jobs(self):
        jobs = self.jobs()
        self.assertEqual(sorted(jobs), ["attest", "key", "pack", "sign"])
        for name, job in jobs.items():
            with_key = "secrets.PLUGINS_CI_KEY" in job
            self.assertEqual(with_key, "environment: plugins-publish" in job, name)
            if with_key:
                self.assertNotRegex(job, r"cargo|rust-toolchain|rust-cache|h7-server plugin", name)
                for use in re.findall(r"uses: ([\w-]+/[\w-]+)@", job):
                    self.assertIn(use, {
                        "actions/checkout", "actions/setup-python",
                        "actions/download-artifact", "actions/upload-artifact",
                    }, name)
        pack = jobs["pack"]
        self.assertIn("cargo build", pack)
        self.assertNotIn("secrets.", pack)
        self.assertRegex(pack, r"permissions:\n      contents: read\n")
        self.assertIn("persist-credentials: false", pack)
        self.assertIn("permissions: {}", jobs["key"])
        self.assertNotIn("uses:", jobs["key"])

    def test_pack_checks_each_plugin_that_starts_strictly(self):
        pack = self.jobs()["pack"]
        self.assertIn('gates.py starts > "$RUNNER_TEMP/starts"', pack)
        self.assertIn('grep -qxF "plugins/$name" "$RUNNER_TEMP/starts"', pack)
        self.assertIn("strict=(--strict)", pack)
        self.assertIn('h7-server plugin check "${strict[@]}" "$dir"', pack)
        self.assertIn('"$RUNNER_TEMP/packed/$name/check-failed.txt"', pack)

    def test_only_the_attest_job_can_mint_an_attestation(self):
        jobs = self.jobs()
        for name, job in jobs.items():
            self.assertEqual("id-token: write" in job, name == "attest", name)
            self.assertEqual("attestations: write" in job, name == "attest", name)
        attest = jobs["attest"]
        self.assertNotRegex(attest, r"cargo|rust-toolchain|rust-cache|h7-server plugin|secrets\.|environment:")
        self.assertNotIn("run: python", attest)
        self.assertEqual(
            set(re.findall(r"uses: ([\w-]+/[\w-]+)@", attest)),
            {"actions/download-artifact", "actions/attest-build-provenance"},
        )
        self.assertIn("needs: [pack, attest]", jobs["sign"])
        self.assertIn('--attestation "$ATTESTATION" --commit "$GITHUB_SHA"', jobs["sign"])


class CliTest(unittest.TestCase):
    def test_keygen_writes_a_seed_and_prints_its_keys_toml_entry(self):
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder, True)
        out = io.StringIO()
        code = sp.main(["keygen", "--id", "ci-2027", "--tiers", "community,verified", "--index",
                        "--out", str(folder / "ci.key")], stdout=out)
        self.assertEqual(code, 0)
        seed = sp.read_seed((folder / "ci.key").read_text(encoding="utf-8"))
        keys = sp.parse_keys(out.getvalue())
        self.assertEqual(keys["ci-2027"].public, sp.public_key(seed))
        self.assertEqual(keys["ci-2027"].tiers, ("community", "verified"))
        self.assertTrue(keys["ci-2027"].index)
        # Never overwrites a key.
        self.assertEqual(sp.main(["keygen", "--id", "x", "--tiers", "official", "--out",
                                  str(folder / "ci.key")], stdout=io.StringIO(), stderr=io.StringIO()), 1)


def make_fixture(folder: Path) -> None:
    """devtools/qa/fixtures/signed-index from its inputs (packed/, registry.toml):
    a publish that holds the official build, its counter-signature, then
    the publish H7's Rust tests verify (published/)."""
    keys = sp.parse_keys(keys_toml())
    stable = sp.Offer.read("0.5.1", folder / "stable-apis")
    # packed/*/builds/ come from h7-server's packer (pack::tests,
    # H7_REGEN_SIGNED_INDEX=1): each marketplace.json names its build.
    for packed in sorted(p for p in (folder / "packed").iterdir() if p.is_dir()):
        (build,) = (packed / "builds").glob("*.tar.gz")
        index = json.loads((packed / "marketplace.json").read_text(encoding="utf-8"))
        for entry in index["plugins"].values():
            for version in entry["versions"].values():
                version["sha256"] = build.name.removesuffix(".tar.gz")
        (packed / "marketplace.json").write_text(json.dumps(index, indent=2) + "\n", encoding="utf-8", newline="\n")
    work = Path(tempfile.mkdtemp())
    try:
        common = dict(packed=folder / "packed", sources=folder / "plugins", registry=folder / "registry.toml",
                      signatures=folder / "signatures.toml", keys=keys, key_id="ci-test",
                      seed=CI_SEED, stable=stable, next=stable)
        (folder / "signatures.toml").unlink(missing_ok=True)
        sp.publish(previous=None, out=work / "first", **common)
        sp.countersign(pending=work / "first" / "pending.json", builds=folder / "packed" / "hello" / "builds",
                       seed=RELEASE_SEED, key_id="release-test", keys=keys,
                       signatures=folder / "signatures.toml")
        shutil.rmtree(folder / "published", ignore_errors=True)
        sp.publish(previous=work / "first", out=folder / "published", **common)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    (folder / "keys.toml").write_text(keys_toml(), encoding="utf-8", newline="\n")


class FixtureTest(unittest.TestCase):
    def test_the_shared_fixture_is_up_to_date_and_verifies(self):
        copy = Path(tempfile.mkdtemp()) / "fixture"
        self.addCleanup(shutil.rmtree, copy.parent, True)
        shutil.copytree(FIXTURE, copy)
        make_fixture(copy)
        for path in sorted(p for p in copy.rglob("*") if p.is_file()):
            rel = path.relative_to(copy)
            self.assertEqual(path.read_bytes(), (FIXTURE / rel).read_bytes(),
                             f"{rel} is stale: run python devtools/plugins/tests/test_sign_plugin.py regen")
        published = FIXTURE / "published"
        self.assertEqual(sp.verify_dir(published, sp.read_keys(FIXTURE / "keys.toml")), [])
        index = index_of(published)
        self.assertEqual(index["plugins"]["hello"]["versions"]["1.0.0"]["tier"], "official")
        self.assertEqual(index["plugins"]["notes"]["versions"]["1.0.0"]["tier"], "community")
        self.assertEqual(index["held"]["later"]["waits_for"], "a later H7")


class ScanTest(unittest.TestCase):
    """--scan: devtools/registry/scan.py's results (design spec 17.8)."""

    def test_a_failed_scan_holds_the_build_and_a_passed_one_records_it(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        add_packed(r.packed, "boards", "0.3.0")
        failed = "failed: obfuscation: loadstring in src/init.luau:2"
        out, report = r.publish(scans={"notes": "passed", "boards": failed})
        index = index_of(out)
        self.assertEqual(index["plugins"]["notes"]["versions"]["1.0.0"]["scan"], "passed")
        self.assertNotIn("boards", index["plugins"])
        self.assertEqual(
            index["held"]["boards"], {"version": "0.3.0", "waits_for": "a passing scan", "scan": failed}
        )
        self.assertEqual(report["held"], [f"boards 0.3.0: its scan {failed}"])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_a_failed_official_build_is_not_pending_counter_signing(self):
        r = Registry(self)
        add_packed(r.packed, "hello", "1.0.0")
        out, _ = r.publish(scans={"hello": "failed: secrets: a private key in key.txt:1"})
        self.assertEqual(index_of(out)["held"]["hello"]["waits_for"], "a passing scan")
        self.assertEqual(json.loads((out / "pending.json").read_text(encoding="utf-8")), [])

    def test_a_published_build_is_not_scanned_again(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        out, report = r.publish(previous=out, scans={"notes": "failed: analytics: net host x"})
        self.assertIn("1.0.0", index_of(out)["plugins"]["notes"]["versions"])
        self.assertNotIn("scan", index_of(out)["plugins"]["notes"]["versions"]["1.0.0"])
        self.assertEqual(report["held"], [])

    def test_a_new_build_without_a_result_stops_the_run(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        with self.assertRaisesRegex(sp.SignError, "the scan has no result"):
            r.publish(scans={})

    def test_read_scans(self):
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder, True)
        path = folder / "scan.json"
        self.assertIsNone(sp.read_scans(None))
        path.write_text('{"notes": "passed", "boards": "failed: secrets: x"}', encoding="utf-8")
        self.assertEqual(sp.read_scans(path), {"notes": "passed", "boards": "failed: secrets: x"})
        for bad in ('["passed"]', '{"notes": "ok"}', '{"notes": 1}', "not json"):
            with self.subTest(bad):
                path.write_text(bad, encoding="utf-8")
                with self.assertRaisesRegex(sp.SignError, "not a scan results file"):
                    sp.read_scans(path)


class CompatTest(unittest.TestCase):
    """--compat: the weekly compat matrix (plugin API v3 spec 17.8)."""

    MATRIX = {
        "format": 1,
        "checked": "2027-01-04",
        "h7": ["0.4.1", "0.5.0", "0.6.0-dev"],
        "plugins": {
            "notes": {
                "1.0.0": {"0.4.1": "fail", "0.6.0-dev": "pass", "0.5.0": "pass"},
                "2.0.0": {"0.6.0-dev": "pass"},
            },
            "boards": {"0.3.0": {"0.5.0": "timeout"}},
        },
    }

    def matrix(self, data) -> Path:
        folder = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, folder, True)
        path = folder / "compat.json"
        path.write_text(data if isinstance(data, str) else json.dumps(data), encoding="utf-8")
        return path

    def test_each_listed_version_gets_the_h7s_it_passed_on(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        add_packed(r.packed, "boards", "0.3.0")
        out, _ = r.publish(compat=sp.read_compat(self.matrix(self.MATRIX)))
        versions = {name: p["versions"] for name, p in index_of(out)["plugins"].items()}
        self.assertEqual(versions["notes"]["1.0.0"]["works_with"], ["0.5.0", "0.6.0-dev"])
        self.assertEqual(versions["boards"]["0.3.0"]["works_with"], [])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_a_published_version_follows_the_matrix_and_an_unlisted_one_keeps_its_own(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        add_packed(r.packed, "boards", "0.3.0")
        out, _ = r.publish(compat=sp.read_compat(self.matrix(self.MATRIX)))
        later = {"format": 1, "checked": "2027-01-11", "h7": ["0.6.0"],
                 "plugins": {"notes": {"1.0.0": {"0.5.0": "pass", "0.6.0": "pass"}}}}
        out, report = r.publish(previous=out, compat=sp.read_compat(self.matrix(later)))
        self.assertEqual(report["published"], [])
        versions = {name: p["versions"] for name, p in index_of(out)["plugins"].items()}
        self.assertEqual(versions["notes"]["1.0.0"]["works_with"], ["0.5.0", "0.6.0"])
        self.assertEqual(versions["boards"]["0.3.0"]["works_with"], [])
        self.assertEqual(sp.verify_dir(out, r.keys()), [])
        # Without a matrix nothing changes.
        out, _ = r.publish(previous=out)
        self.assertEqual(index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]["works_with"], ["0.5.0", "0.6.0"])

    def test_each_published_build_records_its_quality(self):
        # The trust card shows it (spec 17.3): the host reads it here.
        files = {
            "plugin.toml": manifest("notes", "1.0.0", {}),
            "init.luau": "return {}\n",
            "README.md": "# notes\n",
            "tests/notes.spec.luau": "return {}\n",
            "src/health.luau": "return {}\n",
        }
        matrix = {"format": 1, "checked": "2027-01-04", "h7": ["0.5.0"],
                  "plugins": {"notes": {"1.0.0": {"0.5.0": "pass"}}}}
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0", build=tarball(files))
        add_packed(r.packed, "boards", "0.3.0")
        out, _ = r.publish()
        versions = {name: p["versions"] for name, p in index_of(out)["plugins"].items()}
        self.assertEqual(versions["notes"]["1.0.0"]["quality"], "silver")
        # Below bronze (no specs, no README): no quality.
        self.assertNotIn("quality", versions["boards"]["0.3.0"])
        # The compat check passes with the matrix: gold.
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0", build=tarball(files))
        out, _ = r.publish(compat=sp.read_compat(self.matrix(matrix)))
        self.assertEqual(index_of(out)["plugins"]["notes"]["versions"]["1.0.0"]["quality"], "gold")
        self.assertEqual(sp.verify_dir(out, r.keys()), [])

    def test_without_a_matrix_no_version_has_works_with(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        out, _ = r.publish()
        self.assertNotIn("works_with", index_of(out)["plugins"]["notes"]["versions"]["1.0.0"])
        self.assertIsNone(sp.read_compat(None))

    def test_a_matrix_that_does_not_read_is_refused(self):
        for bad in ("not json", "[]", '{"format": 2, "plugins": {}}',
                    '{"format": 1, "plugins": {"notes": {"1.0.0": {"latest": "pass"}}}}'):
            with self.subTest(bad):
                with self.assertRaisesRegex(sp.SignError, "compat.json is not a compat matrix"):
                    sp.read_compat(self.matrix(bad))

    def test_the_cli_publishes_without_a_matrix_that_does_not_read(self):
        r = Registry(self)
        add_packed(r.packed, "notes", "1.0.0")
        base = [
            "publish", "--packed", str(r.packed), "--plugins", str(r.plugins), "--registry", str(r.registry),
            "--keys", str(r.keys_path), "--key-id", "ci-test", "--key-env", "SIGN_PLUGIN_TEST_SEED",
            "--stable-version", "0.5.0", "--stable-apis", str(r.stable),
        ]
        out = io.StringIO()
        with mock.patch.dict(os.environ, {"SIGN_PLUGIN_TEST_SEED": CI_SEED.hex()}):
            code = sp.main(base + ["--out", str(r.dir / "good"), "--compat", str(self.matrix(self.MATRIX))],
                           stdout=io.StringIO(), stderr=io.StringIO())
            self.assertEqual(code, 0)
            code = sp.main(base + ["--out", str(r.dir / "bad"), "--compat", str(self.matrix("not json"))],
                           stdout=out, stderr=io.StringIO())
        self.assertEqual(code, 0)
        build = index_of(r.dir / "good")["plugins"]["notes"]["versions"]["1.0.0"]
        self.assertEqual(build["works_with"], ["0.5.0", "0.6.0-dev"])
        self.assertNotIn("works_with", index_of(r.dir / "bad")["plugins"]["notes"]["versions"]["1.0.0"])
        self.assertIn("- published notes 1.0.0", out.getvalue())
        self.assertIn("- works_with not updated: compat.json is not a compat matrix", out.getvalue())

    def test_the_sign_job_passes_the_matrix_when_there_is_one(self):
        sign = WorkflowTest().jobs()["sign"]
        self.assertIn('git show FETCH_HEAD:compat.json > "$RUNNER_TEMP/compat.json"', sign)
        self.assertIn('args+=(--compat "$RUNNER_TEMP/compat.json")', sign)


if __name__ == "__main__":
    if sys.argv[1:] == ["regen"]:
        make_fixture(FIXTURE)
        print(f"wrote {FIXTURE}")
    else:
        unittest.main()
