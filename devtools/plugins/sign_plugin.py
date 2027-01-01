#!/usr/bin/env python3
"""Sign registry builds and the plugin index (design spec 9.1, 14.1, 14.2).

    python devtools/plugins/sign_plugin.py publish --packed DIR --plugins DIR --registry FILE --keys FILE
        --key-id ID (--key-file FILE | --key-env NAME) --out DIR
        [--signatures FILE] [--previous DIR]
        [--stable-version V --stable-apis DIR [--stable-schema DIR]]
        [--next-version V --next-apis DIR [--next-schema DIR]]
        [--released DIR] [--attestation ID --commit SHA] [--scan FILE] [--compat FILE]
        [--summary FILE]
    python devtools/plugins/sign_plugin.py countersign --pending FILE --builds DIR --keys FILE
        --key-id ID (--key-file FILE | --key-env NAME) --signatures FILE
    python devtools/plugins/sign_plugin.py verify --dir DIR --keys FILE
    python devtools/plugins/sign_plugin.py keygen --id ID --tiers T[,T] [--index] --out FILE

``publish`` is the plugins-publish job (.github/workflows/plugins-publish.yml).
``--packed`` holds one folder per plugin as ``h7-server plugin publish <dir>
--dry-run --out <folder>`` writes it: a one-plugin unsigned ``marketplace.json``
and ``builds/<sha256>.tar.gz``. The packing job runs cargo, so nothing it
hands over is trusted: each build must hold exactly the files of
``--plugins``/<name>/ (this commit's ``plugins/``) as the packer reads
them, and the index lists only what its plugin.toml says (description,
keywords, ``[h7] min``, required dependencies). ``--previous`` is the
index last published (``marketplace.json``, or ``index.json`` before
0.6.1, with its ``.sig``, and ``builds/``); it must verify. The new index
is written as ``marketplace.json`` and, the same bytes and signature, as
``index.json`` for the H7 releases that fetch that name. Every
version not published yet is added:

- its tier comes from ``registry.toml`` (``official``, or ``community``,
  which is ``verified`` when ``verified = true``);
- a community or verified build is signed with the CI key;
- an official build takes its offline counter-signature from
  ``--signatures`` (``plugins/signatures.toml``). Until it has one it is held,
  listed in ``pending.json`` for ``countersign``. With ``--stable-keys``
  (the latest stable H7's ``keys.toml``) it is also held while that H7 does
  not trust its key for the official tier, as after a key rotation;
- a build whose ``[services]`` the latest stable H7 (``--stable-apis``, the
  ``apis/`` of its tag, or ``--stable-schema``, its
  ``server/services/schema/``) cannot satisfy is held as "waits for H7 x.y",
  where x.y is ``--next-version`` when its services (``--next-apis`` or
  ``--next-schema``) satisfy them. An official one is also listed in ``pending.json`` when it has no
  counter-signature yet, or one ``--keys`` does not accept, so it can be
  counter-signed before that release.
- a build that needs a plugin which was published and then removed is
  held, so the removal's yank still goes out.

A dependent's ``h7`` floor follows the unyanked versions of its
dependencies, published builds included, so a yank can raise it and an
unyank or a new dependency version can lower it again (``h7_base`` keeps
the range it was raised from).

A plugin whose ``registry.toml`` entry sets ``h7`` (``"<0.6.0"``: built on
H7 0.5's services) has every build's ``h7`` narrowed to that range,
published builds too, so an H7 outside it refuses to install any of them.

Each published build lists its grants (services with scopes, parameters
and reasons, and ``[tools.<name>]``), read from the plugin.toml inside it:
H7 will not install a build without them. A build that uses services gets
an ``h7`` range that starts at the oldest stable H7 from which every stable
release offers them, since H7 does not check services itself. The stable
releases are ``--released``: one folder per version (``0.5.0/``), holding
that tag's ``apis/`` and, from H7 0.6, its ``schema/``. Without it the floor
is ``--stable-version``.

An H7 whose tag has the service schema (0.6 and later) offers exactly the
services its schema declares, plus the local tables every 0.6 plugin gets
without a version check (``LOCAL_KEYS``): its ``apis/`` (the 0.5 vocabulary,
still in the tree) is not read for it, as the 0.6 host checks ``[services]``
against the schema only.

With ``--attestation`` and ``--commit`` (design spec 17.8), each build
published by this run records its provenance: ``attestation``, the id of
the GitHub build attestation the ``attest`` job made for the packed builds,
and ``commit``, the commit they were packed from. H7 ignores both keys; the
trust card shows them. A build published before keeps what it had.

With ``--scan`` (design spec 17.8), the results of
``devtools/registry/scan.py run``, a version not published yet must have
passed its scan. One that failed is held with ``scan = "failed: <reason>"``,
and each build this run publishes records ``scan = "passed"``.

With ``--compat`` (plugin API v3 spec 17.8), the weekly compat matrix
(``compat.json`` from devtools/registry/compat.py, on the plugin-compat
branch), each version it lists gets ``works_with``: the H7 versions its
specs passed on, oldest first, as build_index.py writes it for the site.
Published versions get it too, so it changes from week to week. A version
the matrix does not list keeps what it had. H7 ignores the key.

Each build this run publishes records ``quality``, its tier on the quality
ladder (``devtools/registry/quality.py``), as build_index.py works it out:
from its folder in ``--plugins`` and its row in ``--compat``. A build below
bronze has none. The host shows it on the trust card (spec 17.3). A matrix
that does not read changes nothing and is reported, so it never stops a
publish or the revocation feed.

Held builds are listed under ``held`` in the index (H7 ignores the key; the
site shows it) and tried again on the next run. A version published before
stays as it was when it is packed again with the same files (a new packer
may give it another hash), and is refused when its files changed. The index is then signed as a whole with the
CI key, and the CI key must be listed in ``--keys`` (the ``keys.toml`` H7
embeds) with the right to sign the index, or nothing is written. The
previous index and every kept build are checked against ``--keys`` too,
so a key stays listed while anything published uses it.

``countersign`` runs offline, on the maintainer's machine, with the release
key. ``--builds`` must hold each pending build, packed there with
``h7-server plugin pack <dir> --out DIR`` (packing is reproducible), so the
maintainer signs what they built, not what CI says. That h7-server must
come from the same commit as the run that wrote ``pending.json``: another
packer may give another hash, which ``countersign`` names. It adds the signatures
to ``plugins/signatures.toml``, which goes to ``staging`` in a pull request.

``verify`` checks a published folder the way H7 does (server/h7-server/src/
pkg/index.rs and engine.rs): the index signature, then each build's hash,
signature and tier, and the revocation feed's signature when the folder
has one (``revoked.json``, which devtools/registry/revoke.py writes after
``publish``). ``keygen`` makes a key and prints its ``keys.toml``
entry.

A key file holds the 32-byte ed25519 seed as hex. Ed25519 is RFC 8032's
reference algorithm in plain Python: the standard library has none, and CI
runs this with no packages installed. It is not constant time, which is
fine for signing on a CI runner or offline, never for a server.

Standard library only (Python 3.11+, for ``tomllib``).
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import os
import re
import secrets
import shutil
import sys
import tarfile
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import TextIO

# h7pkg (its semver) is in the repo's packaging/.
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "packaging"))

from h7pkg import semver  # noqa: E402

#: The index's format (server/plugins/host/src/packages/index.rs FORMAT).
FORMAT = 3
#: The index's file name (index.rs FILE); its signature is ``<name>.sig``.
INDEX_FILE = "marketplace.json"
#: The same bytes under the name H7 0.6.0 and older fetch (index.rs
#: OLD_FILE), published beside it until 0.6.2.
OLD_INDEX_FILE = "index.json"
#: What a whole-index signature covers: this, then the file's bytes.
INDEX_CONTEXT = b"h7-index\n"
#: The revocation feed (plugin API v3 spec 17.4), published beside the
#: index by devtools/registry/revoke.py; its signature is ``<name>.sig``.
FEED_FILE = "revoked.json"
#: What the feed's signature covers: this, then the file's bytes. Not the
#: index's, so an index signature never passes for a feed.
FEED_CONTEXT = b"h7-revoked\n"
TIERS = ("official", "verified", "community")
NAME = re.compile(r"^[a-z][a-z0-9-]{0,63}$")
SHA = re.compile(r"^[0-9a-f]{64}$")
COMMIT = re.compile(r"^[0-9a-f]{40}$")
ATTESTATION = re.compile(r"^[1-9][0-9]{0,19}$")


class SignError(Exception):
    """Something that stops a publish or a counter-signature."""


# ---------------------------------------------------------------- ed25519
# RFC 8032 section 5.1, in extended coordinates.

_P = 2**255 - 19
_L = 2**252 + 27742317777372353535851937790883648493
_D = -121665 * pow(121666, _P - 2, _P) % _P
_SQRT_M1 = pow(2, (_P - 1) // 4, _P)


def _recover_x(y: int, sign: int) -> int | None:
    if y >= _P:
        return None
    x2 = (y * y - 1) * pow(_D * y * y + 1, _P - 2, _P) % _P
    if x2 == 0:
        return None if sign else 0
    x = pow(x2, (_P + 3) // 8, _P)
    if (x * x - x2) % _P:
        x = x * _SQRT_M1 % _P
    if (x * x - x2) % _P:
        return None
    if (x & 1) != sign:
        x = _P - x
    return x


_GY = 4 * pow(5, _P - 2, _P) % _P
_GX = _recover_x(_GY, 0)
_G = (_GX, _GY, 1, _GX * _GY % _P)
_ZERO = (0, 1, 1, 0)


def _add(p, q):
    a = (p[1] - p[0]) * (q[1] - q[0]) % _P
    b = (p[1] + p[0]) * (q[1] + q[0]) % _P
    c = 2 * p[3] * q[3] * _D % _P
    d = 2 * p[2] * q[2] % _P
    e, f, g, h = b - a, d - c, d + c, b + a
    return (e * f % _P, g * h % _P, f * g % _P, e * h % _P)


def _mul(s: int, p):
    q = _ZERO
    while s > 0:
        if s & 1:
            q = _add(q, p)
        p = _add(p, p)
        s >>= 1
    return q


def _equal(p, q) -> bool:
    return (p[0] * q[2] - q[0] * p[2]) % _P == 0 and (p[1] * q[2] - q[1] * p[2]) % _P == 0


def _compress(p) -> bytes:
    zinv = pow(p[2], _P - 2, _P)
    x, y = p[0] * zinv % _P, p[1] * zinv % _P
    return int.to_bytes(y | ((x & 1) << 255), 32, "little")


def _decompress(data: bytes):
    if len(data) != 32:
        return None
    y = int.from_bytes(data, "little")
    sign = y >> 255
    y &= (1 << 255) - 1
    x = _recover_x(y, sign)
    return None if x is None else (x, y, 1, x * y % _P)


def _hash_int(*parts: bytes) -> int:
    return int.from_bytes(hashlib.sha512(b"".join(parts)).digest(), "little") % _L


def _expand(seed: bytes) -> tuple[int, bytes]:
    if len(seed) != 32:
        raise SignError("an ed25519 key is a 32-byte seed")
    h = hashlib.sha512(seed).digest()
    a = int.from_bytes(h[:32], "little")
    a &= (1 << 254) - 8
    a |= 1 << 254
    return a, h[32:]


def public_key(seed: bytes) -> bytes:
    """The 32-byte public key of a 32-byte seed."""
    a, _ = _expand(seed)
    return _compress(_mul(a, _G))


def sign(seed: bytes, message: bytes) -> bytes:
    """The 64-byte ed25519 signature of ``message``."""
    a, prefix = _expand(seed)
    public = _compress(_mul(a, _G))
    r = _hash_int(prefix, message)
    big_r = _compress(_mul(r, _G))
    s = (r + _hash_int(big_r, public, message) * a) % _L
    return big_r + int.to_bytes(s, 32, "little")


def verify(public: bytes, message: bytes, signature: bytes) -> bool:
    """Whether ``signature`` is ``public``'s signature of ``message``."""
    if len(public) != 32 or len(signature) != 64:
        return False
    a = _decompress(public)
    r = _decompress(signature[:32])
    if a is None or r is None:
        return False
    s = int.from_bytes(signature[32:], "little")
    if s >= _L:
        return False
    h = _hash_int(signature[:32], public, message)
    return _equal(_mul(s, _G), _add(r, _mul(h, a)))


