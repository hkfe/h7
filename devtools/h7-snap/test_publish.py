"""Tests of publish.py: it runs with write access on files a pull request
made, so the refusals matter most. Standard library only.

    python -m unittest discover -s devtools/h7-snap -p "test_*.py" -v
"""

from __future__ import annotations

import json
import os
import struct
import sys
import tempfile
import unittest
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import publish  # noqa: E402

SHA = "8ed8590" + "0" * 33


def chunk(kind: bytes, body: bytes, crc: int | None = None) -> bytes:
    c = zlib.crc32(kind + body) & 0xFFFFFFFF if crc is None else crc
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", c)


def png(w=4, h=3, colour=2, depth=8, extra=b"", raw=None, ihdr_w=None, ihdr_h=None, tail=b"", split=False) -> bytes:
    channels = {0: 1, 2: 3, 3: 1, 6: 4}[colour]
    if raw is None:
        raw = b"".join(b"\x00" + b"\x10" * (w * channels) for _ in range(h))
    ihdr_w = w if ihdr_w is None else ihdr_w
    ihdr_h = h if ihdr_h is None else ihdr_h
    ihdr = struct.pack(">IIBBBBB", ihdr_w, ihdr_h, depth, colour, 0, 0, 0)
    return (
        publish.PNG_SIGNATURE
        + chunk(b"IHDR", ihdr)
        + extra
        + idats(zlib.compress(raw), split)
        + chunk(b"IEND", b"")
        + tail
    )


def idats(data: bytes, split) -> bytes:
    """One IDAT, or two with `split` (and `split` between them if bytes)."""
    if not split:
        return chunk(b"IDAT", data)
    half = len(data) // 2
    between = split if isinstance(split, bytes) else b""
    return chunk(b"IDAT", data[:half]) + between + chunk(b"IDAT", data[half:])


def region(n=1, before=("ctx 12%",), after=("ctx 14%",), kind="text"):
    return {
        "n": n, "row": 36, "col": 0, "rows": 2, "cols": 128, "kind": kind,
        "where": "rows 37-38, cols 1-128", "before": list(before), "after": list(after),
    }


class Report:
    """A report folder as the CI job uploads it."""

    def __init__(self, scenes=None, head_sha=SHA):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name) / "report"
        self.root.mkdir()
        if scenes is None:
            scenes = [{"name": "chat", "diff": "changed", "regions": [region()],
                       "files": ["before.png", "after.png", "diff.png"]}]
        self.summary = {"v": 1, "total": 14, "same": 14 - len(scenes), "scenes": scenes, "warnings": []}
        for s in scenes:
            (self.root / s["name"]).mkdir()
            for f in s["files"]:
                (self.root / s["name"] / f).write_bytes(png())
        self.write()
        (self.root / "meta.json").write_text(json.dumps({"head_sha": head_sha, "pr": 7}))

    def write(self):
        (self.root / "summary.json").write_text(json.dumps(self.summary))

    def close(self):
        self.temp.cleanup()


class PngTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.path = Path(self.temp.name) / "x.png"

    def check(self, data: bytes):
        self.path.write_bytes(data)
        return publish.check_png(self.path)

    def refused(self, data: bytes):
        self.path.write_bytes(data)
        with self.assertRaises(publish.Invalid):
            publish.check_png(self.path)

    def test_a_plain_png_passes(self):
        self.assertEqual(self.check(png(4, 3)), (4, 3))
        self.assertEqual(self.check(png(4, 3, split=True)), (4, 3))
        side = publish.MAX_SIDE
        self.assertEqual(self.check(png(side, 1)), (side, 1))

    def test_only_what_h7_snap_draws(self):
        # 8-bit RGB: no palette, grey or alpha pictures.
        self.refused(png(2, 2, colour=6))
        self.refused(png(2, 2, colour=0))
        self.refused(png(2, 2, colour=3, extra=chunk(b"PLTE", b"\x00" * 3)))
        self.refused(png(publish.MAX_SIDE + 1, 1))

    def test_rows_with_unknown_filters(self):
        raw = b"".join(bytes([f]) + b"\x10" * 12 for f in (0, 4, 5))
        self.refused(png(4, 3, raw=raw))
        raw = b"".join(bytes([f]) + b"\x10" * 12 for f in (0, 1, 4))
        self.check(png(4, 3, raw=raw))

    def test_image_data_in_one_run(self):
        self.refused(png(4, 3, split=chunk(b"IEND", b"")))
        self.refused(png(4, 3, split=chunk(b"IHDR", b"\x00" * 13)))

    def test_a_bad_crc(self):
        good = png()
        bad = bytearray(good)
        bad[-13] ^= 0xFF  # the IDAT CRC's last byte sits before IEND
        self.refused(bytes(bad))

    def test_a_huge_header(self):
        self.refused(png(ihdr_w=5000, ihdr_h=3))
        self.refused(png(ihdr_w=0))

    def test_extra_chunks(self):
        self.refused(png(extra=chunk(b"tEXt", b"Comment\x00hi")))
        self.refused(png(extra=chunk(b"iCCP", b"x")))

    def test_a_zip_bomb(self):
        # Says 4x3, inflates to megabytes: refused without inflating it all.
        bomb = b"\x00" * 50_000_000
        self.refused(png(4, 3, raw=bomb))

    def test_data_that_does_not_match_the_header(self):
        self.refused(png(4, 3, raw=b"\x00" * 5))
        self.refused(png(4, 3, depth=16))
        self.refused(png(tail=b"junk"))

    def test_not_a_png(self):
        self.refused(b"GIF89a")
        self.refused(publish.PNG_SIGNATURE + b"\x00\x00")
        self.refused(b"\x89PNG\r\n\x1a\n" + chunk(b"IEND", b""))

    def test_too_many_bytes(self):
        self.refused(png() + b"\x00" * publish.MAX_PNG_BYTES)


