"""install.sh and install.ps1 against a fake release on 127.0.0.1.

A ThreadingHTTPServer plays GitHub: the Releases API (/repos/hkfe/h7/...),
the downloads (/download/v<version>/<file>), a tampered copy of them
(/bad/...), and the scripts themselves (/install.sh, /install.ps1, for the
piped forms). Two releases, 0.8.0 and 0.9.0, each with an archive for
every target, built as build.yml packs them, around this checkout's
packaging/h7up and stand-in h7 and h7-server programs. Nothing leaves the
machine. install.sh runs outside Windows, install.ps1 on Windows:

    python packaging/install/tests/test_install.py -v

The tests that run a script with no options (the piped forms) take the
defaults, which put <home>/bin on the PATH: they run only in CI (CI is
set), where that PATH is thrown away.
"""

from __future__ import annotations

import hashlib
import http.server
import io
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import unittest
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
INSTALL = HERE.parent
REPO = INSTALL.parent.parent
WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
IN_CI = bool(os.environ.get("CI"))
TARGETS = (
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
)
VERSIONS = ("0.8.0", "0.9.0")
#: The rolling release `nightly` holds this one.
NIGHTLY = "0.10.0-nightly.202612190341"


def stand_in(name: str, version: str) -> bytes:
    """h7 or h7-server. Outside Windows a script that answers --version;
    on Windows only a file with the name."""
    if name == "h7":
        return f'#!/bin/sh\n[ "$1" = --version ] && echo "h7 {version}"\nexit 0\n'.encode()
    return b"#!/bin/sh\nexit 0\n"


def archive(version: str, target: str) -> tuple[str, bytes]:
    top = f"h7-{version}-{target}"
    exe = ".exe" if "windows" in target else ""
    files = {
        f"{top}/h7{exe}": (stand_in("h7", version), 0o755),
        f"{top}/h7-server{exe}": (stand_in("h7-server", version), 0o755),
        f"{top}/h7pkg/__main__.py": (b"", 0o644),
        f"{top}/README.txt": (f"h7 {version} ({target})\n".encode(), 0o644),
    }
    for path in sorted((REPO / "packaging" / "h7up").rglob("*.py")):
        rel = path.relative_to(REPO / "packaging" / "h7up")
        if rel.parts[0] != "tests":
            files[f"{top}/h7up/{rel.as_posix()}"] = (path.read_bytes(), 0o644)
    buf = io.BytesIO()
    if exe:
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as z:
            for name, (data, _) in files.items():
                z.writestr(name, data)
        return top + ".zip", buf.getvalue()
    with tarfile.open(fileobj=buf, mode="w:gz") as t:
        dirs = sorted({str(Path(n).parent.as_posix()) for n in files} | {top})
        for d in dirs:
            info = tarfile.TarInfo(d)
            info.type, info.mode, info.mtime = tarfile.DIRTYPE, 0o755, int(time.time())
            t.addfile(info)
        for name, (data, mode) in files.items():
            info = tarfile.TarInfo(name)
            info.size, info.mode, info.mtime = len(data), mode, int(time.time())
            t.addfile(info, io.BytesIO(data))
    return top + ".tar.gz", buf.getvalue()