# ---------------------------------------------------------------- keys


@dataclass(frozen=True)
class Key:
    id: str
    public: bytes
    tiers: tuple[str, ...]
    index: bool
    revoked: bool


def parse_keys(text: str) -> dict[str, Key]:
    """A ``keys.toml`` (server/plugins/host/src/packages/keys.toml), by key id."""
    try:
        data = tomllib.loads(text)
    except tomllib.TOMLDecodeError as e:
        raise SignError(f"keys.toml: {e}") from None
    keys: dict[str, Key] = {}
    raws = data.get("key", [])
    if not isinstance(raws, list) or not all(isinstance(raw, dict) for raw in raws):
        raise SignError("keys.toml: key is not a list of [[key]] tables")
    for raw in raws:
        if not isinstance(raw.get("id"), str):
            raise SignError("keys.toml: a [[key]] has no id")
        try:
            public = bytes.fromhex(raw["public"])
        except (KeyError, ValueError, TypeError):
            raise SignError(f"keys.toml: key {raw.get('id')} has no hex public key") from None
        if len(public) != 32:
            raise SignError(f"keys.toml: key {raw.get('id')} is not 32 bytes")
        tiers = raw.get("tiers", [])
        if not isinstance(tiers, list) or any(t not in TIERS for t in tiers):
            raise SignError(f"keys.toml: key {raw.get('id')} names an unknown tier")
        keys[raw["id"]] = Key(raw["id"], public, tuple(tiers), bool(raw.get("index")), bool(raw.get("revoked")))
    return keys


def read_keys(path: Path) -> dict[str, Key]:
    return parse_keys(path.read_text(encoding="utf-8"))


def usable(keys: dict[str, Key], key_id: str) -> Key | None:
    key = keys.get(key_id)
    return key if key and not key.revoked else None


def read_seed(text: str) -> bytes:
    try:
        seed = bytes.fromhex(text.strip())
    except ValueError:
        raise SignError("the key is not hex") from None
    if len(seed) != 32:
        raise SignError("the key is not a 32-byte ed25519 seed")
    return seed


def build_message(name: str, version: str, tier: str, sha256: str) -> bytes:
    """What a build's signature covers (pkg/engine.rs build_message)."""
    return f"h7-build\n{name}\n{version}\n{tier}\n{sha256}\n".encode()


def signed(keys: dict[str, Key], key_id: str, message: bytes, signature_hex: str) -> bool:
    key = usable(keys, key_id)
    try:
        signature = bytes.fromhex(signature_hex)
    except (ValueError, TypeError):
        return False
    return key is not None and verify(key.public, message, signature)


def build_problem(keys: dict[str, Key], name: str, version: str, build: dict, data: bytes) -> str | None:
    """Why H7 would refuse this build, or None (pkg/engine.rs verify)."""
    what = f"{name} {version}"
    if hashlib.sha256(data).hexdigest() != str(build.get("sha256", "")).lower():
        return f"{what}: the build does not match its hash"
    tier, key_id = build.get("tier"), build.get("key", "")
    message = build_message(name, version, str(tier), hashlib.sha256(data).hexdigest())
    if not signed(keys, key_id, message, str(build.get("signature", ""))):
        return f"{what}: the signature does not match (key {key_id})"
    if tier not in keys[key_id].tiers:
        return f"{what}: it claims tier {tier}, which key {key_id} may not sign"
    return None


def index_problem(keys: dict[str, Key], data: bytes, sig: bytes) -> str | None:
    """Why H7 would refuse this index, or None (pkg/index.rs verified)."""
    return _detached_problem(keys, INDEX_FILE, INDEX_CONTEXT, data, sig)