class ValidateTest(unittest.TestCase):
    def setUp(self):
        self.report = Report()
        self.addCleanup(self.report.close)

    def refused(self, sha=SHA):
        with self.assertRaises(publish.Invalid):
            publish.validate(self.report.root, sha)

    def test_a_good_report_passes(self):
        summary = publish.validate(self.report.root, SHA)
        self.assertEqual(summary["scenes"][0]["name"], "chat")

    def test_another_commit(self):
        self.refused("f" * 40)
        self.refused("not-a-sha")

    def test_unexpected_files(self):
        for name in ["chat/evil.png", "chat/after.png~", "README.md", "chat/x/diff.png", ".hidden"]:
            with self.subTest(name=name):
                path = self.report.root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(png())
                self.refused()
                path.unlink()

    def test_bad_scene_names(self):
        for name in ["../x", "Chat", "a b", "x" * 41, "<b>"]:
            with self.subTest(name=name):
                self.report.summary["scenes"][0]["name"] = name
                self.report.write()
                self.refused()

    def test_pictures_must_match_the_summary(self):
        (self.report.root / "chat" / "diff.png").unlink()
        self.refused()

    def test_too_many_files(self):
        for i in range(publish.MAX_FILES):
            (self.report.root / f"s{i}").mkdir()
            (self.report.root / f"s{i}" / "after.png").write_bytes(png())
        self.refused()

    @unittest.skipIf(os.name == "nt", "links need privileges on Windows")
    def test_links(self):
        target = Path(self.report.temp.name) / "secret"
        target.write_text("token")
        (self.report.root / "chat" / "after.png").unlink()
        os.symlink(target, self.report.root / "chat" / "after.png")
        self.refused()

    def test_bad_summaries(self):
        bad = [
            {"v": 2},
            {"v": 1, "total": -1, "same": 0, "scenes": []},
            {"v": 1, "total": 1, "same": 0, "scenes": [{"name": "chat", "diff": "boom", "files": [], "regions": []}]},
            {"v": 1, "total": 1, "same": 0, "scenes": [{"name": "chat", "diff": "changed", "files": [],
                                                        "regions": [dict(region(), kind="evil")]}]},
            {"v": 1, "total": 1, "same": 0, "scenes": [{"name": "chat", "diff": "changed", "files": [],
                                                        "regions": [dict(region(), where="<img src=x>")]}]},
            {"v": 1, "total": 1, "same": 0, "scenes": [{"name": "chat", "diff": "changed", "files": [],
                                                        "regions": [dict(region(), row=True)]}]},
        ]
        for summary in bad:
            with self.subTest(summary=summary):
                with self.assertRaises(publish.Invalid):
                    publish.check_summary(summary)

    def test_meta_must_name_its_pull_request(self):
        for pr in [None, "7", -1, True, 10**9]:
            with self.subTest(pr=pr):
                (self.report.root / "meta.json").write_text(json.dumps({"head_sha": SHA, "pr": pr}))
                self.refused()

    def test_bad_json(self):
        (self.report.root / "summary.json").write_text("{not json")
        self.refused()


