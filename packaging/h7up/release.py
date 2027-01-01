"""Release mode: builds come from the archives on hkfe/h7's GitHub Releases.

The second origin of builds next to ``source``. ``latest(channel)`` asks
the Releases API (no token: 60 requests an hour per address) which
release is newest (see ``CHANNELS``: tagged releases, the rolling
``nightly`` release of staging, ``nightly-v2`` of the v2 branch, or a pull
request's ``preview-pr-<N>``); ``stage(release, target, folder, say)`` downloads that
release's archive for this platform and ``SHA256SUMS``, checks the
archive's SHA-256, and unpacks it into ``folder``, returning the folder
that holds h7, h7-server, h7pkg/ and h7up/. Everything after that (moving
it into ``versions/``, stopping the server, switching ``bin/``) is
shared with source mode.

Archives are named ``h7-<version>-<target>.zip`` (Windows) or
``.tar.gz``, and hold one folder of the same name (see
``.github/workflows/build.yml``). Standard library only: urllib, which
follows GitHub's redirects to its download host.
"""

from __future__ import annotations

import hashlib
import json
import platform
import re
import tarfile
import time
import urllib.error
import urllib.request
import zipfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable, Optional

from . import ui
from .core import Failure, Say

REPO = "hkfe/h7"
#: The Releases API of ``REPO``. ``H7_RELEASES_API`` replaces it (tests
#: point it at a local server).
API = f"https://api.github.com/repos/{REPO}"
RELEASES_PAGE = f"https://github.com/{REPO}/releases"
INSTALL_PY = f"https://github.com/{REPO}#install"
USER_AGENT = "h7-update"
TIMEOUT = 60.0

#: (``platform.system()``, ``platform.machine()``) -> the target a release
#: has an archive for.
TARGETS = {
    ("windows", "amd64"): "x86_64-pc-windows-msvc",
    ("windows", "x86_64"): "x86_64-pc-windows-msvc",
    ("linux", "x86_64"): "x86_64-unknown-linux-gnu",
    ("linux", "amd64"): "x86_64-unknown-linux-gnu",
    ("darwin", "arm64"): "aarch64-apple-darwin",
    ("darwin", "aarch64"): "aarch64-apple-darwin",
    ("darwin", "x86_64"): "x86_64-apple-darwin",
    ("linux", "aarch64"): "aarch64-unknown-linux-gnu",
    ("linux", "arm64"): "aarch64-unknown-linux-gnu",
    ("windows", "arm64"): "aarch64-pc-windows-msvc",
    ("windows", "aarch64"): "aarch64-pc-windows-msvc",
}

#: Which releases ``h7 update`` takes (``--channel``). ``stable``: releases
#: only; ``pre``: pre-releases (``0.3.0-rc.1``) too (``--pre``);
#: ``nightly``: the rolling release ``nightly``, built from staging every
#: night (``nightly.yml``), or a newer stable release; ``nightly-v2``: the
#: same for the rolling release ``nightly-v2``, built from the ``v2``
#: branch (0.5.0 work, until it merges into staging). One more,
#: ``pr:<N>`` (``--pr N``), follows the preview builds of pull request N,
#: the rolling release ``preview-pr-<N>`` (``preview.yml``).
CHANNELS = ("stable", "pre", "nightly", "nightly-v2")
#: The rolling channels: each is a release of the same tag, built from a
#: branch every night.
NIGHTLY_TAGS = ("nightly", "nightly-v2")


def preview_tag(number: int) -> str:
    return f"preview-pr-{number}"


def preview_number(channel: Optional[str]) -> Optional[int]:
    """N for the channel ``pr:<N>``; None for any other."""
    m = re.fullmatch(r"pr:([1-9][0-9]{0,8})", channel or "")
    return int(m.group(1)) if m else None


def known_channel(channel: Optional[str]) -> bool:
    return channel in CHANNELS or preview_number(channel) is not None


def channel_of(version: str, following: Optional[str]) -> str:
    """The channel a build of ``version`` belongs to, for the one in use
    after ``h7 update --rollback``: a nightly or preview build's own, else
    the stable or pre channel that was followed."""
    m = re.search(r"-(nightly-v2|nightly|pr)\.(?:([1-9][0-9]*)\.)?", version)
    if m and m.group(1) in NIGHTLY_TAGS:
        return m.group(1)
    if m and m.group(2):
        return f"pr:{m.group(2)}"
    return following if following in ("stable", "pre") else "stable"