def feed_problem(keys: dict[str, Key], data: bytes, sig: bytes) -> str | None:
    """Why H7 would refuse this revocation feed's signature, or None. The
    feed is signed like the index, by a key that may sign the index."""
    return _detached_problem(keys, FEED_FILE, FEED_CONTEXT, data, sig)


def _detached_problem(keys: dict[str, Key], file: str, context: bytes, data: bytes, sig: bytes) -> str | None:
    try:
        detached = json.loads(sig)
        key_id, signature = detached["key"], detached["signature"]
    except (ValueError, KeyError, TypeError):
        return f"{file}.sig is malformed"
    key = usable(keys, key_id)
    if key is None:
        return f"{file}: key {key_id} is not trusted"
    if not key.index:
        return f"{file}: key {key_id} may not sign the index"
    if not signed(keys, key_id, context + data, signature):
        return f"{file}: the signature does not match"
    return None


def verify_dir(folder: Path, keys: dict[str, Key]) -> list[str]:
    """Every reason H7 would refuse the index in ``folder`` or a build in it."""
    try:
        data = (folder / INDEX_FILE).read_bytes()
        sig = (folder / f"{INDEX_FILE}.sig").read_bytes()
    except OSError as e:
        return [f"cannot read the index: {e}"]
    problems = [p for p in [index_problem(keys, data, sig)] if p]
    old = folder / OLD_INDEX_FILE
    if old.is_file():
        old_sig = folder / f"{OLD_INDEX_FILE}.sig"
        if old.read_bytes() != data or not old_sig.is_file() or old_sig.read_bytes() != sig:
            problems.append(f"{OLD_INDEX_FILE} or its signature is not the same as {INDEX_FILE}'s")
    feed = folder / FEED_FILE
    feed_sig = folder / f"{FEED_FILE}.sig"
    if feed.is_file():
        sig = feed_sig.read_bytes() if feed_sig.is_file() else b""
        problems += [p for p in [feed_problem(keys, feed.read_bytes(), sig)] if p]
    elif feed_sig.is_file():
        problems.append(f"{FEED_FILE}.sig is there without {FEED_FILE}")
    try:
        index = json.loads(data)
    except ValueError as e:
        return problems + [f"{INDEX_FILE} is not JSON: {e}"]
    if not isinstance(index, dict):
        return problems + [f"{INDEX_FILE} is not a JSON object"]
    if index.get("format") != FORMAT:
        problems.append(f"{INDEX_FILE}: format {index.get('format')}, not {FORMAT}")
    for name, plugin in sorted(index.get("plugins", {}).items()):
        for version, build in sorted(plugin.get("versions", {}).items()):
            sha = str(build.get("sha256", ""))
            path = folder / "builds" / f"{sha}.tar.gz"
            if not SHA.match(sha) or not path.is_file():
                problems.append(f"{name} {version}: no build {sha}.tar.gz")
                continue
            problem = build_problem(keys, name, version, build, path.read_bytes())
            if problem:
                problems.append(problem)
    return problems


# ---------------------------------------------------------------- services


# The 0.6 host's local tables: a manifest may still list them, and the host
# accepts any version (the local services in server/services/schema/local/;
# catalog::uses does not check their range).
LOCAL_KEYS = ("input", "tasks", "ui")
# What an H7 offers for a local key: any requirement matches it.
ANY_VERSION = "*"


@dataclass(frozen=True)
class Offer:
    """An H7's version and the service versions it offers, from its apis/."""

    version: str | None
    services: dict[str, str]

    @staticmethod
    def read(version: str | None, apis: Path | None, schema: Path | None = None) -> "Offer":
        """From ``schema`` (``server/services/schema/``) when it declares any
        service, else from ``apis``."""
        services = Offer.from_schema(schema)
        if services:
            return Offer(version, services)
        if apis is not None and apis.is_dir():
            for path in sorted(apis.glob("*/service.toml")):
                try:
                    data = tomllib.loads(path.read_text(encoding="utf-8"))
                except tomllib.TOMLDecodeError as e:
                    raise SignError(f"{path.parent.name}/service.toml: {e}") from None
                key = str(data.get("key", path.parent.name)).lower()
                if "version" in data:
                    services[key] = str(data["version"])
        return Offer(version, services)

    @staticmethod
    def from_schema(schema: Path | None) -> dict[str, str]:
        """The services a 0.6 schema folder declares (``[service]`` key and
        version of each ``*.toml``), plus ``LOCAL_KEYS``; empty without one."""
        services: dict[str, str] = {}
        if schema is None or not schema.is_dir():
            return services
        for path in sorted(schema.glob("*.toml")):
            try:
                data = tomllib.loads(path.read_text(encoding="utf-8"))
            except tomllib.TOMLDecodeError as e:
                raise SignError(f"schema/{path.name}: {e}") from None
            service = data.get("service")
            if isinstance(service, dict) and "key" in service and "version" in service:
                services[str(service["key"]).lower()] = str(service["version"])
        if services:
            for key in LOCAL_KEYS:
                services.setdefault(key, ANY_VERSION)
        return services

    @staticmethod
    def released(folder: Path | None) -> list["Offer"]:
        """Each stable H7 in ``folder``: ``<version>/apis/`` and, from 0.6,
        ``<version>/schema/``."""
        if folder is None or not folder.is_dir():
            return []
        return [Offer.read(d.name, d / "apis", d / "schema") for d in sorted(folder.iterdir()) if d.is_dir()]

    def missing(self, wanted: dict[str, str]) -> dict[str, str]:
        """The services in ``wanted`` (key: requirement) it cannot satisfy."""
        out = {}
        for key, req in wanted.items():
            have = self.services.get(key.lower())
            if have == ANY_VERSION:
                continue
            if have is None or not semver.Req.parse(req).matches(semver.Version.parse(have)):
                out[key] = req
        return out

    def short(self) -> str | None:
        if not self.version:
            return None
        v = semver.Version.parse(self.version)
        return f"{v.major}.{v.minor}"

    def newer_than(self, other: "Offer") -> bool:
        """Staging's version stays at the released one until Prepare
        release bumps it: then the next H7 has no version of its own yet."""
        if not self.version:
            return False
        if not other.version:
            return True
        return semver.Version.parse(self.version) > semver.Version.parse(other.version)


def build_manifest(data: bytes, what: str) -> dict:
    """The plugin.toml inside a build."""
    try:
        with tarfile.open(fileobj=io.BytesIO(gzip.decompress(data)), mode="r:") as tar:
            member = tar.extractfile("plugin.toml")
            text = member.read().decode("utf-8") if member else ""
    except (OSError, KeyError, tarfile.TarError, UnicodeDecodeError, EOFError) as e:
        raise SignError(f"{what}: cannot read plugin.toml from the build: {e}") from None
    try:
        return tomllib.loads(text)
    except tomllib.TOMLDecodeError as e:
        raise SignError(f"{what}: plugin.toml: {e}") from None


def build_contents(data: bytes, what: str) -> list[tuple]:
    """A build's files, without what packing adds (compression, headers'
    times and owners): two builds with the same contents install the same."""
    out = []
    try:
        with tarfile.open(fileobj=io.BytesIO(gzip.decompress(data)), mode="r:") as tar:
            for m in tar.getmembers():
                f = tar.extractfile(m) if m.isfile() else None
                out.append((m.name, m.type, m.mode & 0o111, m.linkname, f.read() if f else b""))
    except (OSError, tarfile.TarError, EOFError) as e:
        raise SignError(f"{what}: cannot read the build: {e}") from None
    return sorted(out)


#: What `h7-server plugin pack` leaves out of a plugin folder
#: (server/h7-server/src/plugin_cmd/pack.rs TOOL_FILES, at the top only,
#: and OS_FILES, at every level), and the files it packs with LF endings.
TOOL_FILES = (
    ".luaurc",
    ".vscode",
    ".gitignore",
    ".stylua.toml",
    "selene.toml",
    ".git",
    ".github",
    ".h7-types",
    ".h7-fork.toml",
    "types",
)
OS_FILES = (".DS_Store", "Thumbs.db", "desktop.ini")
TEXT_FILES = (".luau", ".toml", ".md", ".txt")


