"""h7 update in release mode, against a fake GitHub on 127.0.0.1: the
Releases API, downloads behind a redirect, SHA256SUMS. No network; the
"unpacked archive" H7 runs from and the H7 home are temporary folders,
and h7 and h7-server are the Python stand-ins of test_h7up."""

from __future__ import annotations

import hashlib
import http.server
import io
import json
import os
import shutil
import tarfile
import tempfile
import threading
import time
import unittest
import unittest.mock
import zipfile
from pathlib import Path

from h7up import cli, codes, core, release, ui
from h7up.core import EXE, WINDOWS
from h7up.tests.test_ui import ANSI, Tty
from h7up.tests.test_h7up import FAILED, FAKE_H7, FAKE_SERVER, FakeRegistry, FakeSystem, another_install_meanwhile

TARGET = "x86_64-pc-windows-msvc" if WINDOWS else "x86_64-unknown-linux-gnu"
PLATFORM = ("Windows", "AMD64") if WINDOWS else ("Linux", "x86_64")


class ReleaseSystem(FakeSystem):
    machine = PLATFORM

    def platform(self):
        return self.machine


def archive_bytes(version: str, target: str, server: str = "") -> tuple[str, bytes]:
    """``h7-<version>-<target>`` as build.yml packs it; ``server`` is what
    the stand-in h7-server says (its version by default)."""
    top = f"h7-{version}-{target}"
    files = {
        f"{top}/h7{EXE}": version,
        f"{top}/h7-server{EXE}": server or version,
        f"{top}/h7pkg/__main__.py": "",
        f"{top}/h7up/__main__.py": "",
        f"{top}/README.txt": "h7",
    }
    buf = io.BytesIO()
    if target.endswith("windows-msvc"):
        with zipfile.ZipFile(buf, "w") as z:
            for name, text in files.items():
                z.writestr(name, text)
        return top + ".zip", buf.getvalue()
    with tarfile.open(fileobj=buf, mode="w:gz") as t:
        for name, text in files.items():
            data = text.encode()
            info = tarfile.TarInfo(name)
            info.size, info.mode, info.mtime = len(data), 0o755, int(time.time())
            t.addfile(info, io.BytesIO(data))
    return top + ".tar.gz", buf.getvalue()


class FakeGitHub:
    """The Releases API at /repos/hkfe/h7/releases; assets at
    /download/<tag>/<name>, which redirect to /files/<tag>/<name>."""

    def __init__(self):
        self.releases: list[dict] = []
        self.files: dict[str, bytes] = {}
        self.rate_limited = False
        self.requests: list[str] = []
        #: What the list of releases shows (a test may hide some).
        self.releases_page = lambda: self.releases
        github = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                github.requests.append(self.path)
                path = self.path.split("?", 1)[0]
                if path.startswith("/repos/hkfe/h7/releases/tags/"):
                    tag = path[len("/repos/hkfe/h7/releases/tags/"):]
                    found = [r for r in github.releases if r["tag_name"] == tag]
                    if not found:
                        return self._send(404, b'{"message": "Not Found"}')
                    return self._send(200, json.dumps(found[0]).encode())
                if path == "/repos/hkfe/h7/releases/latest":
                    stable = [r for r in github.releases if not r["prerelease"] and not r["draft"]]
                    if not stable:
                        return self._send(404, b'{"message": "Not Found"}')
                    return self._send(200, json.dumps(stable[0]).encode())
                if path == "/repos/hkfe/h7/releases":
                    if github.rate_limited:
                        return self._send(403, b'{"message": "API rate limit exceeded"}',
                                          {"X-RateLimit-Remaining": "0", "X-RateLimit-Reset": str(int(time.time()) + 600)})
                    return self._send(200, json.dumps(github.releases_page()).encode())
                if path.startswith("/download/"):
                    return self._send(302, b"", {"Location": github.url("/files/" + path[len("/download/"):])})
                if path.startswith("/files/") and path[len("/files/"):] in github.files:
                    return self._send(200, github.files[path[len("/files/"):]])
                self._send(404, b"not found")

            def _send(self, code, body, headers=None):
                self.send_response(code)
                for k, v in (headers or {}).items():
                    self.send_header(k, v)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def url(self, path: str) -> str:
        return f"http://127.0.0.1:{self.server.server_address[1]}{path}"

    def close(self):
        self.server.shutdown()
        self.server.server_close()

    def publish(self, version: str, prerelease: bool = False, corrupt: bool = False, targets=(TARGET,), tag=None,
                server: str = ""):
        """A release of ``version``; with ``tag``, the rolling release of
        that name (``nightly``, ``preview-pr-<N>``) now holds it."""
        rolling = tag is not None
        tag = tag or f"v{version}"
        if rolling:
            self.unpublish(tag)
            prerelease = True
        assets, sums = [], []
        for target in targets:
            name, data = archive_bytes(version, target, server)
            digest = hashlib.sha256(data).hexdigest()
            if corrupt:
                data = data + b"tampered"
            self.files[f"{tag}/{name}"] = data
            sums.append(f"{digest}  {name}\n")
            assets.append({"name": name, "browser_download_url": self.url(f"/download/{tag}/{name}")})
        self.files[f"{tag}/SHA256SUMS"] = "".join(sums).encode()
        assets.append({"name": "SHA256SUMS", "browser_download_url": self.url(f"/download/{tag}/SHA256SUMS")})
        self.releases.insert(0, {
            "tag_name": tag,
            "html_url": f"https://github.com/hkfe/h7/releases/tag/{tag}",
            "prerelease": prerelease,
            "draft": False,
            "assets": assets,
        })

    def unpublish(self, tag: str):
        self.releases = [r for r in self.releases if r["tag_name"] != tag]


