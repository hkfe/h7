"""The package recipes, .github/scripts/packages.py, on fake release archives
in a temporary folder (no network, no dpkg: the .deb is read back with
the standard library)."""

import gzip
import hashlib
import importlib.util
import io
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / ".github" / "scripts" / "packages.py"

spec = importlib.util.spec_from_file_location("packages", SCRIPT)
packages = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packages)

VERSION = "0.4.0"
TARGETS = (
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
)


def make_archive(folder: Path, version: str, target: str) -> Path:
    top = f"h7-{version}-{target}"
    exe = ".exe" if "windows" in target else ""
    files = {
        f"{top}/h7{exe}": b"h7 binary",
        f"{top}/h7-server{exe}": b"server binary",
        f"{top}/h7pkg/__main__.py": b"",
        f"{top}/h7up/__main__.py": b"",
        f"{top}/LICENSE": b"MIT License\n",
        f"{top}/README.txt": b"readme",
    }
    if "windows" in target:
        path = folder / f"{top}.zip"
        with zipfile.ZipFile(path, "w") as z:
            for name, data in files.items():
                z.writestr(name, data)
        return path
    path = folder / f"{top}.tar.gz"
    with tarfile.open(path, "w:gz") as t:
        for name, data in files.items():
            info = tarfile.TarInfo(name)
            info.size, info.mode, info.mtime = len(data), 0o755, int(time.time())
            t.addfile(info, io.BytesIO(data))
    return path


def read_ar(data: bytes) -> dict:
    assert data.startswith(b"!<arch>\n")
    pos, members = 8, {}
    while pos < len(data):
        header = data[pos : pos + 60]
        assert header[58:60] == b"`\n", header
        name = header[:16].decode().strip()
        size = int(header[48:58].decode().strip())
        members[name] = data[pos + 60 : pos + 60 + size]
        if size % 2:
            assert data[pos + 60 + size : pos + 61 + size] == b"\n"
        pos += 60 + size + (size % 2)
    return members