def source_files(folder: Path, what: str) -> dict[str, bytes]:
    """The files the packer reads from plugin folder ``folder``, as it
    packs them: by ``/``-separated path, text files with LF endings."""
    if not folder.is_dir() or folder.is_symlink():
        raise SignError(f"{what}: this commit has no folder plugins/{folder.name}/")
    out = {}
    for root, dirs, files in os.walk(folder):
        here = Path(root).relative_to(folder)
        top = here == Path(".")
        dirs[:] = [d for d in dirs if d not in OS_FILES and not (top and d in TOOL_FILES)]
        for name in files:
            if name in OS_FILES or (top and name in TOOL_FILES):
                continue
            path, rel = Path(root) / name, (here / name).as_posix()
            if path.is_symlink() or not path.is_file():
                raise SignError(f"{what}: plugins/{folder.name}/{rel} is not a regular file")
            data = path.read_bytes()
            out[rel] = data.replace(b"\r\n", b"\n") if rel.endswith(TEXT_FILES) else data
    return out


def _odd_header(data: bytes) -> str | None:
    """The first entry whose header the packer never writes: no ``ustar``
    magic, or a ustar prefix. H7 (tarball.rs path_of) reads the prefix
    only after the magic, Python's tarfile always: they could disagree on
    the path."""
    try:
        raw = gzip.decompress(data)
        with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as tar:
            members = tar.getmembers()
    except (OSError, tarfile.TarError, EOFError):
        return None  # build_contents reports it
    for m in members:
        header = raw[m.offset:m.offset + 512]
        if header[257:263] != b"ustar\0" or any(header[345:500]):
            return m.name
    return None


def source_problem(data: bytes, folder: Path, what: str) -> str | None:
    """Why a packed build is not what the packer makes of ``folder`` in
    this commit: the sign job trusts no file the pack job hands it."""
    want = source_files(folder, what)
    got: dict[str, bytes] = {}
    odd = _odd_header(data)
    if odd:
        return f"the build holds {odd} as no packer writes it"
    for name, kind, exec_bits, _, body in build_contents(data, what):
        if kind not in (tarfile.REGTYPE, tarfile.AREGTYPE) or exec_bits or name in got:
            return f"the build holds {name} as no packer writes it"
        got[name] = body
    extra = sorted(set(got) - set(want))
    missing = sorted(set(want) - set(got))
    changed = sorted(p for p in set(got) & set(want) if got[p] != want[p])
    parts = [f"{label} {', '.join(paths)}" for label, paths in
             (("adds", extra), ("lacks", missing), ("changes", changed)) if paths]
    if parts:
        return f"the build is not plugins/{folder.name}/ of this commit: it {'; '.join(parts)}"
    return None


def index_fields(manifest: dict, what: str) -> dict:
    """What the index lists for a build, from its plugin.toml as
    ``h7-server plugin publish --dry-run`` reads it (pack.rs index_entry)."""
    description = manifest.get("description", "")
    categories = manifest.get("keywords", [])
    h7 = manifest.get("h7", {})
    deps = manifest.get("dependencies", {})
    if not isinstance(description, str) or not isinstance(h7, dict) or not isinstance(deps, dict):
        raise SignError(f"{what}: plugin.toml's description, [h7] or [dependencies] is malformed")
    if not isinstance(categories, list) or not all(isinstance(c, str) for c in categories):
        raise SignError(f"{what}: plugin.toml's keywords is not a list of strings")
    try:
        h7_min = h7.get("min")
        req = f">={semver.Version.parse(h7_min)}" if h7_min is not None else "*"
        dependencies = {}
        for dep, spec in deps.items():
            if isinstance(spec, dict) and spec.get("optional") is True:
                continue
            dependencies[dep] = str(semver.Req.parse(spec.get("version") if isinstance(spec, dict) else spec))
    except semver.SemverError as e:
        raise SignError(f"{what}: plugin.toml: {e}") from None
    return {"description": description, "categories": categories, "h7": req, "dependencies": dependencies}


def build_services(data: bytes, what: str) -> dict[str, str]:
    """The ``[services]`` of the plugin.toml inside a build: key: requirement."""
    return services_of(build_manifest(data, what), what)


def services_of(manifest: dict, what: str) -> dict[str, str]:
    """A plugin.toml's ``[services]``: key: requirement."""
    services = manifest.get("services", {})
    if not isinstance(services, dict):
        raise SignError(f"{what}: [services] is not a table")
    out = {}
    for key, spec in services.items():
        req = spec.get("version") if isinstance(spec, dict) else spec
        if not isinstance(req, str):
            raise SignError(f"{what}: service {key} has no version")
        try:
            semver.Req.parse(req)
        except semver.SemverError as e:
            raise SignError(f"{what}: service {key}: {e}") from None
        out[key] = req
    return out


def _strings(value, what: str) -> list[str]:
    if not isinstance(value, list) or not all(isinstance(v, str) for v in value):
        raise SignError(f"{what} is not a list of strings")
    return value


def grants_of(manifest: dict, what: str) -> dict:
    """What a plugin.toml declares, as the index carries it for the install
    prompt (pkg/prompt.rs Grants): each service's scopes, parameters and
    reason, and each ``[tools.<name>]``. H7 refuses a build without it.

    The secrets service also lists its ``secret = true`` settings as a
    ``settings`` parameter (empty when there are none): with none the
    prompt shows it as a basic service that only scrubs text, as the
    consent record treats it (plugins_v2/consent.rs needs_consent_in)."""
    services = {}
    for key, spec in manifest.get("services", {}).items():
        grant: dict = {}
        if isinstance(spec, dict):
            for field, value in spec.items():
                where = f"{what}: service {key} {field}"
                if field == "version":
                    continue
                if field == "why":
                    if not isinstance(value, str):
                        raise SignError(f"{where} is not text")
                    grant["why"] = value
                elif field == "scopes":
                    grant["scopes"] = _strings(value, where)
                else:
                    grant.setdefault("params", {})[field] = _strings(value, where)
        if key.lower() == "secrets":
            if "settings" in grant.get("params", {}):
                raise SignError(f"{what}: service {key} settings is not a parameter of Secrets")
            grant.setdefault("params", {})["settings"] = secret_settings(manifest, what)
        services[key] = grant
    tools = manifest.get("tools", {})
    if not isinstance(tools, dict) or not all(isinstance(t, dict) for t in tools.values()):
        raise SignError(f"{what}: [tools] is not a table of tables")
    out_tools = {}
    for name, tool in tools.items():
        read_only = tool.get("read_only", False)
        if not isinstance(read_only, bool):
            raise SignError(f"{what}: tool {name} read_only is not true or false")
        out_tools[name] = {"read_only": read_only}
    if out_tools and not any(k.lower() == "tools" for k in services):
        raise SignError(f"{what}: it declares [tools] but not the tools service, so H7 would refuse it")
    return {"services": services, "tools": out_tools}


def secret_settings(manifest: dict, what: str) -> list[str]:
    """The keys of a plugin.toml's ``secret = true`` settings, sorted."""
    settings = manifest.get("settings", {})
    if not isinstance(settings, dict):
        raise SignError(f"{what}: [settings] is not a table")
    return sorted(k for k, s in settings.items() if isinstance(s, dict) and s.get("secret") is True)


def services_floor(services: dict[str, str], stable: "Offer", released: list["Offer"]) -> semver.Version:
    """The oldest stable H7 from which every stable release up to ``stable``
    offers ``services``. ``stable`` must offer them."""
    top = semver.Version.parse(stable.version)
    offers = {top: stable}
    for offer in released:
        v = semver.Version.parse(offer.version)
        if v < top and not v.pre:
            offers[v] = offer
    floor = top
    for v in sorted(offers, reverse=True):
        if offers[v].missing(services):
            break
        floor = v
    return floor