class ReleaseCase(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        root = Path(self._tmp.name)
        self.root = root
        # Never a proxy for the fake GitHub on 127.0.0.1.
        patch = unittest.mock.patch.dict(os.environ, {"no_proxy": "*", "NO_PROXY": "*"})
        patch.start()
        self.addCleanup(patch.stop)
        self.github = FakeGitHub()
        self.addCleanup(self.github.close)
        self.log = root / "log.txt"
        self.log.write_text("")
        self.server = root / "server.txt"
        self.server.write_text("gone")
        self.home = root / "h7 home"
        # The archive the user unpacked, and runs h7 from.
        self.unpacked = root / "Downloads" / f"h7-0.2.0-{TARGET}"
        self.unpacked.mkdir(parents=True)
        for exe in ("h7", "h7-server"):
            (self.unpacked / (exe + EXE)).write_text("0.2.0")
        (self.unpacked / "h7up").mkdir()
        (self.unpacked / "h7up" / "__main__.py").write_text("")
        self.before = self.snapshot(self.unpacked)
        stubs = root / "stubs"
        stubs.mkdir()
        (stubs / "h7.py").write_text(FAKE_H7)
        (stubs / "h7-server.py").write_text(FAKE_SERVER)
        env = {k: v for k, v in os.environ.items() if k not in ("H7_HOME", "H7_UPDATE_EXE", "H7_RELEASES_API")}
        env.update({
            "H7_HOME": str(self.home),
            "H7_UPDATE_EXE": str(self.unpacked / f"h7{EXE}"),
            "H7_RELEASES_API": self.github.url("/repos/hkfe/h7"),
            "FAKE_LOG": str(self.log),
            "FAKE_SERVER": str(self.server),
            "PATH": str(self.unpacked),
        })
        self.registry = FakeRegistry(f"C:\\Tools;{self.unpacked}")
        self.system = ReleaseSystem(env, stubs, self.registry)
        self.out: list[str] = []

    def tearDown(self):
        self._tmp.cleanup()

    @staticmethod
    def snapshot(folder: Path) -> dict:
        return {str(p.relative_to(folder)): p.read_bytes() for p in folder.rglob("*") if p.is_file()}

    def run_update(self, *argv: str) -> int:
        self.out.clear()
        return cli.run(["update", *argv], self.system, self.out.append, lambda q: False)

    def text(self) -> str:
        return "\n".join(self.out)

    def state(self) -> dict:
        return json.loads((self.home / "install.json").read_text())

    def versions(self) -> list[str]:
        folder = self.home / "versions"
        return sorted(p.name for p in folder.iterdir()) if folder.is_dir() else []

    def in_use(self) -> str:
        return (self.home / "current").read_text()

    def log_lines(self) -> list[str]:
        return self.log.read_text().splitlines()


class ReleaseUpdateTest(ReleaseCase):
    def test_a_terminal_shows_the_same_facts_and_its_cursor_again(self):
        self.github.publish("0.2.0")
        self.github.publish("0.2.1")
        self.server.write_text("listening")
        plain = self.run_update("--check"), self.text()
        tty = Tty()
        say = ui.Output(tty, caps=ui.Caps(True, True, True), animate=False)
        say.width = lambda: 400
        code = cli.run(["update"], self.system, say, lambda q: False)
        say.close(ok=code == 0)
        shown = ANSI.sub("", tty.getvalue())
        self.assertEqual(code, 0, shown)
        self.assertEqual(plain[0], 0, plain[1])
        for fact in ("0.2.0 \u2192 0.2.1", f"h7-0.2.1-{TARGET}", "Verified SHA-256", "H7 0.2.1 is ready",
                     str(self.home / "versions" / "0.2.1"), "h7 update --rollback", "Done in"):
            with self.subTest(fact=fact):
                self.assertIn(fact, shown)
        self.assertGreater(tty.getvalue().rfind(ui.SHOW_CURSOR), tty.getvalue().rfind(ui.HIDE_CURSOR))

    def test_check_says_what_is_new_and_touches_nothing(self):
        self.github.publish("0.2.0")
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update("--check"), 0, self.text())
        self.assertIn("0.2.0 \u2192 0.2.1", self.text())
        self.assertIn("https://github.com/hkfe/h7/releases/tag/v0.2.1", self.text())
        self.assertFalse(self.home.exists())

    def test_up_to_date(self):
        self.github.publish("0.2.0")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertIn("H7 is up to date: 0.2.0", self.text())
        self.assertFalse(self.home.exists())
        self.assertFalse([r for r in self.github.requests if r.startswith("/download/")])

    def test_an_unpacked_build_with_its_commit_is_its_version(self):
        # h7 --version says the commit as build metadata: 0.2.0+abc1234 is 0.2.0.
        for exe in ("h7", "h7-server"):
            (self.unpacked / (exe + EXE)).write_text("0.2.0+abc1234")
        self.github.publish("0.2.0")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertIn("H7 is up to date: 0.2.0", self.text())
        self.assertNotIn("0.2.0+abc1234", self.text())

    def test_adopting_an_unpacked_archive(self):
        self.github.publish("0.2.0")
        self.github.publish("0.2.1")
        self.server.write_text("listening")
        self.assertEqual(self.run_update(), 0, self.text())
        # The new version and a copy of the old one, in the home.
        self.assertEqual(self.versions(), ["0.2.0", "0.2.1"])
        self.assertEqual(self.in_use(), "0.2.1")
        self.assertEqual((self.home / "versions" / "0.2.1" / f"h7{EXE}").read_text(), "0.2.1")
        self.assertTrue((self.home / "versions" / "0.2.1" / "h7up" / "__main__.py").is_file())
        state = self.state()
        self.assertEqual((state["mode"], state["channel"], state["version"]), ("release", "stable", "0.2.1"))
        self.assertEqual((state["current"], state["previous"]), ("0.2.1", ["0.2.0"]))
        # The new h7 stopped the server once every thread was idle.
        self.assertIn("h7 stop --when-idle --update 0.2.1 0.2.1", self.log_lines())
        self.assertEqual(self.server.read_text(), "gone")
        # The unpacked folder is left exactly as it was.
        self.assertEqual(self.snapshot(self.unpacked), self.before)
        self.assertIn(str(self.home / "bin"), self.text())
        self.assertIn("h7 update --path", self.text())
        self.assertIn("h7 update --rollback", self.text())
        bin_h7 = self.home / "bin" / ("h7.cmd" if WINDOWS else "h7")
        self.assertTrue(bin_h7.exists())
        if WINDOWS:
            self.assertEqual(self.registry.writes, 0)
        # Only this platform's archive and SHA256SUMS, through the redirect.
        downloads = sorted(r for r in self.github.requests if r.startswith("/download/"))
        self.assertEqual(len(downloads), 2, downloads)
        self.assertFalse([p for p in (self.home / "versions").iterdir() if p.name.startswith(".")])

    def test_path_puts_bin_on_the_path(self):
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update("--path"), 0, self.text())
        if WINDOWS:
            self.assertEqual(self.registry.value, f"C:\\Tools;{self.unpacked};{self.home / 'bin'}")
        else:
            self.assertIn(f'export PATH="{self.home / "bin"}:$PATH"', self.text())

    def test_a_bad_checksum_installs_nothing(self):
        self.github.publish("0.2.1", corrupt=True)
        self.assertEqual(self.run_update(), FAILED)
        self.assertIn("SHA-256", self.text())
        self.assertIn("Nothing was installed", self.text())
        self.assertEqual(self.versions(), [])
        self.assertFalse((self.home / "install.json").exists())
        self.assertFalse((self.home / "current").exists())
        self.assertEqual(self.snapshot(self.unpacked), self.before)

    def test_a_broken_release_is_refused_and_the_old_one_kept(self):
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update(), 0, self.text())
        self.server.write_text("listening")
        self.github.publish("0.2.2", server="deaf")
        self.assertEqual(self.run_update(), FAILED, self.text())
        self.assertIn("0.2.2 failed its self-test", self.text())
        self.assertIn("cannot listen", self.text())
        self.assertIn("H7 stays on 0.2.1", self.text())
        self.assertEqual(self.in_use(), "0.2.1")
        self.assertEqual(self.state()["current"], "0.2.1")
        self.assertNotIn("0.2.2", self.versions())
        self.assertEqual(self.server.read_text(), "listening")

    def test_a_release_put_over_the_version_in_use_is_self_tested_first(self):
        # An interrupted switch: `current` names 0.2.2, install.json still
        # 0.2.1, and the folder of 0.2.2 is not whole. Its server runs.
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update(), 0, self.text())
        self.system.env["H7_UPDATE_EXE"] = str(self.home / "versions" / "0.2.1" / f"h7{EXE}")
        folder = self.home / "versions" / "0.2.2"
        folder.mkdir()
        (folder / f"h7-server{EXE}").write_text("0.2.2")
        (self.home / "current").write_text("0.2.2")
        self.server.write_text("listening")
        self.log.write_text("")
        self.github.publish("0.2.2", server="deaf")
        self.assertEqual(self.run_update(), FAILED, self.text())
        self.assertIn("0.2.2 failed its self-test", self.text())
        self.assertEqual([p.name for p in folder.iterdir()], [f"h7-server{EXE}"])
        self.assertEqual(self.server.read_text(), "listening")
        self.assertEqual(self.log_lines(), [])
        self.github.publish("0.2.2")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertIn("self-testing 0.2.2", self.text())
        # Stopped once, before the folder was replaced, by the new h7 (the
        # folder had none).
        stops = [line for line in self.log_lines() if line.startswith("h7 stop ")]
        self.assertEqual(len(stops), 1, stops)
        self.assertNotEqual(stops, ["h7 stop 0.2.2"])
        self.assertEqual((self.in_use(), self.state()["current"]), ("0.2.2", "0.2.2"))
        self.assertTrue((folder / f"h7{EXE}").is_file())

    def test_adopting_self_tests_even_when_the_unpacked_folder_cannot_be_kept(self):
        self.github.publish("0.2.1", server="deaf")
        self.server.write_text("listening")
        with unittest.mock.patch.object(cli, "keep_unpacked", return_value=None):
            self.assertEqual(self.run_update(), FAILED, self.text())
        self.assertIn("0.2.1 failed its self-test", self.text())
        self.assertIn("H7 stays on 0.2.0", self.text())
        self.assertFalse((self.home / "current").exists())
        self.assertNotIn("0.2.1", self.versions())
        self.assertEqual(self.server.read_text(), "listening")
        self.assertEqual(self.snapshot(self.unpacked), self.before)

    def test_rollback_after_adopting_and_forward_again(self):
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertEqual(self.run_update("--rollback"), 0, self.text())
        self.assertEqual(self.in_use(), "0.2.0")
        self.assertEqual((self.state()["current"], self.state()["previous"]), ("0.2.0", ["0.2.1"]))
        self.assertEqual(self.run_update("--rollback"), 0, self.text())
        self.assertEqual(self.in_use(), "0.2.1")

    def test_a_release_install_updates_again_from_the_home(self):
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update(), 0, self.text())
        self.system.env["H7_UPDATE_EXE"] = str(self.home / "versions" / "0.2.1" / f"h7{EXE}")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertIn("H7 is up to date: 0.2.1", self.text())
        self.assertNotIn("note:", self.text())
        self.github.publish("0.2.2")
        self.server.write_text("listening")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertEqual(self.versions(), ["0.2.1", "0.2.2"])
        self.assertEqual((self.state()["current"], self.state()["previous"]), ("0.2.2", ["0.2.1"]))
        self.assertIn("h7 stop --when-idle --update 0.2.2 0.2.2", self.log_lines())
        self.assertNotIn(str(self.unpacked), self.text())

    def test_no_build_for_this_platform(self):
        self.github.publish("0.2.1")
        self.system.machine = ("Linux", "riscv64")
        self.assertEqual(self.run_update(), FAILED)
        self.assertIn("no release build of H7 for Linux riscv64", self.text())
        self.assertIn("install.py", self.text())
        self.assertFalse(self.home.exists())

    def test_a_release_without_this_platforms_archive(self):
        other = "aarch64-apple-darwin"
        self.github.publish("0.2.1", targets=(other,))
        self.assertEqual(self.run_update(), FAILED)
        self.assertIn(f"has no build for {TARGET}", self.text())

    def test_prereleases_only_with_pre(self):
        self.github.publish("0.2.0")
        self.github.publish("0.2.1-rc.1", prerelease=True)
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertIn("up to date", self.text())
        self.assertEqual(self.run_update("--check", "--pre"), 0, self.text())
        self.assertIn("0.2.0 \u2192 0.2.1-rc.1", self.text())
        self.assertEqual(self.run_update("--pre"), 0, self.text())
        self.assertEqual(self.state()["channel"], "pre")
        self.assertEqual(self.in_use(), "0.2.1-rc.1")

    def test_a_server_only_archive_is_never_taken(self):
        self.github.publish("0.2.1")
        # Listed first, as the release may list it.
        server = f"h7-server-0.2.1-{TARGET}" + (".zip" if WINDOWS else ".tar.gz")
        self.github.files[f"v0.2.1/{server}"] = b"server only"
        self.github.releases[0]["assets"].insert(0, {"name": server, "browser_download_url": self.github.url(f"/download/v0.2.1/{server}")})
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertEqual(self.in_use(), "0.2.1")
        self.assertNotIn(f"/download/v0.2.1/{server}", self.github.requests)
        self.assertIsNone(release.archive_parts(server))

    def test_nightly_channel_and_back_to_stable(self):
        self.github.publish("0.2.0")
        self.github.publish("0.3.0-nightly.202612190317", tag="nightly")
        # Plain h7 update stays on the releases.
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertIn("up to date", self.text())
        self.assertEqual(self.run_update("--channel", "nightly"), 0, self.text())
        self.assertEqual(self.in_use(), "0.3.0-nightly.202612190317")
        self.assertEqual(self.state()["channel"], "nightly")
        self.assertIn("--channel stable", self.text())
        # It follows the rolling release from then on.
        self.system.env["H7_UPDATE_EXE"] = str(self.home / "versions" / self.in_use() / f"h7{EXE}")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertIn("up to date", self.text())
        self.github.publish("0.3.0-nightly.202612200317", tag="nightly")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertEqual(self.in_use(), "0.3.0-nightly.202612200317")
        # Back to stable, although 0.2.0 is older.
        self.assertEqual(self.run_update("--channel", "stable"), 0, self.text())
        self.assertIn("switching from the nightly channel to the stable channel", self.text())
        self.assertEqual(self.in_use(), "0.2.0")
        self.assertEqual(self.state()["channel"], "stable")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertIn("up to date", self.text())

    def test_nightly_takes_a_newer_stable_release(self):
        self.github.publish("0.3.0-nightly.202612190317", tag="nightly")
        self.github.publish("0.3.0")
        self.assertEqual(self.run_update("--channel", "nightly"), 0, self.text())
        self.assertEqual(self.in_use(), "0.3.0")
        self.assertEqual(self.state()["channel"], "nightly")
        self.assertNotIn("This is a nightly build", self.text())

    def test_nightly_v2_channel_follows_the_v2_branch(self):
        self.github.publish("0.4.0")
        self.github.publish("0.5.0-nightly.202612190341", tag="nightly")
        self.github.publish("0.5.0-nightly-v2.202612190402", tag="nightly-v2")
        self.assertEqual(self.run_update("--channel", "nightly-v2"), 0, self.text())
        self.assertEqual(self.in_use(), "0.5.0-nightly-v2.202612190402")
        self.assertEqual(self.state()["channel"], "nightly-v2")
        self.assertIn("This is a nightly build of v2", self.text())
        self.assertIn("--channel nightly", self.text())
        # It follows the rolling release nightly-v2, not nightly.
        self.system.env["H7_UPDATE_EXE"] = str(self.home / "versions" / self.in_use() / f"h7{EXE}")
        self.github.publish("0.5.0-nightly.202612200341", tag="nightly")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertIn("up to date", self.text())
        self.github.publish("0.5.0-nightly-v2.202612200402", tag="nightly-v2")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertEqual(self.in_use(), "0.5.0-nightly-v2.202612200402")
        # Back to the staging nightly, although it sorts before nightly-v2.
        self.assertEqual(self.run_update("--channel", "nightly"), 0, self.text())
        self.assertIn("switching from the nightly-v2 channel to the nightly channel", self.text())
        self.assertEqual(self.in_use(), "0.5.0-nightly.202612200341")
        self.assertEqual(self.state()["channel"], "nightly")

    def test_nightly_v2_takes_the_stable_release_before_its_first_build(self):
        self.github.publish("0.4.0")
        self.assertEqual(self.run_update("--channel", "nightly-v2"), 0, self.text())
        self.assertEqual(self.in_use(), "0.4.0")

    def test_the_latest_release_counts_however_many_previews_come_first(self):
        self.github.publish("0.2.1")
        # Pushed off the list's first page by rolling releases.
        self.github.releases_page = lambda: [r for r in self.github.releases if r["tag_name"] != "v0.2.1"]
        self.github.publish("0.3.0-pr.5.202612190317", tag="preview-pr-5")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertEqual(self.in_use(), "0.2.1")

    def test_rollback_from_a_preview_follows_the_releases_again(self):
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update(), 0, self.text())
        self.github.publish("0.3.0-pr.42.202612190400", tag="preview-pr-42")
        self.assertEqual(self.run_update("--pr", "42"), 0, self.text())
        self.assertEqual(self.run_update("--rollback"), 0, self.text())
        self.assertEqual((self.in_use(), self.state()["channel"]), ("0.2.1", "stable"))
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertIn("up to date", self.text())
        self.assertEqual(self.in_use(), "0.2.1")
        # And forward again: the preview's channel comes back with it.
        self.assertEqual(self.run_update("--rollback"), 0, self.text())
        self.assertEqual((self.in_use(), self.state()["channel"]), ("0.3.0-pr.42.202612190400", "pr:42"))

    def test_switching_channel_with_nothing_newer_records_it(self):
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update(), 0, self.text())
        self.system.env["H7_UPDATE_EXE"] = str(self.home / "versions" / "0.2.1" / f"h7{EXE}")
        self.assertEqual(self.run_update("--check", "--channel", "pre"), 0, self.text())
        self.assertEqual(self.state()["channel"], "stable")
        self.assertEqual(self.run_update("--channel", "pre"), 0, self.text())
        self.assertIn("up to date", self.text())
        self.assertEqual(self.state()["channel"], "pre")

    def test_switching_channel_never_undoes_a_rollback_that_just_finished(self):
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update(), 0, self.text())
        self.system.env["H7_UPDATE_EXE"] = str(self.home / "versions" / "0.2.1" / f"h7{EXE}")
        real = release.Releases.latest

        def latest(releases, channel):
            # Another h7 update --rollback finishes while this one asks GitHub.
            done = cli.run(["update", "--rollback"], self.system, lambda _: None, lambda q: False)
            self.assertEqual(done, 0)
            return real(releases, channel)

        with unittest.mock.patch.object(release.Releases, "latest", latest):
            self.assertEqual(self.run_update("--channel", "pre"), FAILED, self.text())
        # What it found up to date was 0.2.1: it records nothing.
        self.assertIn("another h7 update changed H7 while this one waited (it now runs 0.2.0", self.text())
        state = self.state()
        self.assertEqual((state["current"], state["previous"], state["channel"]), ("0.2.0", ["0.2.1"], "stable"))
        self.assertEqual(self.in_use(), "0.2.0")

    def test_switching_channel_never_records_it_over_a_build_another_update_just_installed(self):
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update(), 0, self.text())
        self.system.env["H7_UPDATE_EXE"] = str(self.home / "versions" / "0.2.1" / f"h7{EXE}")
        self.assertEqual(self.run_update("--channel", "pre"), 0, self.text())
        self.assertEqual(self.state()["channel"], "pre")
        self.github.publish("0.3.0-nightly.202612190317", tag="nightly")
        real = release.Releases.latest
        others = []

        def latest(releases, channel):
            # Another h7 update switches to a nightly build while this one
            # finds the stable channel up to date.
            if channel == "stable" and not others:
                others.append(cli.run(["update", "--channel", "nightly"], self.system, lambda _: None, lambda q: False))
            return real(releases, channel)

        with unittest.mock.patch.object(release.Releases, "latest", latest):
            self.assertEqual(self.run_update("--channel", "stable"), FAILED, self.text())
        self.assertEqual(others, [0])
        self.assertIn("another h7 update changed H7 while this one waited", self.text())
        self.assertEqual((self.in_use(), self.state()["channel"]), ("0.3.0-nightly.202612190317", "nightly"))
        # Asked again, it goes back to the stable release.
        self.assertEqual(self.run_update("--channel", "stable"), 0, self.text())
        self.assertEqual((self.in_use(), self.state()["channel"]), ("0.2.1", "stable"))

    def test_an_update_that_waited_never_undoes_a_switch_to_another_channel(self):
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update(), 0, self.text())
        self.system.env["H7_UPDATE_EXE"] = str(self.home / "versions" / "0.2.1" / f"h7{EXE}")
        self.github.publish("0.2.2")
        self.github.publish("0.3.0-nightly.202612190317", tag="nightly")
        real = release.Releases.latest
        others = []

        def latest(releases, channel):
            # Another h7 update switches to the nightly channel while this
            # one, which picked a stable release, waits.
            if channel == "stable" and not others:
                others.append(None)
                others[0] = cli.run(["update", "--channel", "nightly"], self.system, lambda _: None, lambda q: False)
            return real(releases, channel)

        with unittest.mock.patch.object(release.Releases, "latest", latest):
            self.assertEqual(self.run_update(), FAILED, self.text())
        self.assertEqual(others, [0])
        self.assertIn("another h7 update changed H7 while this one waited", self.text())
        self.assertEqual(self.in_use(), "0.3.0-nightly.202612190317")
        self.assertEqual(self.state()["channel"], "nightly")
        self.assertNotIn("0.2.2", self.versions())

    def test_a_pull_request_preview_and_back(self):
        self.github.publish("0.2.1")
        self.assertEqual(self.run_update(), 0, self.text())
        self.system.env["H7_UPDATE_EXE"] = str(self.home / "versions" / "0.2.1" / f"h7{EXE}")
        self.assertEqual(self.run_update("--pr", "42"), FAILED)
        self.assertIn("pull request #42 has no preview build", self.text())
        self.assertEqual(self.in_use(), "0.2.1")
        self.github.publish("0.3.0-pr.42.202612190400", tag="preview-pr-42")
        self.assertEqual(self.run_update("--check", "--pr", "#42"), 0, self.text())
        self.assertIn("0.2.1 \u2192 0.3.0-pr.42.202612190400", self.text())
        self.assertEqual(self.run_update("--pr", "42"), 0, self.text())
        self.assertEqual(self.in_use(), "0.3.0-pr.42.202612190400")
        self.assertEqual(self.state()["channel"], "pr:42")
        self.assertIn("preview of pull request #42", self.text())
        self.assertIn("h7 update --channel stable", self.text())
        # A new push to the pull request: h7 update takes it.
        self.github.publish("0.3.0-pr.42.202612190500", tag="preview-pr-42")
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertEqual(self.in_use(), "0.3.0-pr.42.202612190500")
        # The pull request closed: its preview is gone.
        self.github.unpublish("preview-pr-42")
        self.assertEqual(self.run_update(), FAILED)
        self.assertIn("h7 update --channel stable", self.text())
        self.assertEqual(self.run_update("--channel", "stable"), 0, self.text())
        self.assertEqual(self.in_use(), "0.2.1")
        self.assertEqual(self.state()["channel"], "stable")

    def test_a_corrupt_preview_installs_nothing(self):
        self.github.publish("0.3.0-pr.9.202612190400", tag="preview-pr-9", corrupt=True)
        self.assertEqual(self.run_update("--pr", "9"), FAILED)
        self.assertIn("Nothing was installed", self.text())
        self.assertEqual(self.versions(), [])

    def test_bad_channel_options(self):
        for argv in (["--channel", "beta"], ["--pr", "x"], ["--pr", "0"], ["--pre", "--channel", "nightly"],
                     ["--pr=", "--channel", "nightly"], ["--channel="],
                     ["--pr", "3", "--channel", "stable"], ["--rollback", "--pr", "3"]):
            self.assertEqual(self.run_update(*argv), 2, argv)
        self.assertFalse(self.home.exists())

    def test_a_package_managers_install_is_left_to_it(self):
        self.github.publish("0.2.1")
        (self.unpacked / "packaged-by").write_text("brew\n")
        # It updated nothing, so it is no success (error codes spec 16).
        managed = codes.exit_status(core.Codes.MANAGED)
        self.assertEqual(managed, 5)
        self.assertEqual(self.run_update(), managed, self.text())
        self.assertIn(f"brew upgrade h7: {core.Codes.MANAGED}", self.text())
        self.assertIn("installed by brew", self.text())
        self.assertIn("brew upgrade h7", self.text())
        self.assertFalse(self.home.exists())
        self.assertFalse([r for r in self.github.requests if r.startswith("/repos/")])
        for argv in (["--rollback"], ["--channel", "nightly"], ["--pr", "4"], ["--path"]):
            self.assertEqual(self.run_update(*argv), managed, argv)
        self.assertIn(f"cannot change an install brew manages: {core.Codes.MANAGED}", self.text())
        (self.unpacked / "packaged-by").write_text("pacman")
        self.assertEqual(self.run_update("--check"), managed, self.text())
        self.assertIn("installed by pacman", self.text())
        self.assertFalse(self.home.exists())

    @unittest.skipUnless(WINDOWS, "winget is Windows only")
    def test_a_winget_install_is_known_by_its_folder(self):
        folder = self.root / "Microsoft" / "WinGet" / "Packages" / "hkfe.H7_Microsoft.Winget.Source" / "h7-0.2.0"
        folder.mkdir(parents=True)
        self.system.env["H7_UPDATE_EXE"] = str(folder / "h7.exe")
        self.assertEqual(self.run_update(), codes.exit_status(core.Codes.MANAGED), self.text())
        self.assertIn("winget upgrade hkfe.H7", self.text())

    def test_rate_limit_is_named(self):
        self.github.rate_limited = True
        self.assertEqual(self.run_update("--check"), FAILED)
        self.assertIn("rate limit", self.text())
        self.assertIn("60 requests an hour", self.text())

    def test_not_an_archive_and_not_installed(self):
        self.system.env["H7_UPDATE_EXE"] = str(self.root / "elsewhere" / f"h7{EXE}")
        self.assertEqual(self.run_update(), FAILED)
        self.assertIn("python install.py", self.text())