def channel_name(channel: str) -> str:
    """How messages name a channel."""
    number = preview_number(channel)
    return f"preview builds of pull request #{number}" if number is not None else f"{channel} channel"


def target_for(system: str, machine: str) -> Optional[str]:
    return TARGETS.get((system.lower(), machine.lower()))


def this_target() -> Optional[str]:
    return target_for(platform.system(), platform.machine())


def no_build_message(system: str, machine: str) -> str:
    return (
        f"there is no release build of H7 for {system} {machine} (builds exist for "
        f"{', '.join(sorted(set(TARGETS.values())))}). Build it from source with "
        f"install.py instead: {INSTALL_PY}"
    )


def version_key(version: str) -> Optional[tuple]:
    """A sort key for ``X.Y.Z[-pre]`` (a leading ``v`` is ignored); None if
    ``version`` is not one. A pre-release sorts before its release."""
    m = re.fullmatch(r"v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?", version.strip())
    if not m:
        return None
    numbers = tuple(int(m.group(i)) for i in (1, 2, 3))
    pre = m.group(4)
    if not pre:
        return numbers + ((1,),)
    parts = tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in pre.split("."))
    return numbers + ((0,) + parts,)


def newer(candidate: str, than: Optional[str]) -> bool:
    a = version_key(candidate)
    if a is None:
        return False
    b = version_key(than or "")
    return b is None or a > b


@dataclass
class Release:
    version: str
    tag: str
    url: str
    prerelease: bool = False
    draft: bool = False
    #: Asset name -> its download URL.
    assets: dict = field(default_factory=dict)

    @classmethod
    def from_json(cls, data: dict) -> Optional["Release"]:
        tag = str(data.get("tag_name") or "")
        if version_key(tag) is None:
            return None
        return cls(
            version=tag[1:] if tag.startswith("v") else tag,
            tag=tag,
            url=str(data.get("html_url") or f"{RELEASES_PAGE}/tag/{tag}"),
            prerelease=bool(data.get("prerelease")),
            draft=bool(data.get("draft")),
            assets={
                str(a.get("name")): str(a.get("browser_download_url"))
                for a in data.get("assets") or []
                if a.get("name") and a.get("browser_download_url")
            },
        )

    @classmethod
    def rolling(cls, data: dict) -> Optional["Release"]:
        """A rolling release (``nightly``, ``preview-pr-<N>``): its tag is no
        version, and moves to each new build, so the version comes from its
        archives' names. None when it holds no archive (yet)."""
        tag = str(data.get("tag_name") or "")
        names = [str(a.get("name") or "") for a in data.get("assets") or []]
        versions = sorted({parts[0] for parts in map(archive_parts, names) if parts})
        if not tag or len(versions) != 1:
            # None, or a half-replaced release with two builds: wait for it.
            return None
        release = cls.from_json({**data, "tag_name": "v" + versions[0]})
        if release is None:
            return None
        release.tag = tag
        release.url = str(data.get("html_url") or f"{RELEASES_PAGE}/tag/{tag}")
        return release

    def archive_name(self, target: str) -> str:
        ext = ".zip" if "windows" in target else ".tar.gz"
        return f"h7-{self.version}-{target}{ext}"


def pick(releases: list[Release], channel: str) -> Optional[Release]:
    """The newest tagged release the channel takes (``nightly`` and
    ``nightly-v2`` take the stable ones here; ``Releases.latest`` adds the
    nightly build)."""
    if channel not in CHANNELS:
        raise Failure(f"unknown channel {channel!r} (known: {', '.join(CHANNELS)})")
    taken = [r for r in releases if not r.draft and (channel == "pre" or not r.prerelease)]
    return max(taken, key=lambda r: version_key(r.version), default=None)


def parse_sums(text: str) -> dict[str, str]:
    """``SHA256SUMS`` (``sha256sum``'s or ``shasum``'s lines): name -> hash."""
    sums = {}
    for line in text.splitlines():
        m = re.match(r"^([0-9a-fA-F]{64})\s+\*?(.+?)\s*$", line)
        if m:
            sums[Path(m.group(2)).name] = m.group(1).lower()
    return sums