def h7_range(req: str, services: dict[str, str], stable: "Offer", what: str, released: list["Offer"] = ()) -> str:
    """``req`` (the manifest's ``h7``), raised so that no stable H7 that
    lacks ``services`` is in range (see services_floor). H7 does not check
    services itself (pkg/index.rs Build.services)."""
    if not services:
        return req
    if not stable.version:
        raise SignError(f"{what} uses services, so --stable-version is needed to set its h7 range")
    return raise_floor(req, services_floor(services, stable, list(released)))


def raise_floor(req: str, floor: semver.Version) -> str:
    """``req`` with no H7 older than ``floor`` in range."""
    text = req.strip()
    if text in ("", "*"):
        return f">={floor}"
    m = re.fullmatch(r">=\s*(\S+)", text)
    if m:
        return text if semver.Version.parse(m.group(1)) >= floor else f">={floor}"
    low = floor_of(text)
    if low is not None and low >= floor:
        return text
    out = f"{text}, >={floor}"
    semver.Req.parse(out)
    return out


def floor_of(req: str) -> semver.Version | None:
    """The oldest H7 an index ``h7`` range can allow, None for no floor.
    A ``>`` bound counts as its version: close enough for a floor."""
    low = None
    for c in semver.Req.parse(req).comparators:
        if c.op in (">=", ">", "=", "^", "~", "*"):
            v = semver.Version.parse(f"{c.major}.{c.minor or 0}.{c.patch or 0}" + (f"-{c.pre}" if c.pre else ""))
            low = v if low is None or v > low else low
    return low


# ---------------------------------------------------------------- publish


def provenance(attestation: str | None, commit: str | None) -> dict[str, str]:
    """The provenance keys of each build this run publishes: none without
    an attestation, else its id and the commit."""
    if not attestation and not commit:
        return {}
    if not attestation or not commit:
        raise SignError("--attestation and --commit go together")
    if not ATTESTATION.match(attestation):
        raise SignError(f"--attestation {attestation!r} is not an attestation id")
    if not COMMIT.match(commit):
        raise SignError(f"--commit {commit!r} is not a full commit hash")
    return {"attestation": attestation, "commit": commit}


def read_scans(path: Path | None) -> dict[str, str] | None:
    """``devtools/registry/scan.py run``'s results file: name: ``passed``
    or ``failed: <reason>``."""
    if path is None:
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except ValueError as e:
        raise SignError(f"{path} is not a scan results file: {e}") from None
    if not isinstance(data, dict) or not all(
        isinstance(v, str) and (v == "passed" or v.startswith("failed: ")) for v in data.values()
    ):
        raise SignError(f"{path} is not a scan results file")
    return data


#: devtools/registry: compat.py reads the matrix and quality.py works out
#: the quality tier, for build_index.py too.
REGISTRY_TOOLS = Path(__file__).resolve().parents[1] / "registry"


def read_compat(path: Path | None) -> dict | None:
    """The compat matrix (``compat.json``), checked, None without one."""
    if path is None:
        return None
    sys.path.insert(0, str(REGISTRY_TOOLS))
    import compat

    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        compat.works_with(data)
    except (OSError, ValueError, compat.CompatError) as e:
        raise SignError(f"{path.name} is not a compat matrix: {e}") from None
    return data


def quality_of(folder: Path, manifest: dict, matrix: dict | None, name: str, version: str) -> str | None:
    """The quality tier of the build from ``folder``, as build_index.py
    works it out: ``matrix`` is :func:`read_compat`'s result."""
    sys.path.insert(0, str(REGISTRY_TOOLS))
    import quality

    results = ((matrix or {}).get("plugins") or {}).get(name) or {}
    results = results.get(version) if isinstance(results, dict) else None
    return quality.tier(quality.checks(folder, manifest, results if isinstance(results, dict) else None))


def _registry(path: Path) -> dict[str, dict]:
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as e:
        raise SignError(f"{path.name}: {e}") from None
    return data.get("plugins", {})


def _tier(entry: dict) -> str:
    if entry.get("tier") == "official":
        return "official"
    return "verified" if entry.get("verified") is True else "community"


COUNTER_FIELDS = ("name", "version", "sha256", "key", "signature")


def _counter_signatures(path: Path | None) -> dict[tuple[str, str, str], dict]:
    if path is None or not path.is_file():
        return {}
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except tomllib.TOMLDecodeError as e:
        raise SignError(f"{path.name}: {e}") from None
    builds = data.get("build", [])
    if not isinstance(builds, list):
        raise SignError(f"{path.name}: build is not a list of [[build]] tables")
    out = {}
    for b in builds:
        bad = [f for f in COUNTER_FIELDS if not isinstance(b, dict) or not isinstance(b.get(f), str)]
        if bad:
            raise SignError(f"{path.name}: a [[build]] is malformed (no {', '.join(bad)})")
        out[(b["name"], b["version"], b["sha256"].lower())] = b
    return out


def _counter_signed(keys: dict[str, Key], found: dict, tier: str, message: bytes) -> bool:
    """An offline counter-signature that ``keys`` accepts for ``tier``."""
    key = usable(keys, found["key"])
    return key is not None and tier in key.tiers and signed(keys, found["key"], message, found["signature"])


def _signer(keys: dict[str, Key], key_id: str, seed: bytes) -> Key:
    key = usable(keys, key_id)
    if key is None:
        raise SignError(f"key {key_id} is not in keys.toml or is revoked")
    if key.public != public_key(seed):
        raise SignError(f"key {key_id} in keys.toml is not this key")
    return key


def _trusted_by_stable(stable_keys: dict[str, Key] | None, ci: Key) -> None:
    """Installed H7s trust only the keys.toml they were built with: the
    CI key must be in the latest stable H7's too."""
    if stable_keys is None:
        return
    key = usable(stable_keys, ci.id)
    if key is None or key.public != ci.public:
        raise SignError(f"key {ci.id} is not in the stable H7's keys.toml or is revoked there")
    if not key.index:
        raise SignError(f"key {ci.id} may not sign the index in the stable H7's keys.toml")
    lost = [t for t in ci.tiers if t not in key.tiers]
    if lost:
        raise SignError(f"key {ci.id} may not sign {', '.join(lost)} builds in the stable H7's keys.toml")


