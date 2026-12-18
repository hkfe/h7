#!/usr/bin/env python3
"""Checks a snapshot report from a pull request's CI run and builds its
pull request comment. Standard library only.

It runs in `snap-comment.yml`, a privileged workflow (it can push the
`h7-snapshots` branch and comment), on files a pull request's CI run made:
nothing in them is trusted. Every check below fails closed.

    publish.py validate DIR --head-sha SHA
        DIR is the downloaded `snap-report` artefact: meta.json,
        summary.json and <scene>/{before,after,diff}.png. Exit 1 (and say
        why) unless every file is expected, every PNG is a small, well
        formed picture, the summary matches its schema and the files, and
        meta.json is for SHA.
    publish.py stage DIR --into CHECKOUT --pr N --sha7 X
        Copies the pictures into CHECKOUT/pr/N/X/<scene>/ and removes the
        pull request's older folders (pr/N/*), for an ordinary commit.
    publish.py comment DIR --pr N --sha7 X --base-url URL [--previous FILE]
        Prints the comment body. URL is where pr/N/X/ is served from. With
        no scene changed it prints nothing, unless FILE (the comment there
        now) is given: then a short "no UI changes" body.
    publish.py prune --into CHECKOUT --open N[,N...]
        Removes pr/<n>/ folders of pull requests not in the list.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import struct
import sys
import zlib
from pathlib import Path

MARKER = "<!-- h7-snap -->"
SCENE = re.compile(r"^[a-z0-9-]{1,40}$")
SHA = re.compile(r"^[0-9a-f]{40}$")
SHA7 = re.compile(r"^[0-9a-f]{7,12}$")
WHERE = re.compile(r"^(row \d+|rows \d+-\d+), (col \d+|cols \d+-\d+)$")
PICTURES = ("before.png", "after.png", "diff.png")
KINDS = {"added", "removed", "text", "style", "cursor"}
DIFFS = {"changed", "added", "removed", "resized"}

MAX_FILES = 60
MAX_PNG_BYTES = 2_000_000
MAX_SIDE = 4096
MAX_JSON_BYTES = 1_000_000
MAX_COMMENT = 60_000
OPEN_SCENES = 6
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"


class Invalid(Exception):
    pass


def check_png(path: Path) -> tuple[int, int]:
    """(width, height) of a small, plain PNG as h7-snap draws them;
    Invalid otherwise.

    Only IHDR, IDAT (one run of them) and IEND, each with a good CRC;
    8-bit RGB, not interlaced; no larger than MAX_SIDE either way; the
    image data inflates to exactly what the header says, and inflating
    stops at that size (no zip bombs); every row's filter is one PNG
    has (0-4)."""
    data = path.read_bytes()
    if len(data) > MAX_PNG_BYTES:
        raise Invalid(f"{path.name}: over {MAX_PNG_BYTES} bytes")
    if not data.startswith(PNG_SIGNATURE):
        raise Invalid(f"{path.name}: not a PNG")
    pos = len(PNG_SIGNATURE)
    chunks = []
    while pos < len(data):
        if pos + 12 > len(data):
            raise Invalid(f"{path.name}: a chunk is cut short")
        (length,) = struct.unpack(">I", data[pos : pos + 4])
        kind = data[pos + 4 : pos + 8]
        end = pos + 12 + length
        if end > len(data):
            raise Invalid(f"{path.name}: a chunk is cut short")
        body = data[pos + 8 : pos + 8 + length]
        (crc,) = struct.unpack(">I", data[pos + 8 + length : end])
        if zlib.crc32(kind + body) & 0xFFFFFFFF != crc:
            raise Invalid(f"{path.name}: bad CRC in {kind!r}")
        if kind not in (b"IHDR", b"IDAT", b"IEND"):
            raise Invalid(f"{path.name}: chunk {kind!r} is not allowed")
        chunks.append((kind, body))
        pos = end
        if kind == b"IEND":
            break
    if pos != len(data):
        raise Invalid(f"{path.name}: data after IEND")
    if not chunks or chunks[0][0] != b"IHDR" or chunks[-1][0] != b"IEND":
        raise Invalid(f"{path.name}: must start with IHDR and end with IEND")
    if [k for k, _ in chunks].count(b"IHDR") != 1 or chunks[-1][1]:
        raise Invalid(f"{path.name}: bad IHDR or IEND")
    ihdr = chunks[0][1]
    if len(ihdr) != 13:
        raise Invalid(f"{path.name}: bad IHDR")
    w, h, depth, colour, comp, filt, interlace = struct.unpack(">IIBBBBB", ihdr)
    if not (0 < w <= MAX_SIDE and 0 < h <= MAX_SIDE):
        raise Invalid(f"{path.name}: {w}x{h} is too large")
    if depth != 8 or colour != 2 or comp or filt or interlace:
        raise Invalid(f"{path.name}: only 8-bit RGB, non-interlaced pictures")
    channels = 3
    kinds = [k for k, _ in chunks]
    if len(kinds) < 3 or kinds[1:-1] != [b"IDAT"] * (len(kinds) - 2):
        raise Invalid(f"{path.name}: the image data must be one run of IDAT chunks")
    idat = b"".join(body for kind, body in chunks if kind == b"IDAT")
    expected = h * (1 + w * channels)
    inflater = zlib.decompressobj()
    try:
        raw = inflater.decompress(idat, expected + 1)
    except zlib.error as e:
        raise Invalid(f"{path.name}: image data does not inflate ({e})") from None
    if len(raw) != expected or inflater.unconsumed_tail or not inflater.eof:
        raise Invalid(f"{path.name}: image data is not {w}x{h}")
    row = 1 + w * channels
    if any(raw[y * row] > 4 for y in range(h)):
        raise Invalid(f"{path.name}: a row has an unknown filter")
    return w, h


def _string_list(value, what: str, limit: int = 200) -> list[str]:
    if not isinstance(value, list) or len(value) > limit:
        raise Invalid(f"{what}: not a list of at most {limit}")
    for s in value:
        if not isinstance(s, str) or len(s) > 2000:
            raise Invalid(f"{what}: not a short string")
    return value


def _int(value, what: str, top: int = 10_000) -> int:
    if not isinstance(value, int) or isinstance(value, bool) or not 0 <= value <= top:
        raise Invalid(f"{what}: not a number from 0 to {top}")
    return value


def check_summary(summary) -> None:
    """summary.json v1, as h7-snap report writes it."""
    if not isinstance(summary, dict) or summary.get("v") != 1:
        raise Invalid("summary.json: not version 1")
    _int(summary.get("total"), "total", 1000)
    _int(summary.get("same"), "same", 1000)
    _string_list(summary.get("warnings", []), "warnings")
    scenes = summary.get("scenes")
    if not isinstance(scenes, list) or len(scenes) > 100:
        raise Invalid("scenes: not a list")
    seen = set()
    for scene in scenes:
        if not isinstance(scene, dict):
            raise Invalid("a scene is not an object")
        name = scene.get("name")
        if not isinstance(name, str) or not SCENE.match(name) or name in seen:
            raise Invalid(f"scene name {name!r}")
        seen.add(name)
        if scene.get("diff") not in DIFFS:
            raise Invalid(f"{name}: diff {scene.get('diff')!r}")
        files = _string_list(scene.get("files"), f"{name}: files", 3)
        if any(f not in PICTURES for f in files) or len(set(files)) != len(files):
            raise Invalid(f"{name}: files {files!r}")
        regions = scene.get("regions")
        if not isinstance(regions, list) or len(regions) > 13:
            raise Invalid(f"{name}: regions")
        for r in regions:
            if not isinstance(r, dict):
                raise Invalid(f"{name}: a region is not an object")
            for key in ("n", "row", "col", "rows", "cols"):
                _int(r.get(key), f"{name}: region {key}")
            if r.get("kind") not in KINDS:
                raise Invalid(f"{name}: region kind {r.get('kind')!r}")
            where = r.get("where")
            if not isinstance(where, str) or not WHERE.match(where):
                raise Invalid(f"{name}: region where {where!r}")
            _string_list(r.get("before"), f"{name}: region before")
            _string_list(r.get("after"), f"{name}: region after")


def validate(root: Path, head_sha: str) -> dict:
    """The summary of a report folder that passes every check."""
    if not SHA.match(head_sha):
        raise Invalid("--head-sha: not a full commit sha")
    files = []
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        here = Path(dirpath)
        for d in dirnames:
            if (here / d).is_symlink():
                raise Invalid(f"{d}: a link")
        for f in filenames:
            path = here / f
            if path.is_symlink() or not path.is_file():
                raise Invalid(f"{f}: not a plain file")
            files.append(path.relative_to(root).as_posix())
    if len(files) > MAX_FILES:
        raise Invalid(f"{len(files)} files, more than {MAX_FILES}")
    for name in files:
        parts = name.split("/")
        top = len(parts) == 1 and name in ("meta.json", "summary.json")
        picture = len(parts) == 2 and SCENE.match(parts[0]) and parts[1] in PICTURES
        if not (top or picture):
            raise Invalid(f"{name}: not expected in a report")
    for name in ("meta.json", "summary.json"):
        path = root / name
        if not path.is_file() or path.stat().st_size > MAX_JSON_BYTES:
            raise Invalid(f"{name}: missing or too large")
    try:
        meta = json.loads((root / "meta.json").read_text(encoding="utf-8"))
        summary = json.loads((root / "summary.json").read_text(encoding="utf-8"))
    except (ValueError, UnicodeDecodeError) as e:
        raise Invalid(f"bad JSON: {e}") from None
    if not isinstance(meta, dict) or meta.get("head_sha") != head_sha:
        raise Invalid("meta.json: not for this commit")
    _int(meta.get("pr"), "meta.json pr", 10_000_000)
    check_summary(summary)
    listed = {f"{s['name']}/{f}" for s in summary["scenes"] for f in s["files"]}
    present = {f for f in files if "/" in f}
    if listed != present:
        raise Invalid("the pictures are not the ones summary.json lists")
    for name in sorted(present):
        check_png(root / name)
    return summary


def stage(root: Path, into: Path, pr: int, sha7: str) -> Path:
    """Copies the pictures to into/pr/<pr>/<sha7>/ and removes the pull
    request's older folders. The folder made."""
    if not SHA7.match(sha7):
        raise Invalid("--sha7: not a short sha")
    folder = into / "pr" / str(pr)
    if folder.exists():
        for old in folder.iterdir():
            if old.name != sha7:
                shutil.rmtree(old)
    target = folder / sha7
    for scene in sorted(p for p in root.iterdir() if p.is_dir()):
        if not SCENE.match(scene.name):
            raise Invalid(f"{scene.name}: not a scene")
        (target / scene.name).mkdir(parents=True, exist_ok=True)
        for picture in PICTURES:
            if (scene / picture).is_file():
                shutil.copyfile(scene / picture, target / scene.name / picture)
    return target


