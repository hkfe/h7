#!/usr/bin/env python3
"""Package recipes for a release, made from its archives. Standard library only.

    packages.py DIST --version V [--repo OWNER/NAME] [--out DIR]

DIST holds the release's archives (h7-<V>-<target>.zip or .tar.gz, as
build.yml packs them). Into OUT (default DIST) it writes:

    h7.rb                          a Homebrew formula (macOS and Linux)
    h7.json                        a Scoop manifest (Windows), with checkver
                                   and autoupdate
    hkfe.H7.yaml                   the three winget manifests (version,
    hkfe.H7.installer.yaml         installer, defaultLocale): a portable
    hkfe.H7.locale.en-US.yaml      zip with h7 and h7-server as commands
    h7_<deb version>_<arch>.deb    a Debian package per Linux archive, with
                                   its .sha256 (release.yml lists it in
                                   SHA256SUMS)

Each recipe covers the targets DIST has archives for, and points at the
release's download URLs. Every install it makes holds a `packaged-by`
file next to h7 (brew, scoop, deb), so `h7 update` says which package
manager updates it instead of updating it itself. tag-release.yml copies
the formula and the manifests into this repository (HomebrewFormula/,
packaging/scoop/, packaging/winget/), which serves the tap and the Scoop
install: docs/reference/packages.md.
"""

from __future__ import annotations

import argparse
import gzip
import hashlib
import io
import json
import re
import sys
import tarfile
import time
from pathlib import Path

DESCRIPTION = "Terminal UI and server for the coding agents you already use"
LICENSE = "MIT"
WINGET_ID = "hkfe.H7"
WINGET_MANIFEST = "1.28.0"

#: target -> (Homebrew OS block, Homebrew CPU block)
BREW = {
    "aarch64-apple-darwin": ("on_macos", "on_arm"),
    "x86_64-apple-darwin": ("on_macos", "on_intel"),
    "aarch64-unknown-linux-gnu": ("on_linux", "on_arm"),
    "x86_64-unknown-linux-gnu": ("on_linux", "on_intel"),
}
#: target -> Scoop and winget architecture
WINDOWS = {
    "x86_64-pc-windows-msvc": ("64bit", "x64"),
    "aarch64-pc-windows-msvc": ("arm64", "arm64"),
}
#: target -> Debian architecture
DEBIAN = {
    "x86_64-unknown-linux-gnu": "amd64",
    "aarch64-unknown-linux-gnu": "arm64",
}


class Archive:
    def __init__(self, path: Path, version: str, target: str):
        self.path = path
        self.name = path.name
        self.version = version
        self.target = target
        self.top = self.name[: -len(".zip")] if self.name.endswith(".zip") else self.name[: -len(".tar.gz")]
        self.sha256 = hashlib.sha256(path.read_bytes()).hexdigest()


def fail(message: str) -> None:
    print(f"error: {message}", file=sys.stderr)
    sys.exit(1)


def find_archives(dist: Path, version: str) -> dict[str, Archive]:
    """The full archives of ``version`` in ``dist``, by target (the targets
    some recipe knows; h7-server-* archives are not full ones)."""
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?", version):
        fail(f"{version!r} is not a version")
    found: dict[str, Archive] = {}
    for target in sorted({*BREW, *WINDOWS, *DEBIAN}):
        ext = ".zip" if target in WINDOWS else ".tar.gz"
        path = dist / f"h7-{version}-{target}{ext}"
        if path.is_file():
            found[target] = Archive(path, version, target)
    if not found:
        fail(f"{dist} holds no h7-{version}-<target> archive")
    return found


def download(repo: str, version: str, name: str) -> str:
    return f"https://github.com/{repo}/releases/download/v{version}/{name}"


# --- Homebrew -------------------------------------------------------------------


