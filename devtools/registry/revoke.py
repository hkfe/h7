#!/usr/bin/env python3
"""The signed revocation feed (plugin API v3 spec 17.4), registry half.

    python devtools/registry/revoke.py check SOURCE
    python devtools/registry/revoke.py publish --source FILE --keys FILE
        --key-id ID (--key-file FILE | --key-env NAME) --out DIR
        [--previous DIR] [--now TIME] [--summary FILE]

``SOURCE`` is ``plugins/revoked.toml``, the list a maintainer edits. Each
``[[revoked]]`` entry:

- ``name``: the plugin;
- ``versions``: the bad versions, a semver range (``">=1.0.0, <1.2.3"``);
- ``floor``: optional, the first safe version. The range must not
  match it;
- ``reason``: one line, shown to the person;
- ``action``: ``"disable"`` (H7 stops the plugin) or ``"warn"``;
- ``since``: the day it was revoked, a TOML date (``2026-12-30``).

``check`` reads the list and says what is wrong with it. CI runs it on
every pull request that touches ``plugins/``.

``publish`` runs in the plugins-publish job, after ``sign_plugin.py
publish`` wrote the index to ``--out``. It writes ``revoked.json`` and
``revoked.json.sig`` beside ``marketplace.json``:

    {"format": 1, "seq": 8, "published": "...", "expires": "...", "entries": [...]}

``seq`` is one higher than the feed in ``--previous`` (the last published
index folder), which must verify. With no previous feed it starts at the
publish time in Unix seconds, so a feed after a full re-sign (the
``plugin-index`` branch cleared) still has a higher ``seq`` than any feed
before it: H7 refuses a lower one. ``expires`` is 7 days after
``published``. The feed is signed like the index (with ``FEED_CONTEXT``
in place of the index's), by a key that may sign the index.

When the entries are the same as the previous feed's and it was
published less than 2 days ago, the previous feed is kept as it is, so
the branch does not change on every run. Otherwise a new one goes out.
The job runs every day, but not always at the same minute, so an
unchanged feed goes out again on the second or third day: it is never
more than 3 days old, and never less than 4 days from expiring.

Standard library only (Python 3.11+, for ``tomllib``).
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "devtools" / "plugins"))
sys.path.insert(0, str(ROOT / "packaging"))

import sign_plugin as sp  # noqa: E402
from h7pkg import semver  # noqa: E402

#: The feed's format. H7 refuses a format it does not know.
FORMAT = 1
ACTIONS = ("disable", "warn")
KEYS = {"name", "versions", "floor", "reason", "action", "since"}
REQUIRED = KEYS - {"floor"}
#: How long a feed is current after it is published.
EXPIRES = datetime.timedelta(days=7)
#: How old a feed may get before an unchanged one is published again.
#: Two days, not three: the daily run reaches this step at a different
#: time each day, so a feed kept until three days could last almost four.
REFRESH = datetime.timedelta(days=2)


class RevokeError(Exception):
    """A bad source list, or a feed that cannot be published."""


def read_source(path: Path) -> list[dict]:
    """The entries of ``plugins/revoked.toml``, in the feed's form."""
    try:
        data = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as e:
        raise RevokeError(f"{path}: {e}") from None
    extra = sorted(set(data) - {"revoked"})
    if extra:
        raise RevokeError(f"{path}: unknown key {extra[0]}; entries are [[revoked]] tables")
    raws = data.get("revoked", [])
    if not isinstance(raws, list) or not all(isinstance(raw, dict) for raw in raws):
        raise RevokeError(f"{path}: revoked is not a list of [[revoked]] tables")
    entries = [entry(raw, f"{path}: entry {i + 1}") for i, raw in enumerate(raws)]
    seen = set()
    for e in entries:
        key = (e["name"], e["versions"])
        if key in seen:
            raise RevokeError(f"{path}: {e['name']} {e['versions']} is listed twice")
        seen.add(key)
    return entries


def entry(raw: dict, where: str) -> dict:
    """One checked entry, as the feed lists it."""
    unknown = sorted(set(raw) - KEYS)
    if unknown:
        raise RevokeError(f"{where}: unknown key {unknown[0]}")
    missing = sorted(REQUIRED - set(raw))
    if missing:
        raise RevokeError(f"{where}: no {missing[0]}")
    name = raw["name"]
    if not isinstance(name, str) or not sp.NAME.match(name):
        raise RevokeError(f"{where}: name {name!r} is not a plugin name")
    where = f"{where} ({name})"
    versions = raw["versions"]
    try:
        req = semver.Req.parse(versions)
    except semver.SemverError as e:
        raise RevokeError(f"{where}: versions {versions!r} is not a semver range: {e}") from None
    out = {"name": name, "versions": versions}
    if "floor" in raw:
        floor = raw["floor"]
        try:
            version = semver.Version.parse(floor)
        except semver.SemverError as e:
            raise RevokeError(f"{where}: floor {floor!r} is not a version: {e}") from None
        if req.matches(version):
            raise RevokeError(f"{where}: floor {floor} is in the revoked range {versions}")
        out["floor"] = floor
    reason = raw["reason"]
    if not isinstance(reason, str) or not reason.strip() or "\n" in reason:
        raise RevokeError(f"{where}: reason is not one line of text")
    out["reason"] = reason.strip()
    if raw["action"] not in ACTIONS:
        raise RevokeError(f"{where}: action {raw['action']!r} is not one of {', '.join(ACTIONS)}")
    out["action"] = raw["action"]
    since = raw["since"]
    # tomllib gives a datetime (a date subclass) for a time: only a day is kept.
    if type(since) is not datetime.date:
        raise RevokeError(f"{where}: since is not a TOML date such as 2026-12-30")
    out["since"] = since.isoformat()
    return out