def prune(into: Path, open_prs: set[int]) -> list[str]:
    """Removes pr/<n>/ of pull requests no longer open."""
    gone = []
    base = into / "pr"
    if not base.is_dir():
        return gone
    for folder in sorted(base.iterdir()):
        if folder.is_dir() and folder.name.isdigit() and int(folder.name) not in open_prs:
            shutil.rmtree(folder)
            gone.append(folder.name)
    return gone


# Each character that means something to Markdown or HTML, as an entity
# (in one pass: an entity's own `&` and `#` are not escaped again).
ESCAPES = {ord(c): f"&#{ord(c)};" for c in "&<>\"'\\`*_[]()|#!~@"}
ESCAPES.update({ord("\n"): " ", ord("\r"): " "})


def esc(text: str) -> str:
    """Text safe in Markdown and HTML: no tags, entities, links, emphasis,
    tables or mentions; it reads as it was."""
    return text.translate(ESCAPES)


def counts(summary: dict) -> dict:
    out = {"changed": 0, "added": 0, "removed": 0}
    for s in summary["scenes"]:
        key = "changed" if s["diff"] in ("changed", "resized") else s["diff"]
        out[key] += 1
    return out


def comment(summary: dict, pr: int, sha7: str, base_url: str, previous: str | None) -> str:
    """The comment body, or "" when there is nothing to say."""
    if not SHA7.match(sha7):
        raise Invalid("--sha7: not a short sha")
    if not re.match(r"^https://[A-Za-z0-9./_-]+$", base_url):
        raise Invalid("--base-url: not a plain https URL")
    scenes = summary["scenes"]
    if not scenes:
        if previous is not None and MARKER in previous:
            return f"{MARKER}\n### UI snapshots: no UI changes since {sha7}\n"
        return ""
    n = counts(summary)
    lines = [
        MARKER,
        f"### UI snapshots: {n['changed']} changed, {n['added']} added, "
        f"{n['removed']} removed (of {summary['total']}) at {sha7}",
        "",
        "| Scene | Where | Kind |",
        "|---|---|---|",
    ]
    for s in scenes:
        if s["diff"] == "changed":
            for r in s["regions"]:
                lines.append(f"| {s['name']} | {r['n']}: {r['where']} | {r['kind']} |")
        else:
            what = {"added": "new scene", "removed": "scene removed", "resized": "new size"}
            lines.append(f"| {s['name']} | {what[s['diff']]} | {s['diff']} |")
    lines.append("")
    url = f"{base_url.rstrip('/')}/pr/{pr}/{sha7}"
    details = []
    for i, s in enumerate(scenes):
        name = s["name"]
        files = set(s["files"])
        part = [f"<details{' open' if i < OPEN_SCENES else ''}><summary><b>{name}</b></summary>", ""]
        img = lambda f, w: f'<img src="{url}/{name}/{f}" width="{w}" alt="{name} {f[:-4]}">'  # noqa: E731
        if "before.png" in files and "after.png" in files:
            part += ["| before | after |", "|---|---|", f"| {img('before.png', 480)} | {img('after.png', 480)} |", ""]
        elif "after.png" in files:
            part += [img("after.png", 720), ""]
        elif "before.png" in files:
            part += [img("before.png", 720), ""]
        if "diff.png" in files:
            part += [img("diff.png", 720), ""]
        text = []
        for r in s["regions"]:
            text.append(f"{r['n']}: {r['where']} ({r['kind']})")
            text += [f"- {esc(t)}" for t in r["before"]]
            text += [f"+ {esc(t)}" for t in r["after"]]
        if text:
            part += ["<pre>", *text, "</pre>", ""]
        part += ["</details>", ""]
        details.append("\n".join(part))
    tail = ""
    if summary.get("warnings"):
        tail = "\n<sub>" + esc("; ".join(w[:400] for w in summary["warnings"][:5])) + "</sub>\n"
    body = "\n".join(lines)
    # The whole body fits: the table, the scenes, a "more" line and the tail.
    room = MAX_COMMENT - len(tail) - 100
    if len(body) > room:
        body = MARKER + f"\n### UI snapshots: {len(scenes)} scenes differ at {sha7}\n"
    for i, d in enumerate(details):
        if len(body) + 1 + len(d) > room:
            body += f"\n{len(details) - i} more scenes: see the run's snap-report artefact.\n"
            break
        body += "\n" + d
    return body + tail


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="cmd", required=True)
    v = sub.add_parser("validate")
    v.add_argument("dir", type=Path)
    v.add_argument("--head-sha", required=True)
    s = sub.add_parser("stage")
    s.add_argument("dir", type=Path)
    s.add_argument("--into", type=Path, required=True)
    s.add_argument("--pr", type=int, required=True)
    s.add_argument("--sha7", required=True)
    c = sub.add_parser("comment")
    c.add_argument("dir", type=Path)
    c.add_argument("--pr", type=int, required=True)
    c.add_argument("--sha7", required=True)
    c.add_argument("--base-url", required=True)
    c.add_argument("--previous", type=Path)
    p = sub.add_parser("prune")
    p.add_argument("--into", type=Path, required=True)
    p.add_argument("--open", default="")
    args = parser.parse_args(argv)
    try:
        if args.cmd == "validate":
            summary = validate(args.dir, args.head_sha)
            print(f"ok: {len(summary['scenes'])} scenes differ")
        elif args.cmd == "stage":
            print(stage(args.dir, args.into, args.pr, args.sha7))
        elif args.cmd == "comment":
            summary = json.loads((args.dir / "summary.json").read_text(encoding="utf-8"))
            check_summary(summary)
            previous = args.previous.read_text(encoding="utf-8") if args.previous else None
            sys.stdout.write(comment(summary, args.pr, args.sha7, args.base_url, previous))
        elif args.cmd == "prune":
            open_prs = {int(n) for n in args.open.split(",") if n.strip().isdigit()}
            for gone in prune(args.into, open_prs):
                print(f"removed pr/{gone}")
    except Invalid as e:
        print(f"publish.py: {e}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