def homebrew(archives: dict[str, Archive], version: str, repo: str) -> str:
    blocks = []
    for os_block in ("on_macos", "on_linux"):
        inner = []
        for target, (o, cpu) in BREW.items():
            if o != os_block or target not in archives:
                continue
            a = archives[target]
            inner.append(
                f"    {cpu} do\n"
                f'      url "{download(repo, version, a.name)}"\n'
                f'      sha256 "{a.sha256}"\n'
                f"    end\n"
            )
        if inner:
            blocks.append(f"  {os_block} do\n" + "".join(inner) + "  end\n")
    if not blocks:
        return ""
    return (
        "# Made by .github/scripts/packages.py for each release: do not edit by hand.\n"
        "class H7 < Formula\n"
        f'  desc "{DESCRIPTION}"\n'
        f'  homepage "https://github.com/{repo}"\n'
        f'  version "{version}"\n'
        f'  license "{LICENSE}"\n'
        "\n" + "\n".join(blocks) + "\n"
        "  def install\n"
        "    # h7 finds h7-server, h7pkg/ and h7up/ next to itself.\n"
        '    libexec.install Dir["*"]\n'
        '    (libexec/"packaged-by").write "brew\\n"\n'
        '    bin.install_symlink libexec/"h7", libexec/"h7-server"\n'
        "  end\n"
        "\n"
        "  def caveats\n"
        "    <<~EOS\n"
        "      h7 runs the agent CLI you already use: Claude Code (claude) by\n"
        "      default, or Codex, Gemini CLI or OpenCode once turned on in\n"
        "      config.toml. It needs at least one installed and signed in, and\n"
        "      Python 3.9 or newer to install plugins. Update it with: brew upgrade h7\n"
        "    EOS\n"
        "  end\n"
        "\n"
        "  test do\n"
        '    assert_match version.to_s, shell_output("#{bin}/h7-server --version")\n'
        "  end\n"
        "end\n"
    )


# --- Scoop ----------------------------------------------------------------------


def scoop(archives: dict[str, Archive], version: str, repo: str) -> str:
    arch, auto = {}, {}
    for target, (name, _) in WINDOWS.items():
        if target not in archives:
            continue
        a = archives[target]
        arch[name] = {"url": download(repo, version, a.name), "hash": a.sha256, "extract_dir": a.top}
        auto[name] = {
            "url": f"https://github.com/{repo}/releases/download/v$version/h7-$version-{target}.zip",
            "extract_dir": f"h7-$version-{target}",
        }
    if not arch:
        return ""
    manifest = {
        "version": version,
        "description": DESCRIPTION,
        "homepage": f"https://github.com/{repo}",
        "license": LICENSE,
        "notes": "h7 runs the agent CLI you already use: Claude Code (claude) by default, or Codex, Gemini CLI or OpenCode once turned on in config.toml. It needs at least one installed and signed in, and Python 3.9 or newer to install plugins. To update: close H7, run h7 stop, then scoop update h7",
        "architecture": arch,
        "bin": ["h7.exe", "h7-server.exe"],
        "post_install": ["Set-Content -Path \"$dir\\packaged-by\" -Value 'scoop' -Encoding ascii"],
        "checkver": {"github": f"https://github.com/{repo}"},
        "autoupdate": {
            "architecture": auto,
            "hash": {"url": f"https://github.com/{repo}/releases/download/v$version/SHA256SUMS"},
        },
    }
    return json.dumps(manifest, indent=4) + "\n"


# --- winget ---------------------------------------------------------------------


def winget(archives: dict[str, Archive], version: str, repo: str) -> dict[str, str]:
    installers = []
    for target, (_, arch) in WINDOWS.items():
        if target not in archives:
            continue
        a = archives[target]
        installers.append(
            f"- Architecture: {arch}\n"
            f"  InstallerUrl: {download(repo, version, a.name)}\n"
            f"  InstallerSha256: {a.sha256.upper()}\n"
            f"  NestedInstallerFiles:\n"
            f"  - RelativeFilePath: {a.top}\\h7.exe\n"
            f"    PortableCommandAlias: h7\n"
            f"  - RelativeFilePath: {a.top}\\h7-server.exe\n"
            f"    PortableCommandAlias: h7-server\n"
        )
    if not installers:
        return {}
    def head(kind: str) -> str:
        return (
            f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.{kind}.{WINGET_MANIFEST}.schema.json\n"
            "# Made by .github/scripts/packages.py for each release: do not edit by hand.\n"
            f"PackageIdentifier: {WINGET_ID}\n"
            f"PackageVersion: {version}\n"
        )

    tail = f"ManifestVersion: {WINGET_MANIFEST}\n"
    return {
        f"{WINGET_ID}.yaml": head("version") + "DefaultLocale: en-US\nManifestType: version\n" + tail,
        f"{WINGET_ID}.installer.yaml": head("installer")
        + "InstallerType: zip\nNestedInstallerType: portable\nInstallers:\n"
        + "".join(installers)
        + "ManifestType: installer\n"
        + tail,
        f"{WINGET_ID}.locale.en-US.yaml": head("defaultLocale")
        + "PackageLocale: en-US\n"
        + f"Publisher: {repo.split('/')[0]}\n"
        + "PackageName: H7\n"
        + f"PackageUrl: https://github.com/{repo}\n"
        + f"License: {LICENSE}\n"
        + f"LicenseUrl: https://github.com/{repo}/blob/master/LICENSE\n"
        + f"ShortDescription: {DESCRIPTION}\n"
        + f"ReleaseNotesUrl: https://github.com/{repo}/releases/tag/v{version}\n"
        + "ManifestType: defaultLocale\n"
        + tail,
    }