def publish(
    *,
    packed: Path,
    sources: Path,
    registry: Path,
    signatures: Path | None,
    previous: Path | None,
    keys: dict[str, Key],
    key_id: str,
    seed: bytes,
    stable: Offer,
    next: Offer,
    out: Path,
    released: list[Offer] = (),
    stable_keys: dict[str, Key] | None = None,
    built: dict[str, str] | None = None,
    scans: dict[str, str] | None = None,
    compat: dict | None = None,
) -> dict:
    """Writes the signed index, its signature, its builds and
    ``pending.json`` to ``out``; returns what was published and held.
    ``sources`` is this commit's ``plugins/``: each packed build must hold
    exactly its folder's files. ``stable_keys`` is the latest stable H7's
    keys.toml, None if it has none. ``built`` is :func:`provenance`'s
    keys, added to each build this run publishes. ``scans`` is
    :func:`read_scans`' result, None to publish without a scan. ``compat``
    is :func:`read_compat`'s result, None to leave ``works_with`` as it was
    and to work out ``quality`` without the compat check."""
    ci = _signer(keys, key_id, seed)
    if not ci.index:
        raise SignError(f"key {key_id} may not sign the index")
    _trusted_by_stable(stable_keys, ci)
    plugins = _registry(registry)
    counter = _counter_signatures(signatures)
    index: dict = {"format": FORMAT, "plugins": {}}
    old_builds = None
    name = INDEX_FILE if previous is not None and (previous / INDEX_FILE).is_file() else OLD_INDEX_FILE
    if previous is not None and (previous / name).is_file():
        data = (previous / name).read_bytes()
        sig = (previous / f"{name}.sig").read_bytes() if (previous / f"{name}.sig").is_file() else b""
        problem = index_problem(keys, data, sig)
        if problem:
            raise SignError(f"the published index does not verify: {problem}{_unlisted(keys, _sig_key(sig))}")
        index = json.loads(data)
        index.pop("held", None)
        old_builds = previous / "builds"
    if out.exists() and any(out.iterdir()):
        raise SignError(f"{out} is not empty")
    (out / "builds").mkdir(parents=True, exist_ok=True)

    held: dict[str, dict] = {}
    pending: list[dict] = []
    fresh: list[tuple[str, str, dict, bytes]] = []  # name, version, fields, build
    report: dict[str, list[str]] = {"published": [], "held": [], "broken": [], "skipped": []}

    # What was published stays, as long as H7 still accepts it.
    for name, plugin in index["plugins"].items():
        for version, build in plugin["versions"].items():
            sha = build["sha256"].lower()
            path = old_builds / f"{sha}.tar.gz" if old_builds else None
            if path is None or not path.is_file():
                raise SignError(f"{name} {version}: the published build {sha}.tar.gz is missing")
            data = path.read_bytes()
            problem = build_problem(keys, name, version, build, data)
            if problem:
                raise SignError(f"the published index does not verify: {problem}{_unlisted(keys, build.get('key'))}")
            if build.get("grants") is None:
                # H7 refuses a build the index lists no grants for.
                build["grants"] = grants_of(build_manifest(data, f"{name} {version}"), f"{name} {version}")
            shutil.copyfile(path, out / "builds" / path.name)

    for folder in sorted(p for p in packed.iterdir() if p.is_dir()):
        try:
            one = json.loads((folder / INDEX_FILE).read_text(encoding="utf-8"))
            ((name, entry),) = one["plugins"].items()
            ((version, build),) = entry["versions"].items()
            sha = build["sha256"].lower()
        except (ValueError, KeyError, TypeError, AttributeError) as e:
            raise SignError(f"{folder.name}/{INDEX_FILE} is not a packed plugin: {e}") from None
        what = f"{name} {version}"
        if not NAME.match(name):
            raise SignError(f"{name!r} is not a plugin name")
        if name not in plugins or "removed" in plugins[name]:
            removed = name in plugins
            if name in index["plugins"]:
                # The pack job packs every plugins/*/ folder, so a removed
                # plugin's folder may still be there: skip it so the yank
                # pass still yanks the published versions.
                why = "was removed from" if removed else "has no entry in"
                report["skipped"].append(f"{what}: {name} {why} {registry.name}; delete plugins/{name}")
                continue
            if removed:
                raise SignError(f"{name} was removed from {registry.name} and was never published")
            raise SignError(f"{name} has no entry in {registry.name}")
        data = (folder / "builds" / f"{sha}.tar.gz").read_bytes()
        if hashlib.sha256(data).hexdigest() != sha:
            raise SignError(f"{what}: the packed build does not match its hash")
        # The packed index and build come from the pack job, which runs
        # cargo: only the files of this commit are signed, and the index
        # lists only what their plugin.toml says.
        problem = source_problem(data, sources / name, what)
        if problem:
            raise SignError(f"{what}: {problem}")
        manifest = build_manifest(data, what)
        try:
            same = manifest.get("name") == name and str(semver.Version.parse(manifest.get("version"))) == version
        except semver.SemverError:
            same = False
        if not same:
            raise SignError(f"{what}: its plugin.toml names {manifest.get('name')} {manifest.get('version')}")
        known = index["plugins"].get(name, {}).get("versions", {}).get(version)
        if known is not None:
            old = known["sha256"].lower()
            # A new packer (another zlib, other tar headers) may pack the
            # same files to another hash: the published build stays.
            if old != sha and build_contents(data, what) != build_contents(
                (out / "builds" / f"{old}.tar.gz").read_bytes(), what
            ):
                raise SignError(f"{what} is already published with other contents; bump its version")
            continue
        if scans is not None:
            result = scans.get(name)
            if result is None:
                raise SignError(f"{what}: the scan has no result for it")
            if result != "passed":
                held[name] = {"version": version, "waits_for": "a passing scan", "scan": result}
                report["held"].append(f"{what}: its scan {result}")
                continue
        services = services_of(manifest, what)
        fields = index_fields(manifest, what)
        gone = None
        for dep, req in fields["dependencies"].items():
            if dep not in plugins or "removed" in plugins[dep]:
                if dep not in index["plugins"]:
                    # Never published, and no later run can publish it:
                    # refused, not held.
                    raise SignError(f"{what} needs {dep}, which has no entry in {registry.name}")
                # Published, then removed: holding it lets this run yank
                # the removed plugin.
                gone = (dep, req)
                break
        if gone is not None:
            dep, req = gone
            held[name] = {"version": version, "waits_for": f"{dep}, which was removed", "dependencies": {dep: req}}
            report["held"].append(f"{what}: needs {dep}, which was removed from {registry.name}; drop the dependency")
            continue
        grants = grants_of(manifest, what)
        if build.get("grants") is not None and build["grants"] != grants:
            raise SignError(f"{what}: the packed index's grants differ from its plugin.toml")
        tier = _tier(plugins[name])
        message = build_message(name, version, tier, sha)
        found = counter.get((name, version, sha)) if tier == "official" else None
        if tier == "official" and found is None:
            # Signed for another hash: the packer's output changed since.
            others = sorted(s for (n, v, s) in counter if (n, v) == (name, version))
            repacked = (
                f" (counter-signed for {', '.join(others)}, but this commit packs it to {sha}:"
                " counter-sign it again)"
                if others
                else ""
            )
        else:
            repacked = ""
        missing = stable.missing(services)
        if missing:
            if next.missing(services):
                waits = "a later H7"
            elif next.newer_than(stable):
                waits = f"H7 {next.short()}"
            else:
                waits = "the next H7"
            held[name] = {"version": version, "waits_for": waits, "services": missing}
            needs = ", ".join(f"{k} {v}" for k, v in missing.items())
            line = f"{what}: waits for {waits} ({needs})"
            if tier == "official" and found is not None and not _counter_signed(keys, found, tier, message):
                # Checked now, not on release day: the H7 that releases it
                # is built with this keys.toml.
                repacked = (
                    f" (its counter-signature with key {found['key']} does not verify:"
                    " counter-sign it again)"
                )
                found = None
            if tier == "official" and found is None:
                # Counter-signed before the release, it is published by the
                # first run after it.
                pending.append({"name": name, "version": version, "tier": tier, "sha256": sha})
                line += " and for counter-signing" + repacked
            report["held"].append(line)
            continue
        if tier == "official":
            if found is not None and not _counter_signed(keys, found, tier, message):
                # Held, not fatal: a revoked key or a typo must not stop
                # other plugins' builds, yanks and removals.
                repacked = (
                    f" (its counter-signature with key {found['key']} does not verify:"
                    " counter-sign it again)"
                )
                found = None
            if found is None:
                held[name] = {"version": version, "waits_for": "counter-signing"}
                pending.append({"name": name, "version": version, "tier": tier, "sha256": sha})
                report["held"].append(f"{what}: waits for counter-signing{repacked}")
                continue
            key = usable(keys, found["key"])
            stable_key = usable(stable_keys, found["key"]) if stable_keys is not None else key
            if stable_key is None or stable_key.public != key.public or tier not in stable_key.tiers:
                # A new release key reaches installed H7s only with a release.
                waits = f"an H7 that trusts key {found['key']}"
                held[name] = {"version": version, "waits_for": waits}
                report["held"].append(f"{what}: waits for {waits}")
                continue
            key_used, signature = found["key"], found["signature"]
        else:
            if tier not in ci.tiers:
                raise SignError(f"key {key_id} may not sign {tier} builds")
            key_used, signature = key_id, sign(seed, message).hex()
        tier_reached = quality_of(sources / name, manifest, compat, name, version)
        plugin = index["plugins"].setdefault(name, {"versions": {}})
        plugin["versions"][version] = {
            "tier": tier,
            "sha256": sha,
            "key": key_used,
            "signature": signature,
            "h7": h7_range(fields["h7"], services, stable, what, released),
            "dependencies": fields["dependencies"],
            "services": services,
            "grants": grants,
            **(built or {}),
            **({"scan": "passed"} if scans is not None else {}),
            **({"quality": tier_reached} if tier_reached else {}),
        }
        fresh.append((name, version, fields, data))

    _check_dependencies(index, fresh, plugins, held, report)
    for name, version, fields, data in fresh:
        plugin = index["plugins"][name]
        plugin["description"] = fields["description"]
        plugin["categories"] = fields["categories"]
        (out / "builds" / f"{plugin['versions'][version]['sha256']}.tar.gz").write_bytes(data)
        report["published"].append(f"{name} {version}")

    for name, plugin in index["plugins"].items():
        entry = plugins.get(name)
        if entry is None or "removed" in entry:
            # A removed or deleted entry lists no yanks, and H7 has no
            # removed field: yank every published version so none installs.
            yanked = list(plugin["versions"])
        else:
            yanked = entry.get("yanked", {})
        listed = [v for v in yanked if v in plugin["versions"]]
        plugin["yanked"] = sorted(listed, key=semver.Version.parse)
        if not plugin["yanked"]:
            del plugin["yanked"]
        # The first H7 it does not start on, and why (contract spec 9.3),
        # as build_index.py writes them. H7 hides it from that H7 on.
        for key in ("incompatible", "reason"):
            value = entry.get(key) if entry is not None and "incompatible" in entry else None
            if isinstance(value, str):
                plugin[key] = value
            else:
                plugin.pop(key, None)
    if compat is not None:
        sys.path.insert(0, str(REGISTRY_TOOLS))
        import compat as compat_matrix

        _works_with(index, compat_matrix.works_with(compat))
    _raise_floors(index)
    _narrow(index, plugins)
    _check_published(index, report)
    if held:
        index["held"] = held

    text = (json.dumps(index, indent=2, sort_keys=True, ensure_ascii=False) + "\n").encode()
    detached = {"key": key_id, "signature": sign(seed, INDEX_CONTEXT + text).hex()}
    for file in (INDEX_FILE, OLD_INDEX_FILE):
        (out / file).write_bytes(text)
        (out / f"{file}.sig").write_text(json.dumps(detached) + "\n", encoding="utf-8", newline="\n")
    (out / "pending.json").write_text(json.dumps(pending, indent=2) + "\n", encoding="utf-8", newline="\n")
    problems = verify_dir(out, keys)
    if problems:
        raise SignError("the new index does not verify: " + "; ".join(problems))
    return report


