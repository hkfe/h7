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

from h7up import cli, core, release
from h7up.core import EXE, WINDOWS
from h7up.tests.test_h7up import FAKE_H7, FAKE_SERVER, FakeRegistry, FakeSystem

TARGET = "x86_64-pc-windows-msvc" if WINDOWS else "x86_64-unknown-linux-gnu"
PLATFORM = ("Windows", "AMD64") if WINDOWS else ("Linux", "x86_64")


class ReleaseSystem(FakeSystem):
    machine = PLATFORM

    def platform(self):
        return self.machine


def archive_bytes(version: str, target: str) -> tuple[str, bytes]:
    """``h7-<version>-<target>`` as build.yml packs it."""
    top = f"h7-{version}-{target}"
    files = {
        f"{top}/h7{EXE}": version,
        f"{top}/h7-server{EXE}": version,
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
        github = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                github.requests.append(self.path)
                path = self.path.split("?", 1)[0]
                if path == "/repos/hkfe/h7/releases":
                    if github.rate_limited:
                        return self._send(403, b'{"message": "API rate limit exceeded"}',
                                          {"X-RateLimit-Remaining": "0", "X-RateLimit-Reset": str(int(time.time()) + 600)})
                    return self._send(200, json.dumps(github.releases).encode())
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

    def publish(self, version: str, prerelease: bool = False, corrupt: bool = False, targets=(TARGET,)):
        tag = f"v{version}"
        assets, sums = [], []
        for target in targets:
            name, data = archive_bytes(version, target)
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
        # The server was stopped with the h7 that runs, and the new one seeded.
        self.assertIn(f"h7 stop {self.unpacked.name}", self.log_lines())
        self.assertIn("h7-server seed 0.2.1", self.log_lines())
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
        self.assertEqual(self.run_update(), 1)
        self.assertIn("SHA-256", self.text())
        self.assertIn("Nothing was installed", self.text())
        self.assertEqual(self.versions(), [])
        self.assertFalse((self.home / "install.json").exists())
        self.assertFalse((self.home / "current").exists())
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
        self.assertIn("h7 stop 0.2.1", self.log_lines())
        self.assertNotIn(str(self.unpacked), self.text())

    def test_no_build_for_this_platform(self):
        self.github.publish("0.2.1")
        self.system.machine = ("Linux", "riscv64")
        self.assertEqual(self.run_update(), 1)
        self.assertIn("no release build of H7 for Linux riscv64", self.text())
        self.assertIn("install.py", self.text())
        self.assertFalse(self.home.exists())

    def test_a_release_without_this_platforms_archive(self):
        other = "aarch64-apple-darwin"
        self.github.publish("0.2.1", targets=(other,))
        self.assertEqual(self.run_update(), 1)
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

    def test_rate_limit_is_named(self):
        self.github.rate_limited = True
        self.assertEqual(self.run_update("--check"), 1)
        self.assertIn("rate limit", self.text())
        self.assertIn("60 requests an hour", self.text())

    def test_not_an_archive_and_not_installed(self):
        self.system.env["H7_UPDATE_EXE"] = str(self.root / "elsewhere" / f"h7{EXE}")
        self.assertEqual(self.run_update(), 1)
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
        self.assertIsNone(release.target_for("Linux", "aarch64"))
        self.assertIsNone(release.target_for("Windows", "ARM64"))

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

    def write_archive(self, version: str, corrupt: bool = False) -> tuple[Path, Path]:
        name, data = archive_bytes(version, TARGET)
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
        self.assertIn("h7-server seed 0.3.0", self.log_lines())
        self.assertIn("left your PATH alone", self.text())
        # Then h7 update takes it from there.
        self.github.publish("0.3.1")
        self.assertEqual(self.run_update("--check"), 0, self.text())
        self.assertIn("0.3.0 \u2192 0.3.1", self.text())
        self.assertEqual(self.run_update(), 0, self.text())
        self.assertEqual((self.state()["current"], self.state()["previous"]), ("0.3.1", ["0.3.0"]))

    def test_a_bad_checksum_installs_nothing(self):
        archive, sums = self.write_archive("0.3.0", corrupt=True)
        self.assertEqual(self.install(str(archive), "--sums", str(sums)), 1)
        self.assertIn("Nothing was installed", self.text())
        self.assertFalse(self.home.exists())

    def test_refuses_a_source_install(self):
        self.home.mkdir()
        (self.home / "install.json").write_text(json.dumps({"mode": "source", "clone": "/src/h7"}))
        archive, _ = self.write_archive("0.3.0")
        self.assertEqual(self.install(str(archive)), 1)
        self.assertIn("built from source", self.text())
        self.assertEqual(self.versions(), [])

    def test_a_name_that_is_no_release_archive(self):
        bad = self.root / "h7.zip"
        bad.write_bytes(b"")
        self.assertEqual(self.install(str(bad)), 1)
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