class ReleasePiecesTest(unittest.TestCase):
    def test_versions_sort_like_semver(self):
        self.assertTrue(release.newer("0.2.1", "0.2.0"))
        self.assertTrue(release.newer("0.10.0", "0.9.9"))
        self.assertTrue(release.newer("0.2.1", "0.2.1-rc.2"))
        self.assertTrue(release.newer("0.2.1-rc.10", "0.2.1-rc.2"))
        self.assertFalse(release.newer("0.2.0", "0.2.0"))
        self.assertFalse(release.newer("nightly", "0.2.0"))
        self.assertTrue(release.newer("0.2.0", "0.2.0-1a2b3c4"))

    def test_targets(self):
        self.assertEqual(release.target_for("Windows", "AMD64"), "x86_64-pc-windows-msvc")
        self.assertEqual(release.target_for("Linux", "x86_64"), "x86_64-unknown-linux-gnu")
        self.assertEqual(release.target_for("Darwin", "arm64"), "aarch64-apple-darwin")
        self.assertEqual(release.target_for("Darwin", "x86_64"), "x86_64-apple-darwin")
        self.assertEqual(release.target_for("Linux", "aarch64"), "aarch64-unknown-linux-gnu")
        self.assertEqual(release.target_for("Windows", "ARM64"), "aarch64-pc-windows-msvc")
        self.assertIsNone(release.target_for("Linux", "riscv64"))

    def test_channels(self):
        self.assertTrue(release.known_channel("nightly"))
        self.assertTrue(release.known_channel("nightly-v2"))
        self.assertFalse(release.known_channel("nightly-v3"))
        self.assertTrue(release.known_channel("pr:442"))
        self.assertFalse(release.known_channel("pr:0"))
        self.assertFalse(release.known_channel("pr:x"))
        self.assertFalse(release.known_channel("beta"))
        self.assertEqual(release.preview_number("pr:7"), 7)
        self.assertEqual(release.preview_tag(7), "preview-pr-7")
        self.assertEqual(release.channel_of("0.4.0-nightly.202612190317", "stable"), "nightly")
        self.assertEqual(release.channel_of("0.5.0-nightly-v2.202612190402", "stable"), "nightly-v2")
        self.assertEqual(release.channel_of("0.5.0-nightly.202612190341", "nightly-v2"), "nightly")
        self.assertEqual(release.channel_name("nightly-v2"), "nightly-v2 channel")
        self.assertEqual(release.channel_of("0.4.0-pr.42.202612190317", "nightly"), "pr:42")
        self.assertEqual(release.channel_of("0.3.0", "pr:42"), "stable")
        self.assertEqual(release.channel_of("0.3.0-rc.1", "pre"), "pre")

    def test_a_rolling_release_takes_its_version_from_its_archives(self):
        def data(*names):
            return {"tag_name": "nightly", "assets": [{"name": n, "browser_download_url": "u/" + n} for n in names]}

        nightly = "0.4.0-nightly.202612190317"
        got = release.Release.rolling(data(f"h7-{nightly}-x86_64-unknown-linux-gnu.tar.gz", "SHA256SUMS"))
        assert got is not None
        self.assertEqual((got.version, got.tag, got.prerelease), (nightly, "nightly", False))
        self.assertEqual(got.archive_name("x86_64-unknown-linux-gnu"), f"h7-{nightly}-x86_64-unknown-linux-gnu.tar.gz")
        # Empty, or half-way through being replaced: no build to take.
        self.assertIsNone(release.Release.rolling(data("SHA256SUMS")))
        self.assertIsNone(release.Release.rolling(data(
            f"h7-{nightly}-x86_64-unknown-linux-gnu.tar.gz",
            "h7-0.4.0-nightly.202612180317-aarch64-apple-darwin.tar.gz",
        )))
        # A nightly sorts after the release before it and before the next one.
        self.assertTrue(release.newer(nightly, "0.3.0"))
        self.assertTrue(release.newer("0.4.0", nightly))
        self.assertTrue(release.newer(nightly, "0.4.0-nightly.202612180317"))
        self.assertTrue(release.newer("0.4.0-pr.12.202612190317", nightly))

    def test_sums(self):
        h = "a" * 64
        self.assertEqual(release.parse_sums(f"{h}  h7.zip\n{h} *h7.tar.gz\nnoise\n"), {"h7.zip": h, "h7.tar.gz": h})

    def test_unpack_refuses_paths_outside(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bad = root / "bad.zip"
            with zipfile.ZipFile(bad, "w") as z:
                z.writestr("../evil.txt", "x")
            (root / "out").mkdir()
            with self.assertRaises(core.Failure):
                release.unpack(bad, root / "out")
            self.assertFalse((root / "evil.txt").exists())


class InstallArchiveTest(ReleaseCase):
    """``h7up install-archive``, which install.sh and install.ps1 run."""

    def write_archive(self, version: str, corrupt: bool = False, server: str = "") -> tuple[Path, Path]:
        name, data = archive_bytes(version, TARGET, server)
        folder = self.root / "download"
        folder.mkdir(exist_ok=True)
        (folder / "SHA256SUMS").write_text(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
        (folder / name).write_bytes(data + (b"tampered" if corrupt else b""))
        return folder / name, folder / "SHA256SUMS"

    def install(self, *argv: str) -> int:
        self.out.clear()
        return cli.run(["install-archive", *argv], self.system, self.out.append, lambda q: False)

    def test_installs_a_release_as_h7_update_would(self):
        archive, sums = self.write_archive("0.3.0")
        self.assertEqual(self.install(str(archive), "--sums", str(sums), "--no-path"), 0, self.text())
        self.assertEqual(self.versions(), ["0.3.0"])
        self.assertEqual(self.in_use(), "0.3.0")
        state = self.state()
        self.assertEqual((state["mode"], state["channel"], state["version"]), ("release", "stable", "0.3.0"))
        self.assertEqual((state["current"], state["previous"], state["clone"]), ("0.3.0", [], None))
        self.assertTrue((self.home / "bin" / ("h7.cmd" if WINDOWS else "h7")).exists())
        self.assertIn("left your PATH alone", self.text())
        # Then h7 update takes it from there.
        self.github.publish("0.3.1")
        self.assertEqual(self.run_update("--check"), 0, self.text())
        self.assertIn("0.3.0 \u2192 0.3.1", self.text())
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertEqual((self.state()["current"], self.state()["previous"]), ("0.3.1", ["0.3.0"]))

    def test_the_version_in_use_is_never_replaced_untested(self):
        archive, sums = self.write_archive("0.3.0")
        self.assertEqual(self.install(str(archive), "--sums", str(sums), "--no-path"), 0, self.text())
        folder = self.home / "versions" / "0.3.0"
        # Not a whole build, and the server may run from it: left alone.
        (folder / "build.json").unlink()
        self.server.write_text("listening")
        self.assertEqual(self.install(str(archive), "--no-path"), FAILED, self.text())
        self.assertIn("0.3.0 is the version in use", self.text())
        self.assertTrue((folder / f"h7-server{EXE}").is_file())
        self.assertEqual(self.server.read_text(), "listening")
        # Gone altogether: put back, self-tested, and the server restarted.
        shutil.rmtree(folder)
        self.assertEqual(self.install(str(archive), "--no-path"), 0, self.text())
        self.assertIn("self-testing 0.3.0", self.text())
        # Stopped once, before the folder was put back, by the new h7 (the
        # folder had none).
        stops = [line for line in self.log_lines() if line.startswith("h7 stop ")]
        self.assertEqual(len(stops), 1, stops)
        self.assertEqual(self.in_use(), "0.3.0")

    def test_a_failed_repair_of_the_version_in_use_puts_nothing_in_its_place(self):
        archive, sums = self.write_archive("0.3.0")
        self.assertEqual(self.install(str(archive), "--sums", str(sums), "--no-path"), 0, self.text())
        folder = self.home / "versions" / "0.3.0"
        shutil.rmtree(folder)
        self.server.write_text("listening")
        self.log.write_text("")
        broken, _ = self.write_archive("0.3.0", server="0.3.0 deaf")
        # Tried twice: a retry must not take a rejected build as installed.
        for _ in range(2):
            self.assertEqual(self.install(str(broken), "--no-path"), FAILED, self.text())
            self.assertIn("failed its self-test", self.text())
            self.assertNotIn("installed already", self.text())
            self.assertFalse(folder.exists())
            self.assertEqual(self.server.read_text(), "listening")
            self.assertNotIn("h7 stop 0.3.0", self.log_lines())
        archive, _ = self.write_archive("0.3.0")
        self.assertEqual(self.install(str(archive), "--no-path"), 0, self.text())
        self.assertEqual((folder / f"h7-server{EXE}").read_text(), "0.3.0")

    def test_installing_the_version_in_use_again_says_no_window_restarted_it(self):
        archive, sums = self.write_archive("0.3.0")
        self.assertEqual(self.install(str(archive), "--sums", str(sums), "--no-path"), 0, self.text())
        self.server.write_text("listening")
        self.assertEqual(self.install(str(archive), "--no-path"), 0, self.text())
        self.assertIn("0.3.0 is installed already", self.text())
        self.assertNotIn("running again", self.text())
        self.assertEqual(self.server.read_text(), "listening")

    def test_a_bad_checksum_installs_nothing(self):
        archive, sums = self.write_archive("0.3.0", corrupt=True)
        self.assertEqual(self.install(str(archive), "--sums", str(sums)), FAILED)
        self.assertIn("Nothing was installed", self.text())
        self.assertFalse(self.home.exists())

    def test_refuses_a_source_install(self):
        self.home.mkdir()
        (self.home / "install.json").write_text(json.dumps({"mode": "source", "clone": "/src/h7"}))
        archive, _ = self.write_archive("0.3.0")
        self.assertEqual(self.install(str(archive)), FAILED)
        self.assertIn("built from source", self.text())
        self.assertEqual(self.versions(), [])

    def test_never_takes_over_a_source_install_that_came_first(self):
        theirs = {"mode": "source", "clone": "/src/h7", "branch": "main", "current": "0.3.0-abc1234", "previous": []}
        archive, sums = self.write_archive("0.3.0")
        with another_install_meanwhile(theirs):
            self.assertEqual(self.install(str(archive), "--sums", str(sums), "--no-path"), FAILED, self.text())
        self.assertIn("another install put H7", self.text())
        self.assertIn("mode 'source'", self.text())
        self.assertEqual(self.state(), theirs)
        self.assertEqual(self.versions(), [])

    def test_channels_it_records(self):
        archive, sums = self.write_archive("0.3.0-nightly.202612190317")
        self.assertEqual(self.install(str(archive), "--sums", str(sums), "--channel", "nightly", "--no-path"), 0,
                         self.text())
        self.assertEqual(self.state()["channel"], "nightly")
        self.assertEqual(self.install(str(archive), "--channel", "beta"), 2)
        self.assertEqual(self.install(str(archive), "--channel", "pr:12", "--no-path"), 0, self.text())
        self.assertEqual(self.state()["channel"], "pr:12")

    def test_a_name_that_is_no_release_archive(self):
        bad = self.root / "h7.zip"
        bad.write_bytes(b"")
        self.assertEqual(self.install(str(bad)), FAILED)
        self.assertIn("not named like a release archive", self.text())

    def test_archive_parts(self):
        self.assertEqual(
            release.archive_parts("h7-0.3.0-rc.1-x86_64-pc-windows-msvc.zip"), ("0.3.0-rc.1", "x86_64-pc-windows-msvc")
        )
        self.assertEqual(
            release.archive_parts("h7-0.3.0-aarch64-apple-darwin.tar.gz"), ("0.3.0", "aarch64-apple-darwin")
        )
        self.assertIsNone(release.archive_parts("h7-0.3.0-riscv64-linux.tar.gz"))


if __name__ == "__main__":
    unittest.main()