def _check_dependencies(index: dict, fresh: list, plugins: dict, held: dict, report: dict) -> None:
    """Holds each new build in ``fresh`` (removing it from ``index`` and
    ``fresh``) while no unyanked version in ``index`` matches one of its
    dependencies: H7's resolver does not backtrack, so it would pick the
    build and fail. Repeats until nothing changes, as one hold can strand
    another build."""
    changed = True
    while changed:
        changed = False
        for item in list(fresh):
            name, version, _, _ = item
            build = index["plugins"][name]["versions"][version]
            lacking = None
            for dep, req in build["dependencies"].items():
                yanked = plugins[dep].get("yanked", {})
                versions = index["plugins"].get(dep, {}).get("versions", {})
                if not any(
                    v not in yanked and semver.Req.parse(req).matches(semver.Version.parse(v)) for v in versions
                ):
                    lacking = (dep, req)
                    break
            if lacking is None:
                continue
            dep, req = lacking
            other = held.get(dep)
            if other is not None and semver.Req.parse(req).matches(semver.Version.parse(other["version"])):
                waits = other["waits_for"]
                why = f"needs {dep} {req}; {dep} {other['version']} waits for {waits}"
            else:
                waits = f"{dep} {req}"
                why = f"no published version of {dep} matches {req}"
            held[name] = {"version": version, "waits_for": waits, "dependencies": {dep: req}}
            report["held"].append(f"{name} {version}: waits for {waits} ({why})")
            fresh.remove(item)
            del index["plugins"][name]["versions"][version]
            if not index["plugins"][name]["versions"]:
                del index["plugins"][name]
            changed = True


def _works_with(index: dict, compat: dict[str, dict[str, list[str]]]) -> None:
    """Sets ``works_with`` on each version ``compat`` lists, published or
    new. The others keep what they had."""
    for name, plugin in index["plugins"].items():
        for version, build in plugin["versions"].items():
            passed = compat.get(name, {}).get(version)
            if passed is not None:
                build["works_with"] = passed


def _raise_floors(index: dict) -> None:
    """Gives each unyanked build the lowest h7 floor among the unyanked
    versions that match each of its dependencies, so an older H7 does not
    pick it over a version it can install. Runs on kept builds too: a yank
    can leave only dependency versions that need a newer H7. The h7 range
    is not in the build's signed message, so it can change in place.
    Each run raises from the range the build was published with, kept in
    ``h7_base`` while it differs (H7 ignores the field), so a floor falls
    again when an unyank or a new dependency version allows it.
    Repeats until nothing changes, as one raise can raise another."""
    bases = []
    for plugin in index["plugins"].values():
        for build in plugin["versions"].values():
            build["h7"] = build.pop("h7_base", build["h7"])
            bases.append((build, build["h7"]))
    changed = True
    while changed:
        changed = False
        for plugin in index["plugins"].values():
            for version, build in plugin["versions"].items():
                if version in plugin.get("yanked", []):
                    continue
                h7 = build["h7"]
                for dep, req in build["dependencies"].items():
                    other = index["plugins"].get(dep, {})
                    floors = [
                        floor_of(b["h7"])
                        for v, b in other.get("versions", {}).items()
                        if v not in other.get("yanked", []) and semver.Req.parse(req).matches(semver.Version.parse(v))
                    ]
                    if floors and all(f is not None for f in floors):
                        h7 = raise_floor(h7, min(floors))
                if h7 != build["h7"]:
                    build["h7"] = h7
                    changed = True
    for build, base in bases:
        if build["h7"] != base:
            build["h7_base"] = base


def _narrow(index: dict, plugins: dict) -> None:
    """Narrows each build of a plugin whose registry.toml entry sets ``h7``
    to that range. Runs after :func:`_raise_floors`, on kept builds too, and
    keeps the range the build had in ``h7_base`` the same way, so the next
    run starts from it and dropping ``h7`` widens the builds again."""
    for name, plugin in index["plugins"].items():
        entry = plugins.get(name)
        h7 = entry.get("h7") if isinstance(entry, dict) else None
        if h7 is None:
            continue
        try:
            semver.Req.parse(h7)
        except (semver.SemverError, TypeError, AttributeError):
            raise SignError(f"registry.toml: [plugins.{name}] h7 {h7!r} is not an H7 version range") from None
        for build in plugin["versions"].values():
            base = build.get("h7_base", build["h7"])
            text = build["h7"].strip()
            build["h7"] = h7 if text in ("", "*") else f"{text}, {h7}"
            semver.Req.parse(build["h7"])
            if build["h7"] != base:
                build["h7_base"] = base


def _check_published(index: dict, report: dict) -> None:
    """Reports each unyanked published version that no longer installs: a
    yank or a removal left no unyanked version matching one of its
    dependencies. It is not yanked here: the owner decides whether to yank
    it or publish a matching dependency."""
    for name, plugin in sorted(index["plugins"].items()):
        for version, build in sorted(plugin["versions"].items()):
            if version in plugin.get("yanked", []):
                continue
            for dep, req in sorted(build["dependencies"].items()):
                other = index["plugins"].get(dep, {})
                if not any(
                    v not in other.get("yanked", []) and semver.Req.parse(req).matches(semver.Version.parse(v))
                    for v in other.get("versions", {})
                ):
                    report["broken"].append(
                        f"{name} {version}: no installable version of {dep} matches {req};"
                        f" yank it or publish a matching {dep}"
                    )


def _unlisted(keys: dict[str, Key], key_id: object) -> str:
    """Why a published index or build stopped verifying after a rotation:
    its key was dropped from keys.toml. Empty when the key is listed."""
    if not isinstance(key_id, str) or not key_id or key_id in keys:
        return ""
    return (
        f"; keys.toml no longer lists key {key_id}: keep a key listed while the published"
        " index or a published build uses it (docs/contributing/releasing.md, Rotation and compromise)"
    )