# --- Debian ---------------------------------------------------------------------


def deb_version(version: str) -> str:
    """0.4.0-rc.1 -> 0.4.0~rc.1, which dpkg sorts before 0.4.0. (Only in
    the control file: GitHub renames a ~ in an asset's name.)"""
    if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.]*[0-9A-Za-z])?", version):
        fail(f"{version!r} cannot be a Debian version")
    return version.replace("-", "~", 1)


SYSTEMD_UNIT = """\
# H7's server as a systemd user service:
#   systemctl --user enable --now h7-server
#   loginctl enable-linger "$USER"   # keep it running after you log out
[Unit]
Description=H7 server
Documentation=https://github.com/hkfe/h7

[Service]
Type=simple
ExecStart=/usr/bin/h7-server
# Stopped the way h7 stops it: plugins' pending writes are kept.
ExecStop=-/usr/bin/h7 stop
Restart=on-failure
RestartSec=5
Environment=PATH=%h/.local/bin:/usr/local/bin:/usr/bin:/bin

[Install]
WantedBy=default.target
"""


def _tar(entries: list[tarfile.TarInfo], data: dict[str, bytes], mtime: int) -> bytes:
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.GNU_FORMAT) as t:
        for info in entries:
            info.uid = info.gid = 0
            info.uname = info.gname = "root"
            info.mtime = mtime
            t.addfile(info, io.BytesIO(data[info.name]) if info.isfile() else None)
    out = io.BytesIO()
    with gzip.GzipFile(fileobj=out, mode="wb", mtime=mtime) as z:
        z.write(raw.getvalue())
    return out.getvalue()


def _ar(members: list[tuple[str, bytes]], mtime: int) -> bytes:
    out = io.BytesIO()
    out.write(b"!<arch>\n")
    for name, body in members:
        header = f"{name:<16}{mtime:<12}{0:<6}{0:<6}{'100644':<8}{len(body):<10}`\n".encode("ascii")
        assert len(header) == 60
        out.write(header + body)
        if len(body) % 2:
            out.write(b"\n")
    return out.getvalue()