class FakeGitHub:
    def __init__(self):
        self.files: dict[str, bytes] = {}
        self.bad: dict[str, bytes] = {}
        self.releases: list[dict] = []
        github = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                path = self.path.split("?", 1)[0]
                if path == "/repos/hkfe/h7/releases":
                    return self.send(200, json.dumps(github.releases).encode())
                if path == "/repos/hkfe/h7/releases/latest":
                    return self.send(200, json.dumps(github.releases[0], indent=2).encode())
                if path == "/repos/hkfe/h7/releases/tags/nightly":
                    return self.send(200, json.dumps(github.nightly).encode())
                if path in ("/install.sh", "/install.ps1"):
                    return self.send(200, (INSTALL / path[1:]).read_bytes())
                for prefix, files in (("/download/", github.files), ("/bad/", github.bad)):
                    if path.startswith(prefix) and path[len(prefix) :] in files:
                        return self.send(200, files[path[len(prefix) :]])
                self.send(404, b"not found")

            def send(self, code, body):
                self.send_response(code)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        for version in VERSIONS:
            tag = f"v{version}"
            sums, assets = [], []
            for target in TARGETS:
                name, data = archive(version, target)
                self.files[f"{tag}/{name}"] = data
                self.bad[f"{tag}/{name}"] = data + b"tampered"
                sums.append(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
                assets.append({"name": name, "browser_download_url": self.url(f"/download/{tag}/{name}")})
            self.files[f"{tag}/SHA256SUMS"] = self.bad[f"{tag}/SHA256SUMS"] = "".join(sums).encode()
            assets.append({"name": "SHA256SUMS", "browser_download_url": self.url(f"/download/{tag}/SHA256SUMS")})
            self.releases.insert(
                0,
                {
                    "tag_name": tag,
                    "html_url": f"https://github.com/hkfe/h7/releases/tag/{tag}",
                    "prerelease": False,
                    "draft": False,
                    "assets": assets,
                },
            )

        # The nightly: its server-only archives come first in SHA256SUMS, and
        # are never taken.
        sums, assets = [], []
        for target in TARGETS:
            ext = ".zip" if "windows" in target else ".tar.gz"
            server = f"h7-server-{NIGHTLY}-{target}{ext}"
            self.files[f"nightly/{server}"] = b"server only"
            sums.append(f"{hashlib.sha256(b'server only').hexdigest()}  {server}\n")
        for target in TARGETS:
            name, data = archive(NIGHTLY, target)
            self.files[f"nightly/{name}"] = data
            sums.append(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
            assets.append({"name": name, "browser_download_url": self.url(f"/download/nightly/{name}")})
        self.files["nightly/SHA256SUMS"] = "".join(sums).encode()
        assets.append({"name": "SHA256SUMS", "browser_download_url": self.url("/download/nightly/SHA256SUMS")})
        self.nightly = {"tag_name": "nightly", "html_url": "https://github.com/hkfe/h7/releases/tag/nightly",
                        "prerelease": True, "draft": False, "assets": assets}

    def url(self, path: str) -> str:
        return f"http://127.0.0.1:{self.server.server_address[1]}{path}"

    def close(self):
        self.server.shutdown()
        self.server.server_close()


class InstallCase(unittest.TestCase):
    github: FakeGitHub

    @classmethod
    def setUpClass(cls):
        cls.github = FakeGitHub()

    @classmethod
    def tearDownClass(cls):
        cls.github.close()

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.home = self.root / "h7 home"
        self.user = self.root / "user"
        self.user.mkdir()
        env = {k: v for k, v in os.environ.items() if not k.startswith("H7_")}
        env.update(
            {
                "H7_RELEASES_API": self.github.url("/repos/hkfe/h7"),
                "H7_RELEASES_DOWNLOAD": self.github.url("/download"),
                "NO_PROXY": "127.0.0.1",
                "no_proxy": "127.0.0.1",
            }
        )
        if not WINDOWS:
            env.update({"HOME": str(self.user), "SHELL": "/bin/bash"})
        self.env = env

    def tearDown(self):
        self._tmp.cleanup()

    def run_script(self, *args: str, env=None, stdin=None, command=None) -> subprocess.CompletedProcess:
        if command is None:
            if WINDOWS:
                command = ["powershell", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                           "-File", str(INSTALL / "install.ps1"), *args]
            else:
                command = ["sh", str(INSTALL / "install.sh"), *args]
        done = subprocess.run(
            command,
            env=env or self.env,
            stdin=subprocess.DEVNULL if stdin is None else stdin,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=NO_WINDOW,
            # No terminal to ask on: install.sh would otherwise ask on /dev/tty.
            start_new_session=not WINDOWS,
            timeout=300,
        )
        print(f"\n$ {' '.join(command)}\n{done.stdout}{done.stderr}", file=sys.stderr)
        return done

    def args(self, *more: str) -> list[str]:
        """The options, spelled for this platform's script."""
        names = {
            "--yes": "-Yes",
            "--version": "-Version",
            "--dir": "-Dir",
            "--no-path": "-NoPath",
            "--channel": "-Channel",
            "--from-source": "-FromSource",
            "--help": "-Help",
            "--uninstall": "-Uninstall",
        }
        return [names.get(a, a) if WINDOWS else a for a in more]

    def check_installed(self, version: str, home: Path = None, channel: str = "stable") -> dict:
        home = home or self.home
        state = json.loads((home / "install.json").read_text(encoding="utf-8"))
        self.assertEqual(state["mode"], "release")
        self.assertEqual(state["channel"], channel)
        self.assertEqual(state["version"], version)
        self.assertEqual(state["current"], version)
        self.assertIsNone(state["clone"])
        self.assertEqual((home / "current").read_text(encoding="utf-8"), version)
        folder = home / "versions" / version
        for name in (f"h7{EXE}", f"h7-server{EXE}", "build.json", "h7up/__main__.py", "h7up/cli.py", "h7pkg/__main__.py"):
            self.assertTrue((folder / name).is_file(), name)
        self.assertEqual([p.name for p in (home / "versions").iterdir() if p.name.startswith(".")], [])
        if WINDOWS:
            self.assertTrue((home / "bin" / "h7.cmd").is_file())
            self.assertTrue((home / "bin" / "h7-server.cmd").is_file())
        else:
            # A home other than ~/.h7: launchers that know it, and a link to h7up.
            launcher = home / "bin" / "h7"
            self.assertIn("H7_HOME", launcher.read_text())
            self.assertTrue((home / "bin" / "h7up").is_symlink())
            ran = subprocess.run([str(launcher), "--version"], capture_output=True, text=True)
            self.assertEqual(ran.stdout.strip(), f"h7 {version}")
        return state

    def update_check(self, home: Path = None) -> str:
        """``h7 update --check`` as h7 runs it: the installed h7up, against the fake."""
        home = home or self.home
        current = (home / "current").read_text(encoding="utf-8")
        env = dict(self.env, H7_HOME=str(home))
        done = subprocess.run(
            [sys.executable, "-I", "-B", str(home / "versions" / current / "h7up"), "update", "--check"],
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            creationflags=NO_WINDOW,
        )
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        return done.stdout


class InstallTest(InstallCase):
    def test_help(self):
        done = self.run_script(*self.args("--help"))
        self.assertEqual(done.returncode, 0)
        self.assertIn("Installs H7", done.stdout)
        self.assertIn(self.args("--uninstall")[0], done.stdout)
        self.assertNotIn("\x1b", done.stdout)
        done = self.run_script(*self.args("--help"), env=dict(self.env, H7_INSTALL_UI="tty", COLUMNS="80"))
        self.assertIn("\x1b[", done.stdout)
        self.assertIn("Options", done.stdout)

    def test_steps_and_summary(self):
        # Off a terminal: numbered steps, one status word each, plain lines.
        done = self.run_script(*self.args("--yes", "--dir", str(self.home), "--no-path"))
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        out = done.stdout
        self.assertNotIn("\x1b", out)
        for line in ("[1/7] release  ok   v0.9.0 (stable, the latest)", "[3/7] verify   ok   checked its SHA-256",
                     "[5/7] install  ok   installed h7 0.9.0", "[6/7] path     skip left your PATH alone"):
            self.assertIn(line, out)
        self.assertIn("H7 0.9.0 is installed", out)
        self.assertIn("uninstall", out)
        # As on a terminal: colours, the box, and no colours with NO_COLOR.
        tty = dict(self.env, H7_INSTALL_UI="tty", COLUMNS="72")
        done = self.run_script(*self.args("--yes", "--dir", str(self.home), "--no-path"), env=tty)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("\x1b[", done.stdout)
        self.assertIn("\u256d", done.stdout)
        for line in done.stdout.replace("\r", "\n").splitlines():
            plain = line
            while "\x1b[" in plain:
                start = plain.index("\x1b[")
                end = start + 2
                while end < len(plain) and not plain[end].isalpha():
                    end += 1
                plain = plain[:start] + plain[end + 1:]
            self.assertLessEqual(len(plain), 72, plain)
        done = self.run_script(*self.args("--yes", "--dir", str(self.home), "--no-path"), env=dict(tty, NO_COLOR="1"))
        self.assertNotIn("\x1b[38", done.stdout)
        self.assertIn("\u256d", done.stdout)

    def test_the_summary_names_the_agent_clis_found(self):
        # H7 installs no agent CLI: the summary says which it found on the PATH.
        tools = self.root / "tools"
        tools.mkdir()
        fake = tools / ("claude.cmd" if WINDOWS else "claude")
        fake.write_text("@echo 2.1.356\r\n" if WINDOWS else "#!/bin/sh\necho 2.1.356\n", encoding="utf-8")
        fake.chmod(0o755)
        env = dict(self.env, PATH=str(tools) + os.pathsep + self.env.get("PATH", ""))
        done = self.run_script(*self.args("--yes", "--dir", str(self.home), "--no-path"), env=env)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertRegex(done.stdout, r"agents\s+claude")
        self.assertNotIn("none found", done.stdout)

    def test_uninstall(self):
        done = self.run_script(*self.args("--yes", "--dir", str(self.home), "--no-path"))
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        # No terminal to confirm on and no --yes: nothing is removed.
        done = self.run_script(*self.args("--uninstall", "--dir", str(self.home)))
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("needs a yes", done.stdout + done.stderr)
        self.assertTrue((self.home / "install.json").is_file())
        done = self.run_script(*self.args("--uninstall", "--yes", "--dir", str(self.home)))
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("H7 is uninstalled", done.stdout)
        self.assertFalse(self.home.exists())
        # A folder that is not H7's is never removed.
        other = self.root / "other"
        other.mkdir()
        (other / "keep.txt").write_text("mine")
        done = self.run_script(*self.args("--uninstall", "--yes", "--dir", str(other)))
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("does not look like an H7 folder", done.stdout + done.stderr)
        self.assertTrue((other / "keep.txt").is_file())

    def test_latest_release(self):
        done = self.run_script(*self.args("--yes", "--dir", str(self.home), "--no-path"))
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("checked its SHA-256", done.stdout)
        self.assertIn("left your PATH alone", done.stdout)
        self.check_installed("0.9.0")
        self.assertIn("H7 is up to date: 0.9.0", self.update_check())
        # Again: nothing to download into versions, same state.
        done = self.run_script(*self.args("--yes", "--dir", str(self.home), "--no-path"))
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("installed already", done.stdout)
        self.check_installed("0.9.0")

    def test_a_given_version_then_h7_update_sees_the_newer(self):
        done = self.run_script(*self.args("--yes", "--version", "0.8.0", "--dir", str(self.home), "--no-path"))
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.check_installed("0.8.0")
        self.assertIn("update available: 0.8.0 \u2192 0.9.0", self.update_check())

    def test_the_nightly_build(self):
        done = self.run_script(*self.args("--yes", "--channel", "nightly", "--dir", str(self.home), "--no-path"))
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn(f"{NIGHTLY} (nightly)", done.stdout)
        self.assertIn("checked its SHA-256", done.stdout)
        self.check_installed(NIGHTLY, channel="nightly")
        # h7 update follows the nightly from then on.
        self.assertIn(f"H7 is up to date: {NIGHTLY}", self.update_check())

    @unittest.skipUnless(WINDOWS, "install.ps1 only: PowerShell matches -Channel case-blind")
    def test_a_channel_in_capitals_is_recorded_in_lowercase(self):
        done = self.run_script(*self.args("--yes", "--channel", "Nightly", "--dir", str(self.home), "--no-path"))
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.check_installed(NIGHTLY, channel="nightly")

    def test_nightly_takes_no_version(self):
        done = self.run_script(*self.args("--yes", "--channel", "nightly", "--version", "0.8.0", "--dir", str(self.home)))
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("does not go with", done.stdout + done.stderr)
        self.assertFalse(self.home.exists())

    def test_a_bad_checksum_installs_nothing(self):
        env = dict(self.env, H7_RELEASES_DOWNLOAD=self.github.url("/bad"))
        done = self.run_script(*self.args("--yes", "--dir", str(self.home), "--no-path"), env=env)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("SHA-256 MISMATCH", done.stdout + done.stderr)
        self.assertIn("Nothing was installed", done.stdout + done.stderr)
        self.assertFalse((self.home / "install.json").exists())
        self.assertFalse((self.home / "versions").exists())

    def test_a_missing_version_fails(self):
        done = self.run_script(*self.args("--yes", "--version", "9.9.9", "--dir", str(self.home), "--no-path"))
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("v9.9.9", done.stdout + done.stderr)
        self.assertFalse((self.home / "install.json").exists())

    def test_from_source_names_what_is_missing(self):
        # A PATH with Python and the shell's basics, and no git, Rust or Node.
        tools = self.root / "tools"
        tools.mkdir()
        if WINDOWS:
            system = Path(os.environ.get("SystemRoot", "C:\\Windows")) / "System32"
            path = f"{system};{system / 'WindowsPowerShell' / 'v1.0'};{Path(sys.executable).parent}"
        else:
            for name in ("sh", "uname", "mktemp", "rm", "cat", "sed", "awk", "grep", "head", "cut", "dirname", "mkdir"):
                found = shutil.which(name)
                if found:
                    os.symlink(found, tools / name)
            os.symlink(sys.executable, tools / "python3")
            path = str(tools)
        env = dict(self.env, PATH=path)
        done = self.run_script(*self.args("--yes", "--from-source", "--dir", str(self.home), "--no-path"), env=env)
        self.assertNotEqual(done.returncode, 0)
        out = done.stdout + done.stderr
        for needed in ("git", "Rust", "Node.js"):
            self.assertIn(needed, out)
        self.assertFalse((self.home / "src").exists())

    @unittest.skipIf(WINDOWS, "shell startup files are for install.sh")
    def test_path_goes_into_the_shell_startup_file(self):
        rc = self.user / (".bash_profile" if sys.platform == "darwin" else ".bashrc")
        for _ in range(2):
            done = self.run_script("--yes", "--dir", str(self.home))
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(rc.read_text().count(f'export PATH="{self.home / "bin"}:$PATH"'), 1)
        # --uninstall takes the line out again, and nothing else.
        rc.write_text("alias ll='ls -l'\n" + rc.read_text())
        done = self.run_script("--uninstall", "--yes", "--dir", str(self.home))
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertNotIn(str(self.home / "bin"), rc.read_text())
        self.assertIn("alias ll='ls -l'", rc.read_text())

    @unittest.skipUnless(IN_CI, "takes the defaults, which change the PATH: CI only")
    def test_piped_with_no_terminal_takes_the_defaults(self):
        env = dict(self.env, H7_HOME=str(self.home))
        if WINDOWS:
            command = ["powershell", "-NoProfile", "-NonInteractive", "-Command",
                       f"irm {self.github.url('/install.ps1')} | iex"]
            done = self.run_script(env=env, command=command)
        else:
            command = ["sh", "-c", f"curl -fsSL {self.github.url('/install.sh')} | sh"]
            done = self.run_script(env=env, command=command)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertIn("no ", done.stdout)
        self.assertIn("taking the defaults", done.stdout)
        self.check_installed("0.9.0")
        if WINDOWS:
            # On the user's PATH, which a new terminal reads from the registry,
            # and on this PowerShell's, checked before it says so. (Off CI, an
            # h7 on this PC's PATH that comes first is named instead.)
            out = done.stdout
            self.assertIn("[6/7] path     ok   added ", out)
            self.assertIn("h7 runs in this PowerShell now", out)
            self.assertTrue("[7/7] check    ok   h7 runs " in out or "A new terminal runs" in out, out)


if __name__ == "__main__":
    unittest.main()