class Releases:
    def __init__(self, env: dict[str, str]):
        self.api = (env.get("H7_RELEASES_API") or API).rstrip("/")

    def _open(self, url: str, accept: str):
        request = urllib.request.Request(url, headers={"User-Agent": USER_AGENT, "Accept": accept})
        try:
            return urllib.request.urlopen(request, timeout=TIMEOUT)
        except urllib.error.HTTPError as e:
            raise self._http_failure(url, e) from None
        except (urllib.error.URLError, OSError) as e:
            reason = getattr(e, "reason", e)
            raise Failure(f"cannot reach {url}: {reason}. Check your connection and try again.") from None

    @staticmethod
    def _http_failure(url: str, e: urllib.error.HTTPError) -> Failure:
        headers = e.headers or {}
        if e.code == 429 or (e.code == 403 and headers.get("X-RateLimit-Remaining") == "0"):
            when = ""
            reset = headers.get("X-RateLimit-Reset")
            if reset and reset.isdigit():
                when = f" (it resets at {time.strftime('%H:%M', time.localtime(int(reset)))})"
            return Failure(
                "GitHub's API rate limit is used up: it allows 60 requests an hour per address "
                f"without signing in{when}. Try h7 update again later, or download the release "
                f"by hand from {RELEASES_PAGE}."
            )
        return Failure(f"{url} answered HTTP {e.code} {e.reason}")

    def _json(self, url: str, missing_ok: bool = False):
        """``url``'s JSON; None when ``missing_ok`` and it answers 404."""
        request = urllib.request.Request(
            url, headers={"User-Agent": USER_AGENT, "Accept": "application/vnd.github+json"}
        )
        try:
            response = urllib.request.urlopen(request, timeout=TIMEOUT)
        except urllib.error.HTTPError as e:
            if missing_ok and e.code == 404:
                return None
            raise self._http_failure(url, e) from None
        except (urllib.error.URLError, OSError) as e:
            reason = getattr(e, "reason", e)
            raise Failure(f"cannot reach {url}: {reason}. Check your connection and try again.") from None
        with response:
            body = response.read()
        try:
            return json.loads(body.decode("utf-8"))
        except ValueError as e:
            raise Failure(f"{url} did not answer JSON: {e}") from None

    def all(self) -> list[Release]:
        # 100, GitHub's most: the rolling nightly and preview releases are
        # in this list too (and skipped). However many there are, the
        # latest stable release is added on its own.
        data = self._json(f"{self.api}/releases?per_page=100")
        if not isinstance(data, list):
            raise Failure(f"{self.api}/releases did not answer a list of releases")
        found = [r for r in (Release.from_json(d) for d in data if isinstance(d, dict)) if r]
        latest = self._json(f"{self.api}/releases/latest", missing_ok=True)
        stable = Release.from_json(latest) if isinstance(latest, dict) else None
        if stable is not None and all(r.tag != stable.tag for r in found):
            found.append(stable)
        return found

    def tagged(self, tag: str) -> Optional[Release]:
        """The rolling release ``tag``; None when there is none, or it holds
        no build yet."""
        data = self._json(f"{self.api}/releases/tags/{tag}", missing_ok=True)
        if data is None:
            return None
        if not isinstance(data, dict):
            raise Failure(f"{self.api}/releases/tags/{tag} did not answer a release")
        return Release.rolling(data)

    def latest(self, channel: str) -> Optional[Release]:
        number = preview_number(channel)
        if number is not None:
            found = self.tagged(preview_tag(number))
            if found is None:
                raise Failure(
                    f"pull request #{number} has no preview build: previews are built for pull requests "
                    f"labelled `preview`, and deleted when the pull request closes (see {RELEASES_PAGE}). "
                    "To go back to the releases: h7 update --channel stable"
                )
            return found
        if channel not in NIGHTLY_TAGS:
            return pick(self.all(), channel)
        # A stable release made since the last nightly is newer than it.
        candidates = [r for r in (pick(self.all(), "stable"), self.tagged(channel)) if r]
        return max(candidates, key=lambda r: version_key(r.version), default=None)

    def download(self, url: str, to: Path, progress: Optional[Callable[[int, Optional[int]], None]] = None) -> str:
        """Writes ``url`` to ``to``; returns its SHA-256. ``progress`` hears
        the bytes so far and the total (None when the server does not say)."""
        digest = hashlib.sha256()
        got = 0
        with self._open(url, "application/octet-stream") as response, open(to, "wb") as f:
            length = response.headers.get("Content-Length") if response.headers else None
            total = int(length) if length and length.isdigit() else None
            while True:
                chunk = response.read(1 << 18)
                if not chunk:
                    break
                digest.update(chunk)
                f.write(chunk)
                got += len(chunk)
                if progress is not None:
                    progress(got, total)
        return digest.hexdigest()

    def stage(self, release: Release, target: str, folder: Path, say: Say) -> Path:
        """Downloads, checks and unpacks this platform's archive into
        ``folder``; returns the unpacked build's folder."""
        name = release.archive_name(target)
        url = release.assets.get(name)
        if not url:
            raise Failure(f"release {release.tag} has no build for {target} ({name}); see {release.url}")
        sums_url = release.assets.get("SHA256SUMS")
        if not sums_url:
            raise Failure(f"release {release.tag} has no SHA256SUMS, so its download cannot be checked")
        sums_file = folder / "SHA256SUMS"
        self.download(sums_url, sums_file)
        expected = parse_sums(sums_file.read_text(encoding="utf-8", errors="replace")).get(name)
        if not expected:
            raise Failure(f"SHA256SUMS of release {release.tag} does not list {name}")
        say(ui.step(f"downloading {name}", "Downloading", name, "Downloaded"))
        archive = folder / name
        got = self.download(url, archive, ui.progress_of(say))
        if got != expected:
            archive.unlink()
            raise Failure(
                f"{name} is not the file release {release.tag} lists: its SHA-256 is {got}, "
                f"SHA256SUMS says {expected}. Nothing was installed; try again later."
            )
        say(ui.check(f"checked its SHA-256 ({got[:12]}...)", "Verified SHA-256", got[:12]))
        inner = unpack_build(archive, folder / "unpacked")
        archive.unlink()
        return inner