def deb(archive: Archive, repo: str, mtime: int | None = None) -> tuple[str, bytes]:
    """A .deb of a Linux archive: /usr/lib/h7/ (h7, h7-server, h7pkg/,
    h7up/, packaged-by), /usr/bin/h7 and /usr/bin/h7-server, and a
    systemd user unit."""
    arch = DEBIAN[archive.target]
    stamp = int(time.time()) if mtime is None else mtime
    entries: list[tarfile.TarInfo] = []
    data: dict[str, bytes] = {}

    def folder(name: str) -> None:
        if any(e.name == name for e in entries):
            return
        info = tarfile.TarInfo(name)
        info.type, info.mode = tarfile.DIRTYPE, 0o755
        entries.append(info)

    def file(name: str, body: bytes, mode: int = 0o644) -> None:
        parts = name.split("/")
        for i in range(2, len(parts)):
            folder("/".join(parts[:i]))
        info = tarfile.TarInfo(name)
        info.size, info.mode = len(body), mode
        entries.append(info)
        data[name] = body

    def link(name: str, target: str) -> None:
        info = tarfile.TarInfo(name)
        info.type, info.linkname, info.mode = tarfile.SYMTYPE, target, 0o777
        entries.append(info)

    folder(".")
    folder("./usr")
    license_text = b""
    with tarfile.open(archive.path, "r:gz") as t:
        for m in t.getmembers():
            if not m.isfile():
                continue
            parts = m.name.split("/")
            if len(parts) < 2 or parts[0] != archive.top or ".." in parts:
                fail(f"{archive.name} holds {m.name!r}, outside {archive.top}/")
            rel = "/".join(parts[1:])
            extracted = t.extractfile(m)
            assert extracted is not None
            if rel == "LICENSE":
                license_text = extracted.read()
                continue
            if rel in ("README.txt", "CHANGELOG.md"):
                continue
            mode = 0o755 if rel in ("h7", "h7-server") else 0o644
            file(f"./usr/lib/h7/{rel}", extracted.read(), mode)
    if "./usr/lib/h7/h7" not in data or "./usr/lib/h7/h7-server" not in data:
        fail(f"{archive.name} has no h7 or h7-server")
    file("./usr/lib/h7/packaged-by", b"deb\n")
    folder("./usr/bin")
    link("./usr/bin/h7", "../lib/h7/h7")
    link("./usr/bin/h7-server", "../lib/h7/h7-server")
    file("./usr/lib/systemd/user/h7-server.service", SYSTEMD_UNIT.encode())
    file(
        "./usr/share/doc/h7/copyright",
        f"H7 (https://github.com/{repo})\nLicense: {LICENSE}\n\n".encode() + license_text,
    )
    # Debian's way: each file rounded up to a KiB, one for each other entry.
    size_kib = sum((len(b) + 1023) // 1024 for b in data.values()) + sum(1 for e in entries if not e.isfile())
    control = (
        "Package: h7\n"
        f"Version: {deb_version(archive.version)}\n"
        f"Architecture: {arch}\n"
        f"Maintainer: {repo.split('/')[0]} <{repo.split('/')[0]}@users.noreply.github.com>\n"
        f"Installed-Size: {size_kib}\n"
        # h7-server is built against glibc 2.28 with its C++ runtime linked
        # in; h7 (Bun) needs glibc only.
        "Depends: libc6 (>= 2.28)\n"
        "Recommends: python3 (>= 3.9), git\n"
        "Section: devel\n"
        "Priority: optional\n"
        f"Homepage: https://github.com/{repo}\n"
        f"Description: {DESCRIPTION}\n"
        " H7 runs coding-agent chats in a terminal UI (h7), served by a\n"
        " long-running server (h7-server) that keeps them going between windows.\n"
        " It runs the agent CLI you already use: Claude Code (claude) by default,\n"
        " or Codex, Gemini CLI or OpenCode once turned on in config.toml.\n"
    )
    md5sums = "".join(
        f"{hashlib.md5(body).hexdigest()}  {name[2:]}\n" for name, body in sorted(data.items())
    )
    control_entries = []
    control_data = {"./control": control.encode(), "./md5sums": md5sums.encode()}
    root = tarfile.TarInfo(".")
    root.type, root.mode = tarfile.DIRTYPE, 0o755
    control_entries.append(root)
    for name, body in control_data.items():
        info = tarfile.TarInfo(name)
        info.size, info.mode = len(body), 0o644
        control_entries.append(info)
    body = _ar(
        [
            ("debian-binary", b"2.0\n"),
            ("control.tar.gz", _tar(control_entries, control_data, stamp)),
            ("data.tar.gz", _tar(entries, data, stamp)),
        ],
        stamp,
    )
    return f"h7_{archive.version}_{arch}.deb", body


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("dist", type=Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--repo", default="hkfe/h7")
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    out = args.out or args.dist
    out.mkdir(parents=True, exist_ok=True)
    archives = find_archives(args.dist, args.version)
    written = []

    def write(name: str, body: bytes | str) -> None:
        path = out / name
        if isinstance(body, str):
            path.write_text(body, encoding="utf-8", newline="\n")
        else:
            path.write_bytes(body)
        written.append(name)

    text = homebrew(archives, args.version, args.repo)
    if text:
        write("h7.rb", text)
    text = scoop(archives, args.version, args.repo)
    if text:
        write("h7.json", text)
    for name, text in winget(archives, args.version, args.repo).items():
        write(name, text)
    for target in DEBIAN:
        if target in archives:
            name, body = deb(archives[target], args.repo)
            write(name, body)
            write(name + ".sha256", f"{hashlib.sha256(body).hexdigest()}  {name}\n")
    print("wrote " + ", ".join(written))


if __name__ == "__main__":
    main()