def _sig_key(sig: bytes) -> object:
    try:
        return json.loads(sig).get("key")
    except (ValueError, AttributeError):
        return None


# ---------------------------------------------------------------- countersign


def _not_packed(builds: Path, name: str, version: str, sha: str) -> str:
    """Why ``builds`` lacks a pending build: not packed, or packed to
    another hash by an h7-server other than the one the publish run used."""
    others = []
    for path in sorted(builds.glob("*.tar.gz")) if builds.is_dir() else []:
        try:
            manifest = build_manifest(path.read_bytes(), path.name)
        except SignError:
            continue
        if manifest.get("name") == name and manifest.get("version") == version:
            others.append(path.name.removesuffix(".tar.gz"))
    if not others:
        return f"no build {sha}.tar.gz in {builds}; pack it there first"
    return (
        f"the local pack gave {', '.join(others)}, but the publish run packed {sha}: build"
        " h7-server from the staging commit of the run that wrote pending.json and pack again"
    )


def countersign(
    *, pending: Path, builds: Path, seed: bytes, key_id: str, keys: dict[str, Key], signatures: Path
) -> list[str]:
    """Signs each pending official build found in ``builds`` with the
    release key and adds it to ``signatures``. Returns what it signed."""
    key = _signer(keys, key_id, seed)
    if "official" not in key.tiers:
        raise SignError(f"key {key_id} may not sign official builds")
    records = _counter_signatures(signatures)
    done = []
    for item in json.loads(pending.read_text(encoding="utf-8")):
        name, version, sha = item["name"], item["version"], item["sha256"].lower()
        what = f"{name} {version}"
        if not NAME.match(name) or not SHA.match(sha):
            raise SignError(f"{what}: the pending entry is malformed")
        semver.Version.parse(version)
        path = builds / f"{sha}.tar.gz"
        if not path.is_file():
            raise SignError(f"{what}: {_not_packed(builds, name, version, sha)}")
        if hashlib.sha256(path.read_bytes()).hexdigest() != sha:
            raise SignError(f"{what}: {path.name} does not match its hash")
        signature = sign(seed, build_message(name, version, "official", sha)).hex()
        records[(name, version, sha)] = {
            "name": name, "version": version, "sha256": sha, "key": key_id, "signature": signature,
        }
        done.append(what)
    lines = [
        "# Offline counter-signatures of Official builds (design spec 9.1), made",
        "# with `python devtools/plugins/sign_plugin.py countersign`. The plugins-publish job",
        "# adds each build to the index when its hash matches. Never edit by hand.",
    ]
    for _, record in sorted(records.items()):
        lines += ["", "[[build]]"]
        lines += [f'{k} = "{record[k]}"' for k in ("name", "version", "sha256", "key", "signature")]
    signatures.write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    return done


# ---------------------------------------------------------------- cli


def _seed(args) -> bytes:
    if args.key_env:
        value = os.environ.get(args.key_env, "")
        if not value:
            raise SignError(f"${args.key_env} is empty")
        return read_seed(value)
    return read_seed(Path(args.key_file).read_text(encoding="utf-8"))


def _key_args(p: argparse.ArgumentParser) -> None:
    p.add_argument("--keys", type=Path, required=True)
    p.add_argument("--key-id", required=True)
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument("--key-file")
    group.add_argument("--key-env")


def main(argv: list[str] | None = None, stdout: TextIO | None = None, stderr: TextIO | None = None) -> int:
    stdout, stderr = stdout or sys.stdout, stderr or sys.stderr
    parser = argparse.ArgumentParser(prog="sign_plugin.py", description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("publish")
    p.add_argument("--packed", type=Path, required=True)
    p.add_argument("--plugins", type=Path, required=True)
    p.add_argument("--registry", type=Path, required=True)
    p.add_argument("--signatures", type=Path)
    p.add_argument("--previous", type=Path)
    p.add_argument("--stable-version")
    p.add_argument("--stable-apis", type=Path)
    p.add_argument("--stable-schema", type=Path)
    p.add_argument("--next-version")
    p.add_argument("--next-apis", type=Path)
    p.add_argument("--next-schema", type=Path)
    p.add_argument("--released", type=Path)
    p.add_argument("--stable-keys", type=Path)
    p.add_argument("--attestation")
    p.add_argument("--commit")
    p.add_argument("--scan", type=Path)
    p.add_argument("--compat", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--summary", type=Path)
    _key_args(p)
    p = sub.add_parser("countersign")
    p.add_argument("--pending", type=Path, required=True)
    p.add_argument("--builds", type=Path, required=True)
    p.add_argument("--signatures", type=Path, required=True)
    _key_args(p)
    p = sub.add_parser("verify")
    p.add_argument("--dir", type=Path, required=True)
    p.add_argument("--keys", type=Path, required=True)
    p = sub.add_parser("keygen")
    p.add_argument("--id", required=True)
    p.add_argument("--tiers", required=True)
    p.add_argument("--index", action="store_true")
    p.add_argument("--out", type=Path, required=True)
    args = parser.parse_args(argv)
    try:
        if args.command == "publish":
            compat, compat_problem = None, None
            try:
                compat = read_compat(args.compat)
            except SignError as e:
                compat_problem = str(e)
            report = publish(
                packed=args.packed, sources=args.plugins, registry=args.registry, signatures=args.signatures,
                previous=args.previous, keys=read_keys(args.keys), key_id=args.key_id, seed=_seed(args),
                stable=Offer.read(args.stable_version, args.stable_apis, args.stable_schema),
                next=Offer.read(args.next_version, args.next_apis, args.next_schema), out=args.out,
                released=Offer.released(args.released),
                stable_keys=read_keys(args.stable_keys) if args.stable_keys else None,
                built=provenance(args.attestation, args.commit),
                scans=read_scans(args.scan),
                compat=compat,
            )
            lines = [f"- published {w}" for w in report["published"]]
            lines += [f"- held {w}" for w in report["held"]]
            lines += [f"- broken {w}" for w in report["broken"]]
            lines += [f"- skipped {w}" for w in report["skipped"]]
            lines = lines or ["- nothing new to publish"]
            if compat_problem:
                lines.append(f"- works_with not updated: {compat_problem}")
            text = "\n".join(lines)
            print(text, file=stdout)
            if args.summary:
                with args.summary.open("a", encoding="utf-8") as f:
                    f.write(f"### Plugin index\n\n{text}\n")
        elif args.command == "countersign":
            done = countersign(
                pending=args.pending, builds=args.builds, seed=_seed(args), key_id=args.key_id,
                keys=read_keys(args.keys), signatures=args.signatures,
            )
            print("\n".join(f"counter-signed {w}" for w in done) or "nothing pending", file=stdout)
        elif args.command == "verify":
            problems = verify_dir(args.dir, read_keys(args.keys))
            for problem in problems:
                print(problem, file=stderr)
            if problems:
                return 1
            print(f"{args.dir}: the index and every build verify", file=stdout)
        else:
            tiers = [t.strip() for t in args.tiers.split(",") if t.strip()]
            if not tiers or any(t not in TIERS for t in tiers):
                raise SignError(f"--tiers takes {', '.join(TIERS)}")
            if args.out.exists():
                raise SignError(f"{args.out} exists; a key is never overwritten")
            seed = secrets.token_bytes(32)
            fd = os.open(args.out, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(fd, "w", encoding="utf-8") as f:
                f.write(seed.hex() + "\n")
            print("[[key]]", file=stdout)
            print(f'id = "{args.id}"', file=stdout)
            print(f'public = "{public_key(seed).hex()}"', file=stdout)
            print("tiers = [" + ", ".join(f'"{t}"' for t in tiers) + "]", file=stdout)
            if args.index:
                print("index = true", file=stdout)
    except (SignError, OSError, semver.SemverError) as e:
        print(f"sign_plugin: {e}", file=stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