def archive_parts(name: str) -> Optional[tuple[str, str]]:
    """``h7-<version>-<target>.zip`` or ``.tar.gz``: (version, target), or
    None when ``name`` is not a release archive's name."""
    for ext in (".zip", ".tar.gz"):
        if name.startswith("h7-") and name.endswith(ext):
            stem = name[len("h7-") : -len(ext)]
            for target in sorted(set(TARGETS.values())):
                version = stem[: -len(target) - 1]
                if stem.endswith("-" + target) and version_key(version) is not None:
                    return version, target
    return None


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def unpack_build(archive: Path, into: Path) -> Path:
    """Unpacks a release archive into the new folder ``into``; returns the
    folder in it that holds h7, h7-server, h7pkg/ and h7up/."""
    into.mkdir()
    unpack(archive, into)
    name = archive.name
    inner = into / (name[: -len(".zip")] if name.endswith(".zip") else name[: -len(".tar.gz")])
    if not inner.is_dir():
        entries = list(into.iterdir())
        inner = entries[0] if len(entries) == 1 and entries[0].is_dir() else into
    return inner


def _inside(root: Path, name: str) -> bool:
    target = (root / name).resolve()
    return target == root or root in target.parents


def unpack(archive: Path, into: Path) -> None:
    """Unpacks a zip or tar.gz, refusing anything that would land outside
    ``into`` or is not a plain file or folder."""
    root = into.resolve()
    if archive.name.endswith(".zip"):
        with zipfile.ZipFile(archive) as z:
            for info in z.infolist():
                if not _inside(root, info.filename):
                    raise Failure(f"{archive.name} holds {info.filename!r}, outside its folder; not unpacked")
            z.extractall(root)
        return
    with tarfile.open(archive, "r:gz") as t:
        members = t.getmembers()
        for m in members:
            if not (m.isfile() or m.isdir()) or not _inside(root, m.name):
                raise Failure(f"{archive.name} holds {m.name!r}, which is not a plain file inside it; not unpacked")
        if hasattr(tarfile, "data_filter"):
            t.extractall(root, members, filter="data")
        else:
            t.extractall(root, members)