def stamp(t: datetime.datetime) -> str:
    return t.astimezone(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def parse_stamp(text: object) -> datetime.datetime | None:
    if not isinstance(text, str):
        return None
    try:
        return datetime.datetime.strptime(text, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=datetime.timezone.utc)
    except ValueError:
        return None


def render(feed: dict) -> bytes:
    return (json.dumps(feed, indent=2, ensure_ascii=False) + "\n").encode()


def read_previous(previous: Path | None, keys: dict[str, sp.Key]) -> tuple[bytes, bytes, dict] | None:
    """The last published feed, its signature and its contents, or None
    when none was published. One that does not verify stops the run."""
    if previous is None or not (previous / sp.FEED_FILE).is_file():
        return None
    data = (previous / sp.FEED_FILE).read_bytes()
    sig_path = previous / f"{sp.FEED_FILE}.sig"
    sig = sig_path.read_bytes() if sig_path.is_file() else b""
    problem = sp.feed_problem(keys, data, sig)
    if problem:
        raise RevokeError(f"the published feed does not verify: {problem}")
    try:
        feed = json.loads(data)
    except ValueError as e:
        raise RevokeError(f"the published feed is not JSON: {e}") from None
    seq = feed.get("seq") if isinstance(feed, dict) else None
    if type(seq) is not int or seq < 1:
        raise RevokeError("the published feed has no seq")
    return data, sig, feed


def publish(
    *,
    source: Path,
    previous: Path | None,
    keys: dict[str, sp.Key],
    key_id: str,
    seed: bytes,
    out: Path,
    now: datetime.datetime,
) -> dict:
    """Writes ``revoked.json`` and its signature to ``out``. Returns the
    feed and whether it is new (``False`` when the previous one is kept)."""
    entries = read_source(source)
    key = sp._signer(keys, key_id, seed)
    if not key.index:
        raise RevokeError(f"key {key_id} may not sign the index, so not the feed either")
    if (out / sp.FEED_FILE).exists():
        raise RevokeError(f"{out / sp.FEED_FILE} exists")
    out.mkdir(parents=True, exist_ok=True)
    last = read_previous(previous, keys)
    if last is not None:
        data, sig, feed = last
        published = parse_stamp(feed.get("published"))
        fresh = published is not None and published <= now < published + REFRESH
        if fresh and feed.get("format") == FORMAT and feed.get("entries") == entries:
            (out / sp.FEED_FILE).write_bytes(data)
            (out / f"{sp.FEED_FILE}.sig").write_bytes(sig)
            return {"feed": feed, "new": False}
        seq = feed["seq"] + 1
    else:
        seq = int(now.timestamp())
    feed = {
        "format": FORMAT,
        "seq": seq,
        "published": stamp(now),
        "expires": stamp(now + EXPIRES),
        "entries": entries,
    }
    data = render(feed)
    detached = {"key": key_id, "signature": sp.sign(seed, sp.FEED_CONTEXT + data).hex()}
    sig = (json.dumps(detached) + "\n").encode()
    problem = sp.feed_problem(keys, data, sig)
    if problem:
        raise RevokeError(f"the new feed does not verify: {problem}")
    (out / sp.FEED_FILE).write_bytes(data)
    (out / f"{sp.FEED_FILE}.sig").write_bytes(sig)
    return {"feed": feed, "new": True}


def _now(text: str | None) -> datetime.datetime:
    if text is None:
        return datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)
    t = parse_stamp(text)
    if t is None:
        raise RevokeError(f"--now {text!r} is not a time such as 2026-12-30T06:17:00Z")
    return t


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="revoke.py", description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("check")
    p.add_argument("source", type=Path)
    p = sub.add_parser("publish")
    p.add_argument("--source", type=Path, required=True)
    p.add_argument("--previous", type=Path)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--now")
    p.add_argument("--summary", type=Path)
    p.add_argument("--keys", type=Path, required=True)
    p.add_argument("--key-id", required=True)
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument("--key-file")
    group.add_argument("--key-env")
    args = parser.parse_args(argv)
    try:
        if args.command == "check":
            entries = read_source(args.source)
            print(f"{args.source}: {len(entries)} revoked")
            return 0
        if args.key_env:
            value = os.environ.get(args.key_env, "")
            if not value:
                raise RevokeError(f"${args.key_env} is empty")
            seed = sp.read_seed(value)
        else:
            seed = sp.read_seed(Path(args.key_file).read_text(encoding="utf-8"))
        result = publish(
            source=args.source, previous=args.previous, keys=sp.read_keys(args.keys), key_id=args.key_id,
            seed=seed, out=args.out, now=_now(args.now),
        )
        feed = result["feed"]
        what = "published" if result["new"] else "kept"
        text = f"- {what} seq {feed['seq']}, {len(feed['entries'])} revoked, expires {feed['expires']}"
        print(text)
        if args.summary:
            with args.summary.open("a", encoding="utf-8") as f:
                f.write(f"### Revocation feed\n\n{text}\n")
    except (RevokeError, sp.SignError, OSError) as e:
        print(f"revoke: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