class CommentTest(unittest.TestCase):
    URL = "https://raw.githubusercontent.com/hkfe/h7/h7-snapshots"

    def summary(self, scenes):
        return {"v": 1, "total": 14, "same": 14 - len(scenes), "scenes": scenes, "warnings": []}

    def test_the_comment_shows_where_and_the_pictures(self):
        s = self.summary([
            {"name": "chat", "diff": "changed", "regions": [region()], "files": ["before.png", "after.png", "diff.png"]},
            {"name": "threads", "diff": "added", "regions": [], "files": ["after.png"]},
        ])
        body = publish.comment(s, 7, "8ed8590", self.URL, None)
        self.assertTrue(body.startswith(publish.MARKER))
        self.assertIn("1 changed, 1 added, 0 removed (of 14) at 8ed8590", body)
        self.assertIn("| chat | 1: rows 37-38, cols 1-128 | text |", body)
        self.assertIn("| threads | new scene | added |", body)
        self.assertIn(f'{self.URL}/pr/7/8ed8590/chat/diff.png', body)
        self.assertIn("- ctx 12%", body)
        self.assertIn("+ ctx 14%", body)
        self.assertNotIn("threads/before.png", body)

    def test_screen_text_cannot_inject(self):
        evil = ['</pre><img src=x onerror=alert(1)>', "@hkfe ping", "[link](https://evil)", "| a | b |", "```"]
        s = self.summary([{"name": "chat", "diff": "changed", "regions": [region(after=evil)],
                           "files": ["after.png"]}])
        body = publish.comment(s, 7, "8ed8590", self.URL, None)
        for bad in ["<img src=x", "@hkfe", "[link]", "| a |", "```", "</pre><"]:
            self.assertNotIn(bad, body.split("<pre>")[1].split("</pre>")[0], bad)
        self.assertEqual(body.count("</pre>"), 1)

    def test_escaped_text_reads_as_it_was(self):
        import html

        text = "some_var (left) & <b> #1 ~x @y `z` |a| [b] *c* !d \\e 'f' \"g\""
        self.assertEqual(html.unescape(publish.esc(text)), text)
        self.assertEqual(publish.esc("a\nb\rc"), "a b c")

    def test_warnings_count_toward_the_cap(self):
        long = ["x" * 1900] * 150
        scenes = [{"name": f"s{i}", "diff": "changed", "regions": [region(after=long)], "files": ["after.png"]}
                  for i in range(40)]
        s = self.summary(scenes)
        s["warnings"] = ["w" * 2000] * 200
        body = publish.comment(s, 7, "8ed8590", self.URL, None)
        self.assertLessEqual(len(body), publish.MAX_COMMENT)
        self.assertTrue(body.rstrip().endswith("</sub>"))

    def test_a_huge_table_still_fits(self):
        regions = [dict(region(n=i), before=[], after=[]) for i in range(13)]
        scenes = [{"name": f"scene-{i:03}-{'x' * 30}", "diff": "changed", "regions": regions, "files": ["after.png"]}
                  for i in range(100)]
        body = publish.comment(self.summary(scenes), 7, "8ed8590", self.URL, None)
        self.assertLessEqual(len(body), publish.MAX_COMMENT)
        self.assertTrue(body.startswith(publish.MARKER))

    def test_later_scenes_are_collapsed(self):
        scenes = [{"name": f"s{i}", "diff": "changed", "regions": [region()], "files": ["after.png"]} for i in range(9)]
        body = publish.comment(self.summary(scenes), 7, "8ed8590", self.URL, None)
        self.assertEqual(body.count("<details open>"), publish.OPEN_SCENES)
        self.assertEqual(body.count("<details>"), 9 - publish.OPEN_SCENES)

    def test_the_comment_has_a_size_cap(self):
        long = ["x" * 1900] * 150
        scenes = [{"name": f"s{i}", "diff": "changed", "regions": [region(after=long)], "files": ["after.png"]}
                  for i in range(40)]
        body = publish.comment(self.summary(scenes), 7, "8ed8590", self.URL, None)
        self.assertLessEqual(len(body), publish.MAX_COMMENT)
        self.assertIn("more scenes", body)

    def test_no_changes(self):
        s = self.summary([])
        self.assertEqual(publish.comment(s, 7, "8ed8590", self.URL, None), "")
        old = f"{publish.MARKER}\n### UI snapshots: 1 changed"
        self.assertIn("no UI changes since 8ed8590", publish.comment(s, 7, "8ed8590", self.URL, old))

    def test_bad_arguments(self):
        s = self.summary([])
        with self.assertRaises(publish.Invalid):
            publish.comment(s, 7, "zzz", self.URL, None)
        with self.assertRaises(publish.Invalid):
            publish.comment(s, 7, "8ed8590", 'https://x/"><script>', None)


class StageTest(unittest.TestCase):
    def test_stage_replaces_older_pictures_and_prune_removes_closed_prs(self):
        report = Report()
        self.addCleanup(report.close)
        into = Path(report.temp.name) / "branch"
        old = into / "pr" / "7" / "1111111" / "chat"
        old.mkdir(parents=True)
        (old / "after.png").write_bytes(b"old")
        other = into / "pr" / "9" / "2222222"
        other.mkdir(parents=True)
        target = publish.stage(report.root, into, 7, "8ed8590")
        self.assertEqual(sorted(p.name for p in (target / "chat").iterdir()), ["after.png", "before.png", "diff.png"])
        self.assertFalse((into / "pr" / "7" / "1111111").exists())
        self.assertTrue(other.exists())
        self.assertEqual(publish.prune(into, {7}), ["9"])
        self.assertTrue((into / "pr" / "7").exists())

    def test_main_validates(self):
        report = Report()
        self.addCleanup(report.close)
        self.assertEqual(publish.main(["validate", str(report.root), "--head-sha", SHA]), 0)
        self.assertEqual(publish.main(["validate", str(report.root), "--head-sha", "f" * 40]), 1)


if __name__ == "__main__":
    unittest.main()