class PackagesTest(unittest.TestCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir)
        self.archives = {t: make_archive(self.dir, VERSION, t) for t in TARGETS}
        # Not a full archive: never picked up.
        (self.dir / f"h7-server-{VERSION}-x86_64-unknown-linux-gnu.tar.gz").write_bytes(b"x")
        self.found = packages.find_archives(self.dir, VERSION)

    def sha(self, target: str) -> str:
        return hashlib.sha256(self.archives[target].read_bytes()).hexdigest()

    def test_finds_the_full_archives_only(self):
        self.assertEqual(sorted(self.found), sorted(TARGETS))
        with self.assertRaises(SystemExit):
            packages.find_archives(self.dir, "9.9.9")

    def test_homebrew(self):
        rb = packages.homebrew(self.found, VERSION, "hkfe/h7")
        self.assertIn("class H7 < Formula", rb)
        self.assertIn(f'version "{VERSION}"', rb)
        for target in ("aarch64-apple-darwin", "x86_64-apple-darwin", "aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu"):
            self.assertIn(f"/v{VERSION}/h7-{VERSION}-{target}.tar.gz", rb)
            self.assertIn(self.sha(target), rb)
        self.assertNotIn("windows", rb)
        # The macOS block, then its two CPUs.
        mac = rb[rb.index("on_macos do") : rb.index("on_linux do")]
        self.assertIn("on_arm do", mac)
        self.assertIn("aarch64-apple-darwin", mac[mac.index("on_arm do") : mac.index("on_intel do")])
        self.assertIn('(libexec/"packaged-by").write "brew\\n"', rb)
        # Every block, method and class is closed.
        lines = [line.strip() for line in rb.splitlines()]
        opened = sum(1 for line in lines if line.endswith(" do") or line.startswith(("def ", "class ")))
        self.assertEqual(opened, lines.count("end"))

    def test_homebrew_with_only_some_targets(self):
        only = {k: v for k, v in self.found.items() if k == "aarch64-apple-darwin"}
        rb = packages.homebrew(only, VERSION, "hkfe/h7")
        self.assertNotIn("on_linux", rb)
        self.assertNotIn("on_intel", rb)
        self.assertEqual(packages.homebrew({}, VERSION, "hkfe/h7"), "")

    def test_scoop(self):
        manifest = json.loads(packages.scoop(self.found, VERSION, "hkfe/h7"))
        self.assertEqual(manifest["version"], VERSION)
        self.assertEqual(set(manifest["architecture"]), {"64bit", "arm64"})
        x64 = manifest["architecture"]["64bit"]
        self.assertEqual(x64["hash"], self.sha("x86_64-pc-windows-msvc"))
        self.assertEqual(x64["extract_dir"], f"h7-{VERSION}-x86_64-pc-windows-msvc")
        self.assertTrue(x64["url"].endswith(f"/v{VERSION}/h7-{VERSION}-x86_64-pc-windows-msvc.zip"))
        self.assertEqual(manifest["bin"], ["h7.exe", "h7-server.exe"])
        self.assertIn("packaged-by", manifest["post_install"][0])
        auto = manifest["autoupdate"]["architecture"]["arm64"]
        self.assertEqual(auto["url"], "https://github.com/hkfe/h7/releases/download/v$version/h7-$version-aarch64-pc-windows-msvc.zip")

    def test_winget(self):
        files = packages.winget(self.found, VERSION, "hkfe/h7")
        self.assertEqual(sorted(files), ["hkfe.H7.installer.yaml", "hkfe.H7.locale.en-US.yaml", "hkfe.H7.yaml"])
        installer = files["hkfe.H7.installer.yaml"]
        self.assertIn(f"InstallerSha256: {self.sha('x86_64-pc-windows-msvc').upper()}", installer)
        self.assertIn("Architecture: arm64", installer)
        self.assertIn(f"RelativeFilePath: h7-{VERSION}-x86_64-pc-windows-msvc\\h7.exe", installer)
        self.assertIn("PortableCommandAlias: h7-server", installer)
        for text in files.values():
            self.assertIn(f"PackageVersion: {VERSION}\n", text)
            self.assertIn("ManifestVersion: 1.10.0\n", text)
            self.assertTrue(text.startswith("# yaml-language-server: $schema=https://aka.ms/winget-manifest."), text)
            self.assertNotIn("\t", text)

    def test_deb(self):
        name, body = packages.deb(self.found["aarch64-unknown-linux-gnu"], "hkfe/h7", mtime=1700000000)
        self.assertEqual(name, f"h7_{VERSION}_arm64.deb")
        members = read_ar(body)
        self.assertEqual(list(members), ["debian-binary", "control.tar.gz", "data.tar.gz"])
        self.assertEqual(members["debian-binary"], b"2.0\n")
        with tarfile.open(fileobj=io.BytesIO(members["control.tar.gz"])) as t:
            control = t.extractfile("./control").read().decode()
            md5sums = t.extractfile("./md5sums").read().decode()
        self.assertIn(f"Version: {VERSION}\n", control)
        self.assertIn("Architecture: arm64\n", control)
        self.assertIn("Package: h7\n", control)
        self.assertIn("Depends: libc6 (>= 2.28)\n", control)
        self.assertTrue(control.endswith("\n"))
        with tarfile.open(fileobj=io.BytesIO(members["data.tar.gz"])) as t:
            names = {m.name: m for m in t.getmembers()}
            self.assertEqual(t.extractfile("./usr/lib/h7/h7").read(), b"h7 binary")
            self.assertEqual(t.extractfile("./usr/lib/h7/packaged-by").read(), b"deb\n")
            self.assertIn(b"MIT License", t.extractfile("./usr/share/doc/h7/copyright").read())
            unit = t.extractfile("./usr/lib/systemd/user/h7-server.service").read().decode()
        self.assertEqual(names["./usr/lib/h7/h7-server"].mode, 0o755)
        self.assertEqual(names["./usr/bin/h7"].linkname, "../lib/h7/h7")
        self.assertTrue(names["./usr/bin/h7-server"].issym())
        self.assertNotIn("./usr/lib/h7/README.txt", names)
        self.assertTrue(all(m.uid == 0 and m.uname == "root" for m in names.values()))
        self.assertIn("ExecStart=/usr/bin/h7-server", unit)
        self.assertIn("ExecStop=-/usr/bin/h7 stop", unit)
        self.assertIn("usr/lib/h7/h7up/__main__.py", md5sums)
        # Same input and time: the same bytes.
        self.assertEqual(body, packages.deb(self.found["aarch64-unknown-linux-gnu"], "hkfe/h7", mtime=1700000000)[1])

    @unittest.skipUnless(shutil.which("dpkg-deb"), "needs dpkg-deb (Debian, Ubuntu)")
    def test_dpkg_reads_the_deb(self):
        name, body = packages.deb(self.found["x86_64-unknown-linux-gnu"], "hkfe/h7")
        path = self.dir / name
        path.write_bytes(body)
        info = subprocess.run(["dpkg-deb", "--info", str(path)], capture_output=True, text=True)
        self.assertEqual(info.returncode, 0, info.stderr)
        self.assertIn("Package: h7", info.stdout)
        self.assertEqual(subprocess.run(["dpkg-deb", "--field", str(path), "Architecture"],
                                        capture_output=True, text=True).stdout.strip(), "amd64")
        out = self.dir / "x"
        done = subprocess.run(["dpkg-deb", "-x", str(path), str(out)], capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual((out / "usr/bin/h7").resolve(), (out / "usr/lib/h7/h7").resolve())
        self.assertEqual((out / "usr/lib/h7/h7-server").read_bytes(), b"server binary")

    def test_deb_version(self):
        self.assertEqual(packages.deb_version("0.4.0"), "0.4.0")
        self.assertEqual(packages.deb_version("0.4.0-rc.1"), "0.4.0~rc.1")
        with self.assertRaises(SystemExit):
            packages.deb_version("0.4.0-alpha-")

    def test_a_prerelease_deb_keeps_its_name_plain(self):
        make_archive(self.dir, "0.4.0-rc.1", "x86_64-unknown-linux-gnu")
        found = packages.find_archives(self.dir, "0.4.0-rc.1")
        name, body = packages.deb(found["x86_64-unknown-linux-gnu"], "hkfe/h7")
        self.assertEqual(name, "h7_0.4.0-rc.1_amd64.deb")
        with tarfile.open(fileobj=io.BytesIO(read_ar(body)["control.tar.gz"])) as t:
            self.assertIn("Version: 0.4.0~rc.1\n", t.extractfile("./control").read().decode())

    def test_the_command_writes_everything(self):
        out = self.dir / "out"
        done = subprocess.run(
            [sys.executable, str(SCRIPT), str(self.dir), "--version", VERSION, "--out", str(out)],
            capture_output=True, text=True,
        )
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(
            sorted(p.name for p in out.iterdir()),
            sorted([
                "h7.rb", "h7.json", "hkfe.H7.yaml", "hkfe.H7.installer.yaml", "hkfe.H7.locale.en-US.yaml",
                f"h7_{VERSION}_amd64.deb", f"h7_{VERSION}_amd64.deb.sha256",
                f"h7_{VERSION}_arm64.deb", f"h7_{VERSION}_arm64.deb.sha256",
            ]),
        )
        sums = (out / f"h7_{VERSION}_amd64.deb.sha256").read_text()
        self.assertEqual(sums, f"{hashlib.sha256((out / f'h7_{VERSION}_amd64.deb').read_bytes()).hexdigest()}  h7_{VERSION}_amd64.deb\n")


if __name__ == "__main__":
    unittest.main()
