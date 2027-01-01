"""The install engine: the registry index, content hashes, the lockfile,
dependency resolution, and install, update and remove.

Everything here works on an H7 home (``$H7_HOME``, else ``~/.h7``).
Plugins live in the user's plugin folder, ``<home>/scripts/<name>/``,
next to loose scripts; the lockfile is ``<home>/scripts/lock.json``,
shared with h7-server, which seeds the default plugins
(``server/h7-server/src/seed.rs``). The defaults are registry plugins
too: the index marks them ``"default": true``.
"""

from __future__ import annotations

import copy
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from contextlib import contextmanager
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath

from . import codes, semver

#: Where the registry is: this repo at a branch or tag. The ref defaults to
#: the branch h7-server was built from (``H7_DEFAULT_REF``, else
#: ``$H7_SERVER --registry-ref``), else this. Since 0.5 the plugin folders
#: are in ``plugins/`` with ``plugins/registry.toml``, and
#: ``plugin-registry/`` keeps only the frozen v1 indexes for 0.4 clients:
#: a ref with ``plugins/registry.toml`` is read from ``plugins/`` (see
#: :func:`source_index`), any other from ``plugin-registry/`` as before.
DEFAULT_REPO = "hkfe/h7"
DEFAULT_REF = "master"
REF = re.compile(r"^[A-Za-z0-9._/-]+$")
RAW_URL = "https://raw.githubusercontent.com/{repo}/{ref}/plugin-registry"
RAW_BASE = re.compile(r"^https://raw\.githubusercontent\.com/([^/]+/[^/]+)/([^/]+)/plugin-registry$")
#: Answers a ref's commit SHA (``Accept: application/vnd.github.sha``).
COMMIT_URL = "https://api.github.com/repos/{repo}/commits/{ref}"
#: The folder of the 0.5 layout, beside ``plugin-registry/``.
SOURCE_DIR = "plugins"
#: Every file under ``plugins/`` at a commit, with its git blob SHA.
TREE_URL = "https://api.github.com/repos/{repo}/git/trees/{ref}:" + SOURCE_DIR + "?recursive=1"
SHA = re.compile(r"^[0-9a-f]{40}$")

INDEX_FORMAT = 1
#: index.v2.json's format: every version of every plugin, both manifest
#: schemas (devtools/scripts/registry.py writes it).
INDEX_V2_FORMAT = 2
#: The lockfile format written. Version 2 adds optional fields per entry
#: (``explicit``, ``installed_at``, ``pinned``, ``dependencies``, ``commit``,
#: ``api``, ``registry``). H7 0.6 writes version 3 itself (``pinned`` is the
#: version held, and a file replace keeps it); on 0.6 clients only ask
#: h7pkg to search and show plugins, so it no longer writes that lock.
LOCK_VERSION = 2
#: When a version-1 lock's plugins were installed: unknown.
UNKNOWN_TIME = "1970-01-01T00:00:00Z"
#: Entry fields about where its files came from: they go when the files
#: are replaced. Every other field of an entry is kept. This is the version
#: 2 list: H7 0.6 keeps ``pinned``.
OF_THE_FILES = ("commit", "registry", "dependencies", "api", "pinned")
FROM_DEFAULTS = "default"
FROM_REGISTRY = "registry"

NAME = re.compile(r"^[a-z][a-z0-9-]{0,39}$")
VERSION = re.compile(r"^\d+\.\d+\.\d+$")

#: Spawning h7-server from a console-less parent must not open a window.
CREATE_NO_WINDOW = 0x08000000


class Failure(Exception):
    """A clear, expected failure: shown to the user as is."""


def named(name: str) -> str:
    """The code ``name`` is short for in the generated table: ``pkg_usage``
    for the ``pkg_usage`` code. A name the table lacks is a bug here, so it
    fails on import."""
    for code in codes.CODES:
        if code.partition("/")[2] == name:
            return code
    raise KeyError(name)


class Codes:
    """The codes h7 plugin fails with (error codes spec 16)."""

    USAGE = named("pkg_usage")
    NOT_IN_06 = named("pkg_not_in_06")
    FAILED = named("pkg_failed")
    TXN_RECOVERED = named("pkg_txn_recovered")


def coded(message: str, code: str, step: bool = True) -> list[str]:
    """A failure as h7-server prints one: the message and its code, then
    the code's next step when ``step``."""
    lines = [f"{message}: {code}"]
    next_step = codes.CODES[code]["next"]
    if step and next_step:
        lines.append(f"  next:   {next_step}")
    return lines


def fail(code: str, message: str) -> tuple[int, list[str]]:
    """A command's result for a failure: the status of the code's class,
    and the failure with its code (``coded``)."""
    return codes.exit_status(code), coded(message, code)


# ---------------------------------------------------------------- hashing


def hash_files(files: dict[str, bytes]) -> str:
    """A plugin's content hash.

    SHA-256 over its files sorted by path (relative, ``/``-separated). Each
    file adds ``<path>\\0<sha256 of its bytes>\\n``; CRLF is read as LF so a
    checkout's line ends do not count as an edit. ``seed.rs`` computes the
    same.
    """
    total = hashlib.sha256()
    for path in sorted(files):
        data = files[path].replace(b"\r\n", b"\n")
        total.update(path.encode("utf-8") + b"\0")
        total.update(hashlib.sha256(data).hexdigest().encode("ascii") + b"\n")
    return total.hexdigest()


#: Files the system or an editor leaves in a folder, never part of a
#: plugin: ``seed.rs`` skips the same.
CLUTTER = {"thumbs.db", "desktop.ini", "__pycache__"}


def clutter(rel: str) -> bool:
    """Whether a file at ``rel`` (``/``-separated) is clutter, not plugin
    code: under a hidden or generated folder, hidden itself (``.DS_Store``,
    ``.init.luau.swp``), ``Thumbs.db``, ``desktop.ini`` or a backup
    (``init.luau~``). The registry refuses such files, so no plugin has
    one; one that appears later does not count as an edit."""
    return any(
        part.startswith(".") or part.lower() in CLUTTER or part.endswith("~")
        for part in rel.split("/")
    )


def read_dir(path: Path, everything: bool = False) -> dict[str, bytes]:
    """Every file under ``path``, by its relative ``/`` path; clutter (see
    :func:`clutter`) only with ``everything``."""
    found = {}
    for p in sorted(path.rglob("*")):
        rel = p.relative_to(path).as_posix()
        if p.is_file() and (everything or not clutter(rel)):
            found[rel] = p.read_bytes()
    return found


def hash_dir(path: Path) -> str:
    """:func:`hash_files` of a plugin folder's files, clutter left out."""
    return hash_files(read_dir(path))


# --------------------------------------------------------------- versions


def parse_version(text: str) -> tuple[int, ...]:
    if not VERSION.match(text or ""):
        raise Failure(f"not a version: {text!r} (expected MAJOR.MINOR.PATCH)")
    return tuple(int(part) for part in text.split("."))


def safe_path(rel: str) -> PurePosixPath:
    """A file path from the index, refused if it could leave the plugin."""
    path = PurePosixPath(rel)
    if (
        not rel
        or path.is_absolute()
        or "\\" in rel
        or ":" in rel
        or any(part in ("", ".", "..") for part in rel.split("/"))
    ):
        raise Failure(f"the registry lists an unsafe file path: {rel!r}")
    return path


def device_name(name: str) -> bool:
    """Whether Windows keeps `name` for a device (con, nul, com1, com\u00b9
    and so on): a plugin's folder has its name, and Windows cannot make it.

    Keep in step with device_name in server/plugins/host/src/manifest/parse/names.rs.
    """
    # Windows drops spaces before the extension too: "nul .txt" is nul.
    stem = name.lower().split(".")[0].rstrip(" ")
    return stem in {"con", "prn", "aux", "nul"} or (
        len(stem) == 4 and stem[:3] in {"com", "lpt"} and stem[3] in "0123456789\u00b9\u00b2\u00b3"
    )


def safe_name(name) -> str:
    """A plugin name from the index or the user, refused unless it is a
    plain name: it becomes a folder that install and remove delete."""
    if not isinstance(name, str) or not NAME.match(name) or device_name(name):
        raise Failure(f"not a valid plugin name: {name!r}")
    return name


def plugin_folder(home: Path, name: str) -> Path:
    """``<home>/scripts/<name>``, refused if it is not directly inside."""
    root = plugins_dir(home)
    path = root / name
    # Lexical, not resolve(): a plugin folder the user symlinked stays allowed.
    if name in ("", ".", "..") or os.path.dirname(os.path.abspath(path)) != os.path.abspath(root):
        raise Failure(f"not a valid plugin name: {name!r}")
    return path


# ------------------------------------------------------------------- home


def h7_home(env: dict[str, str] | None = None) -> Path:
    env = os.environ if env is None else env
    home = env.get("H7_HOME")
    return Path(home) if home else Path.home() / ".h7"


def plugins_dir(home: Path) -> Path:
    """The user's plugin folder: loose scripts and plugin folders."""
    return home / "scripts"


def _stable_hash(data: bytes) -> str:
    """FNV-1a, 128 bits, as in server/h7-lua/src/store.rs."""
    value = 0x6C62272E07BB014262B821756295C58D
    for byte in data:
        value = ((value ^ byte) * 0x0000000001000000000000000000013B) % (1 << 128)
    return f"{value:032x}"


def directory_name(name: str) -> str:
    """Plugin data folder name. Must match server/h7-lua/src/store.rs (directory_name)."""
    if re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,63}", name) and not re.fullmatch(
        r"con|prn|aux|nul|(?:com|lpt)[1-9]", name
    ):
        return name
    data = name.encode("utf-8")
    if len(data) <= 127:
        return "~" + data.hex()
    return "~h" + _stable_hash(data)


def _data_folders(home: Path, name: str) -> tuple[Path, Path]:
    """The live store and its reserved sibling during deletion (store.rs: purging)."""
    folder = home / "plugin-data" / directory_name(name)
    return folder, folder.with_name(".purging-" + _stable_hash(folder.name.encode("utf-8")))


def lock_path(home: Path) -> Path:
    return plugins_dir(home) / "lock.json"


def read_lock(home: Path) -> dict:
    path = lock_path(home)
    try:
        lock = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        lock = {"version": LOCK_VERSION}
    except (OSError, ValueError) as e:
        raise Failure(f"cannot read {path}: {e}") from e
    if not isinstance(lock, dict):
        raise Failure(f"cannot read {path}: it is not a JSON object")
    lock.setdefault("plugins", {})
    lock.setdefault("removed", [])
    if not isinstance(lock["plugins"], dict) or not isinstance(lock["removed"], list):
        raise Failure(f"cannot read {path}: its plugins or removed list is malformed")
    upgrade_lock(lock)
    return lock


def upgrade_lock(lock: dict) -> None:
    """A version-1 lock (or one without ``version``), as version 2: a
    plugin that is not a default was asked for by the user (version 1
    cannot tell), at an unknown time."""
    version = lock.get("version", 1)
    if isinstance(version, int) and version >= LOCK_VERSION:
        return
    for entry in lock["plugins"].values():
        if not isinstance(entry, dict):
            continue
        if entry.get("source") != FROM_DEFAULTS:
            entry.setdefault("explicit", True)
        entry.setdefault("installed_at", UNKNOWN_TIME)
    lock["version"] = LOCK_VERSION


def now_utc() -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())


def record(lock: dict, name: str, fresh: dict) -> dict:
    """Records ``name`` as ``fresh`` says, keeping what its old entry had
    that is not about its old files (fields a newer H7 wrote, say)."""
    old = lock["plugins"].get(name)
    old = old if isinstance(old, dict) else None
    entry = {k: v for k, v in (old or {}).items() if k not in OF_THE_FILES}
    entry.update(fresh)
    # An entry an older H7 wrote: when, and whether asked for, unknown (as
    # for a version-1 lock).
    entry.setdefault("installed_at", UNKNOWN_TIME if old else now_utc())
    if old and "explicit" not in old and old.get("source") != FROM_DEFAULTS:
        entry.setdefault("explicit", True)
    lock["plugins"][name] = entry
    return entry


def write_lock(home: Path, lock: dict, sleep=time.sleep) -> None:
    """Writes the lockfile through a temporary file of its own: h7-server
    may write it at the same time (``/plugin reset-defaults``). On Windows a
    reader holding it for a moment makes the rename fail: tried again."""
    path = lock_path(home)
    path.parent.mkdir(parents=True, exist_ok=True)
    temp = path.with_name(f"{path.name}.{os.getpid()}-{uuid.uuid4().hex[:8]}.tmp")
    temp.write_text(json.dumps(lock, indent=2) + "\n", encoding="utf-8")
    for attempt in range(10):
        try:
            os.replace(temp, path)
            return
        except PermissionError:
            if attempt == 9:
                temp.unlink(missing_ok=True)
                raise
            sleep(0.02 * (attempt + 1))


#: How long a command waits for another one on the same home to end.
LOCK_WAIT = 120.0


@contextmanager
def exclusive(home: Path, wait: float | None = None):
    """Holds the H7 home's plugins for one command at a time
    (``<home>/scripts/.lock``): two that overlap (two windows' ``/plugin``,
    or ``h7 plugin`` beside one) would each write back the lockfile they
    read, and one install would be lost."""
    root = plugins_dir(home)
    root.mkdir(parents=True, exist_ok=True)
    handle = open(root / ".lock", "a+b")
    try:
        deadline = time.monotonic() + (LOCK_WAIT if wait is None else wait)
        while not _try_lock(handle):
            if time.monotonic() >= deadline:
                raise Failure("another plugin command is still running; try again once it ends")
            time.sleep(0.1)
        try:
            yield
        finally:
            _unlock(handle)
    finally:
        handle.close()


def _try_lock(handle) -> bool:
    if sys.platform == "win32":
        import msvcrt

        handle.seek(0)
        try:
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            return True
        except OSError:
            return False
    import fcntl

    try:
        fcntl.flock(handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        return True
    except OSError:
        return False


def _unlock(handle) -> None:
    try:
        if sys.platform == "win32":
            import msvcrt

            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_UNLCK, 1)
        else:
            import fcntl

            fcntl.flock(handle.fileno(), fcntl.LOCK_UN)
    except OSError:
        pass


def read_config(home: Path) -> dict:
    """``config.toml``'s ``[plugins]`` table (only what the handler needs).
    A config.toml that cannot be read is warned about on stderr, and the
    defaults are used."""
    path = home / "config.toml"
    try:
        text = path.read_text(encoding="utf-8")
    except FileNotFoundError:
        return {}
    except (OSError, ValueError) as e:
        _warn(f"cannot read {path} ({e}); its [plugins] settings are not used")
        return {}
    try:
        import tomllib  # Python 3.11+
    except ImportError:
        return simple_plugins_table(text)
    try:
        plugins = tomllib.loads(text).get("plugins", {})
    except ValueError as e:
        _warn(f"{path} is not valid TOML ({e}); its [plugins] settings are not used")
        return {}
    return plugins if isinstance(plugins, dict) else {}


def _warn(message: str) -> None:
    print(f"warning: {message}", file=sys.stderr)


_TABLE = re.compile(r"^\[\s*([A-Za-z0-9_.-]+)\s*\]\s*(?:#.*)?$")
_STRING_KEY = re.compile(
    r"""^(plugins\s*\.\s*)?([A-Za-z0-9_-]+)\s*=\s*(?:"((?:[^"\\]|\\.)*)"|'([^']*)')\s*(?:#.*)?$"""
)


# The bare or quoted key ``schema`` set to an integer (any TOML form:
# ``+3``, ``0x3``, ``0b1_1``), read by ``int(..., 0)``.
_SCHEMA_LINE = re.compile(
    r"""^(?:schema|"schema"|'schema')\s*=\s*(\+?(?:0[xob])?[0-9A-Fa-f_]+)\s*(?:#.*)?$"""
)


def _scan_schema_3(text: str) -> bool:
    """``schema = 3`` at the top level, line by line: for Pythons without
    tomllib, and for TOML 1.1 that tomllib (TOML 1.0) cannot read but h7
    can. Lines inside a multi-line string are skipped."""
    inside = None
    for line in text.splitlines():
        if inside:
            if inside in line:
                inside = None
            continue
        line = line.strip()
        if line.startswith("["):
            return False
        found = _SCHEMA_LINE.match(line)
        if found:
            try:
                return int(found.group(1), 0) == 3
            except ValueError:
                return False
        for quotes in ('"""', "'''"):
            if line.count(quotes) % 2 == 1:
                inside = quotes
                break
    return False


def says_schema_3(text: str) -> bool:
    """Whether a plugin.toml's top level has ``schema = 3``, read as h7
    reads it (a leading byte order mark is skipped)."""
    text = text.removeprefix("\ufeff")
    try:
        import tomllib  # Python 3.11+
    except ImportError:
        return _scan_schema_3(text)
    try:
        schema = tomllib.loads(text).get("schema")
    except ValueError:
        return _scan_schema_3(text)
    return type(schema) is int and schema == 3


def simple_plugins_table(text: str) -> dict:
    """The string keys of ``[plugins]`` (or ``plugins.<key>`` at the top),
    for Pythons without tomllib: basic and literal strings, comments."""
    found, table = {}, ""
    for line in text.splitlines():
        line = line.strip()
        header = _TABLE.match(line)
        if header:
            table = header.group(1)
            continue
        if line.startswith("["):
            table = "?"
            continue
        m = _STRING_KEY.match(line)
        if not m:
            continue
        dotted = m.group(1) is not None
        if (table == "plugins" and not dotted) or (table == "" and dotted):
            if m.group(3) is not None:
                value = re.sub(r'\\(["\\])', r"\1", m.group(3))
            else:
                value = m.group(4)
            found[m.group(2)] = value
    return found


# --------------------------------------------------------------- registry


def changelog_path(changelog: str | None) -> str:
    """A manifest's ``changelog`` as a key of :func:`read_dir`'s files."""
    return PurePosixPath((changelog or "CHANGELOG.md").replace("\\", "/")).as_posix()


def release_notes(data: bytes, version: str) -> str | None:
    """The changelog section for ``version``, including subheadings, up to
    4 KiB of UTF-8."""
    text = data.decode("utf-8").replace("\r\n", "\n")
    heading = re.search(rf"^(#+)[ \t]*\[?v?{re.escape(version)}\]?(?:[ \t].*)?$", text, re.MULTILINE)
    if not heading:
        return None
    rest = text[heading.end():]
    end = re.search(rf"^#{{1,{len(heading[1])}}}(?:[ \t]|$)", rest, re.MULTILINE)
    body = rest[: end.start()] if end else rest
    return body.strip().encode("utf-8")[:4096].decode("utf-8", errors="ignore")


class Registry:
    """The index and files of a registry: a folder, or a URL."""

    def __init__(self, base: str, fallback: tuple[str, str] | None = None):
        self.base = base.rstrip("/")
        self.remote = self.base.startswith(("http://", "https://"))
        self._index: dict | None = None
        self._pinned = False
        #: Where to read the registry instead when there is no index at
        #: ``base``: (the ref ``base`` is at, the other base).
        self.fallback = fallback
        #: What the user should know, such as the ref read instead.
        self.notes: list[str] = []
        #: Where the plugin folders are when the registry has the 0.5
        #: layout (``plugins/`` and its registry.toml), else None.
        self.source: str | None = None

    def _pin(self) -> None:
        """A GitHub registry at a branch is read at one commit: the raw
        files of a branch are cached one by one for minutes, so right after
        a push the index and the files could come from different commits.
        Without an answer from the API the branch is read as it is."""
        if self._pinned:
            return
        self._pinned = True
        m = RAW_BASE.match(self.base)
        if not m or SHA.match(m.group(2)):
            return
        repo, ref = m.groups()
        request = urllib.request.Request(
            COMMIT_URL.format(repo=repo, ref=urllib.parse.quote(urllib.parse.unquote(ref), safe="/")),
            headers={"User-Agent": "h7-plugin", "Accept": "application/vnd.github.sha"},
        )
        try:
            with urllib.request.urlopen(request, timeout=15) as response:
                sha = response.read().decode("ascii", "replace").strip()
        except (urllib.error.URLError, OSError, ValueError):
            return
        if SHA.match(sha):
            self.base = RAW_URL.format(repo=repo, ref=sha)

    @staticmethod
    def locate(home: Path, registry: str | None, ref: str | None, env=None) -> "Registry":
        env = os.environ if env is None else env
        config = read_config(home)
        base = registry or env.get("H7_REGISTRY") or config.get("registry")
        if base:
            return Registry(base)
        chosen = ref or env.get("H7_REGISTRY_REF") or config.get("registry_ref")
        ref = chosen or built_ref(env)
        repo = config.get("registry_repo") or DEFAULT_REPO
        url = lambda r: RAW_URL.format(repo=repo, ref=urllib.parse.quote(r, safe=""))  # noqa: E731
        # The branch H7 was built from may not be on GitHub (a local or a
        # deleted branch): then the registry is read from the default one.
        fallback = None if chosen or ref == DEFAULT_REF else (ref, url(DEFAULT_REF))
        return Registry(url(ref), fallback)

    def fetch(self, rel: str) -> bytes:
        if not self.remote:
            path = Path(self.base) / Path(*safe_path(rel).parts)
            try:
                return path.read_bytes()
            except OSError as e:
                raise Failure(f"cannot read {path}: {e.strerror or e}") from e
        self._pin()
        url = self.base + "/" + urllib.parse.quote(rel)
        request = urllib.request.Request(url, headers={"User-Agent": "h7-plugin"})
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                return response.read()
        except urllib.error.HTTPError as e:
            if e.code == 404 and rel == "index.json" and self.fallback:
                ref, self.base = self.fallback
                self.fallback, self._pinned = None, False
                self.notes.append(f"no plugin registry on GitHub at {ref}; using {DEFAULT_REF}'s")
                return self.fetch(rel)
            hint = ""
            if e.code == 404 and rel == "index.json":
                hint = (
                    " (no registry at that branch: set plugins.registry_ref in"
                    " config.toml, or pass --ref)"
                )
            raise Failure(f"could not fetch {url}: HTTP {e.code}{hint}") from e
        except (urllib.error.URLError, OSError) as e:
            reason = getattr(e, "reason", e)
            raise Failure(f"could not fetch {url}: {reason}") from e

    def fetch_optional(self, rel: str) -> bytes | None:
        """A file, or None when the registry has no such file (an older
        registry without ``index.v2.json``)."""
        if not self.remote:
            path = Path(self.base) / Path(*safe_path(rel).parts)
            if not path.is_file():
                return None
            return self.fetch(rel)
        self._pin()
        url = self.base + "/" + urllib.parse.quote(rel)
        request = urllib.request.Request(url, headers={"User-Agent": "h7-plugin"})
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                return response.read()
        except urllib.error.HTTPError as e:
            if e.code == 404:
                return None
            raise Failure(f"could not fetch {url}: HTTP {e.code}") from e
        except (urllib.error.URLError, OSError) as e:
            reason = getattr(e, "reason", e)
            raise Failure(f"could not fetch {url}: {reason}") from e

    def _index_v2(self) -> dict | None:
        """``index.v2.json`` as the entries the handler reads, or None
        without one."""
        raw = self.fetch_optional("index.v2.json")
        if raw is None:
            return None
        try:
            index = json.loads(raw.decode("utf-8"))
        except ValueError as e:
            raise Failure(f"the registry index (index.v2.json) is not valid JSON: {e}") from e
        if not isinstance(index, dict) or index.get("format") != INDEX_V2_FORMAT:
            got = index.get("format") if isinstance(index, dict) else None
            raise Failure(
                f"the registry index.v2.json has format {got!r};"
                f" this handler reads format {INDEX_V2_FORMAT}: update H7"
            )
        return {"format": INDEX_FORMAT, "plugins": flatten_v2(index)}

    def index(self) -> dict:
        if self._index is None:
            could_fall_back = self.fallback is not None
            index = self._source_index()
            if index is not None:
                self._index = index
                return index
            index = self._index_v2()
            if index is None:
                try:
                    index = json.loads(self.fetch("index.json").decode("utf-8"))
                except ValueError as e:
                    raise Failure(f"the registry index is not valid JSON: {e}") from e
                if index.get("format") != INDEX_FORMAT:
                    raise Failure(
                        f"the registry index has format {index.get('format')!r};"
                        f" this handler reads format {INDEX_FORMAT}: update H7"
                    )
                # Read from the default branch instead (the built one is
                # not on GitHub): it may have the newer index.
                if could_fall_back and self.fallback is None:
                    index = self._source_index() or self._index_v2() or index
            self._index = index
        return self._index

    def _source_base(self) -> str | None:
        """Where ``plugins/`` would be: beside ``plugin-registry/`` on
        GitHub, or the folder itself when it has a registry.toml and no
        index (a clone's ``plugins/``)."""
        if self.remote:
            if not RAW_BASE.match(self.base):
                return None
            return self.base[: -len("plugin-registry")] + SOURCE_DIR
        folder = Path(self.base)
        if (folder / "index.json").is_file() or (folder / "index.v2.json").is_file():
            return None
        return self.base if (folder / "registry.toml").is_file() else None

    def _get(self, url: str, accept: str | None = None) -> bytes | None:
        """A URL's body, or None on HTTP 404."""
        headers = {"User-Agent": "h7-plugin"}
        if accept:
            headers["Accept"] = accept
        request = urllib.request.Request(url, headers=headers)
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                return response.read()
        except urllib.error.HTTPError as e:
            if e.code == 404:
                return None
            hint = " (GitHub's API limit: try again within the hour)" if e.code in (403, 429) else ""
            raise Failure(f"could not fetch {url}: HTTP {e.code}{hint}") from e
        except (urllib.error.URLError, OSError) as e:
            reason = getattr(e, "reason", e)
            raise Failure(f"could not fetch {url}: {reason}") from e

    def _source_file(self, rel: str) -> bytes:
        """A file under ``plugins/`` (``<name>/<path>``)."""
        assert self.source is not None
        if not self.remote:
            path = Path(self.source) / Path(*safe_path(rel).parts)
            try:
                return path.read_bytes()
            except OSError as e:
                raise Failure(f"cannot read {path}: {e.strerror or e}") from e
        url = self.source + "/" + urllib.parse.quote(rel)
        data = self._get(url)
        if data is None:
            raise Failure(f"could not fetch {url}: HTTP 404")
        return data

    def _source_index(self) -> dict | None:
        """The index of the 0.5 layout, built from ``plugins/`` (see
        :func:`source_index`), or None when the registry does not have it."""
        if self.remote:
            self._pin()
        base = self._source_base()
        if base is None:
            return None
        if not self.remote:
            folder = Path(base)
            registry_toml = (folder / "registry.toml").read_text(encoding="utf-8")
            folders = {
                d.name: read_dir(d) for d in sorted(folder.iterdir()) if d.is_dir() and NAME.match(d.name)
            }
            self.source = base
            return source_index(registry_toml, folders)
        raw = self._get(base + "/registry.toml")
        if raw is None:
            return None
        repo, ref = RAW_BASE.match(self.base).groups()
        tree_url = TREE_URL.format(repo=repo, ref=ref)
        body = self._get(tree_url, "application/vnd.github+json")
        try:
            tree = json.loads((body or b"").decode("utf-8"))
            entries = tree["tree"]
        except (ValueError, KeyError, TypeError) as e:
            raise Failure(f"could not list the plugins at {tree_url}") from e
        if tree.get("truncated"):
            raise Failure(f"could not list the plugins at {tree_url}: GitHub cut the list short")
        blobs: dict[str, dict[str, str]] = {}
        for item in entries:
            path = item.get("path") if isinstance(item, dict) else None
            if item.get("type") != "blob" or not isinstance(path, str) or "/" not in path:
                continue
            name, rel = path.split("/", 1)
            if NAME.match(name) and not clutter(rel):
                blobs.setdefault(name, {})[rel] = item.get("sha")
        self.source = base
        wanted = [n for n in sorted(blobs) if "plugin.toml" in blobs[n]]
        manifests: dict[str, bytes] = {}
        if wanted:
            from concurrent.futures import ThreadPoolExecutor

            with ThreadPoolExecutor(max_workers=min(8, len(wanted))) as pool:
                for name, data in zip(wanted, pool.map(lambda n: self._source_file(f"{n}/plugin.toml"), wanted)):
                    manifests[name] = data
        return source_index(raw.decode("utf-8"), {}, blobs=blobs, manifests=manifests)

    def unchanged(self, name: str, home: "Home") -> bool:
        """Whether the installed ``name`` has the registry's files: its
        lock hash is the index's, or (in the 0.5 layout, where the index
        lists git blobs) its folder holds the same blobs."""
        entry = self.plugins().get(name) or {}
        local = home.lock["plugins"].get(name) or {}
        if entry.get("blobs") is None:
            return bool(entry.get("hash")) and local.get("hash") == entry.get("hash")
        folder = home.dir(name)
        if not local or not folder.is_dir():
            return False
        mine = {rel: blob_sha(data.replace(b"\r\n", b"\n")) for rel, data in read_dir(folder).items()}
        return mine == entry["blobs"]

    def plugins(self) -> dict:
        return self.index().get("plugins", {})

    def download(self, name: str) -> dict[str, bytes]:
        """A plugin's files, checked against the index's hash (in the 0.5
        layout, against the git blobs of the commit read; the hash is then
        the files')."""
        safe_name(name)
        entry = self.plugins()[name]
        files = {}
        for rel in entry["files"]:
            safe_path(rel)
            files[rel] = self._source_file(f"{name}/{rel}") if self.source else self.fetch(f"{name}/{rel}")
        got = hash_files(files)
        blobs = entry.get("blobs")
        if blobs is not None:
            wrong = sorted(rel for rel in files if blob_sha(files[rel]) != blobs.get(rel))
            if wrong:
                raise Failure(
                    f"{name} {entry['version']}: {', '.join(wrong)} did not come as the registry"
                    " lists it; nothing was installed"
                )
            entry["hash"] = got
        if got != entry["hash"]:
            raise Failure(
                f"{name} {entry['version']}: its files do not match the registry's"
                f" hash (expected {entry['hash'][:12]}, got {got[:12]});"
                " nothing was installed"
            )
        return files


def flatten_v2(index: dict) -> dict[str, dict]:
    """Each plugin of an ``index.v2.json`` as an ``index.json`` entry: its
    latest version, and that version's build at the registry's own commit
    (the files the registry serves)."""
    out: dict[str, dict] = {}
    plugins = index.get("plugins")
    if not isinstance(plugins, dict):
        raise Failure("the registry index.v2.json has no plugins table")
    for name, plugin in plugins.items():
        if not isinstance(plugin, dict):
            continue
        latest = plugin.get("latest")
        version = (plugin.get("versions") or {}).get(latest) if isinstance(latest, str) else None
        if not isinstance(version, dict) or version.get("yanked"):
            continue
        builds = [b for b in version.get("builds") or [] if isinstance(b, dict)]
        # The registry's own files: the build without a commit, else the
        # newest (the same files, tagged).
        build = next((b for b in builds if b.get("commit") is None), builds[-1] if builds else None)
        if build is None or not isinstance(build.get("hash"), str):
            continue
        h7 = version.get("h7") or {}
        entry = {
            "version": latest,
            "description": plugin.get("description", ""),
            "author": ", ".join(plugin.get("authors") or []),
            "files": list(build.get("files") or version.get("files") or []),
            "hash": build["hash"],
            "requires": sorted((version.get("dependencies") or {}).keys()),
        }
        if isinstance(h7, dict) and h7.get("min"):
            entry["min_h7"] = h7["min"]
        if plugin.get("default"):
            entry["default"] = True
        if isinstance(plugin.get("h7"), str):
            entry["h7"] = plugin["h7"]
        copy_incompatible(plugin, entry)
        if isinstance(version.get("notes"), str):
            entry["notes"] = version["notes"]
        out[name] = entry
    return out


# ------------------------------------------------- the 0.5 layout (plugins/)


def blob_sha(data: bytes) -> str:
    """A file's git blob SHA, as GitHub's tree lists it."""
    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


def read_toml(text: str) -> dict:
    """A TOML document: tomllib's reading (Python 3.11+), else, or for TOML
    1.1 that tomllib cannot read, :func:`mini_toml`'s. Raises ValueError."""
    text = text.removeprefix("\ufeff")
    try:
        import tomllib  # Python 3.11+
    except ImportError:
        return mini_toml(text)
    try:
        return tomllib.loads(text)
    except ValueError:
        return mini_toml(text)


_BARE_KEY = re.compile(r"[A-Za-z0-9_-]+")
_SCALAR = re.compile(r"[^\s,\]\}#]+")
_ESCAPE = re.compile(r'\\(?:u([0-9A-Fa-f]{4})|U([0-9A-Fa-f]{8})|(.))', re.DOTALL)
_ESCAPES = {"b": "\b", "t": "\t", "n": "\n", "f": "\f", "r": "\r", '"': '"', "\\": "\\", "e": "\x1b"}


def _unescape(raw: str) -> str:
    def one(m: re.Match) -> str:
        if m.group(1) or m.group(2):
            return chr(int(m.group(1) or m.group(2), 16))
        c = m.group(3)
        if c in "\r\n":
            return ""  # A line-ending backslash in a multi-line string.
        if c not in _ESCAPES:
            raise ValueError(f"bad escape \\{c}")
        return _ESCAPES[c]

    raw = re.sub(r"\\[ \t]*\r?\n\s*", "", raw)
    return _ESCAPE.sub(one, raw)


def mini_toml(text: str) -> dict:
    """A small TOML reader for Pythons without tomllib: tables, dotted and
    quoted keys, strings (multi-line too), booleans, numbers, arrays and
    inline tables, which is what a plugin.toml and registry.toml use.
    Dates are read as strings; arrays of tables are skipped. Raises
    ValueError on what it cannot read."""
    s, n = text, len(text)
    pos = [0]

    def peek(k: int = 1) -> str:
        return s[pos[0]:pos[0] + k]

    def ws(newlines: bool = False) -> None:
        while pos[0] < n:
            c = s[pos[0]]
            if c in " \t" or (newlines and c in "\r\n"):
                pos[0] += 1
            elif c == "#":
                end = s.find("\n", pos[0])
                pos[0] = n if end < 0 else end
            else:
                return

    def expect(token: str) -> None:
        ws()
        if not s.startswith(token, pos[0]):
            raise ValueError(f"expected {token!r} at {pos[0]}")
        pos[0] += len(token)

    def string() -> str:
        i = pos[0]
        for quotes, escapes in (('"""', True), ("'''", False)):
            if s.startswith(quotes, i):
                end = i + 3
                while end < n and not s.startswith(quotes, end):
                    end += 2 if escapes and s[end] == "\\" else 1
                if end >= n:
                    raise ValueError("unterminated string")
                # Up to two quotes may end the body: """a""""" is a"".
                for _ in range(2):
                    if s.startswith(quotes[0], end + 3):
                        end += 1
                body = s[i + 3:end]
                body = body[1:] if body.startswith("\n") else body[2:] if body.startswith("\r\n") else body
                pos[0] = end + 3
                return _unescape(body) if escapes else body
        if s[i] == "'":
            end = s.find("'", i + 1)
            if end < 0 or "\n" in s[i:end]:
                raise ValueError("unterminated string")
            pos[0] = end + 1
            return s[i + 1:end]
        j = i + 1
        while j < n and s[j] != '"':
            if s[j] == "\n":
                raise ValueError("unterminated string")
            j += 2 if s[j] == "\\" else 1
        if j >= n:
            raise ValueError("unterminated string")
        pos[0] = j + 1
        return _unescape(s[i + 1:j])

    def key() -> list[str]:
        parts = []
        while True:
            ws()
            if peek() in ('"', "'"):
                parts.append(string())
            else:
                m = _BARE_KEY.match(s, pos[0])
                if not m:
                    raise ValueError(f"expected a key at {pos[0]}")
                parts.append(m.group())
                pos[0] = m.end()
            ws()
            if peek() != ".":
                return parts
            pos[0] += 1

    def value():
        ws()
        c = peek()
        if c in ('"', "'"):
            return string()
        if c == "[":
            pos[0] += 1
            items = []
            while True:
                ws(True)
                if peek() == "]":
                    pos[0] += 1
                    return items
                items.append(value())
                ws(True)
                if peek() == ",":
                    pos[0] += 1
                elif peek() != "]":
                    raise ValueError(f"expected , or ] at {pos[0]}")
        if c == "{":
            pos[0] += 1
            table: dict = {}
            ws()
            if peek() == "}":
                pos[0] += 1
                return table
            while True:
                path = key()
                expect("=")
                put(table, path, value())
                ws()
                if peek() == ",":
                    pos[0] += 1
                    continue
                expect("}")
                return table
        m = _SCALAR.match(s, pos[0])
        if not m:
            raise ValueError(f"expected a value at {pos[0]}")
        pos[0] = m.end()
        token = m.group()
        if token in ("true", "false"):
            return token == "true"
        try:
            return int(token.replace("_", ""), 0)
        except ValueError:
            pass
        try:
            return float(token.replace("_", ""))
        except ValueError:
            return token  # A date or time, as written.

    def table_at(root: dict, path: list[str]) -> dict:
        for part in path:
            root = root.setdefault(part, {})
            if not isinstance(root, dict):
                raise ValueError(f"{part} is not a table")
        return root

    def put(table: dict, path: list[str], v) -> None:
        table_at(table, path[:-1])[path[-1]] = v

    root: dict = {}
    current: dict | None = root
    while True:
        ws(True)
        if pos[0] >= n:
            return root
        if peek(2) == "[[":
            pos[0] += 2
            key()
            expect("]]")
            current = None  # Not read: nothing here uses one.
        elif peek() == "[":
            pos[0] += 1
            current = table_at(root, key())
            expect("]")
        else:
            path = key()
            expect("=")
            v = value()
            if current is not None:
                put(current, path, v)
        ws()
        if pos[0] < n and s[pos[0]] not in "\r\n":
            raise ValueError(f"expected the end of the line at {pos[0]}")


def manifest_entry(manifest: dict) -> dict:
    """An index entry's fields from a plugin.toml of any schema: version,
    description, author, requires (schema 1's ``requires``, or the
    dependencies that are not optional) and min_h7."""
    version = manifest.get("version")
    if not isinstance(version, str) or not VERSION.match(version):
        raise ValueError(f"no version: {version!r}")
    authors = manifest.get("authors")
    author = manifest.get("author")
    if not isinstance(author, str):
        author = ", ".join(a for a in authors if isinstance(a, str)) if isinstance(authors, list) else ""
    requires = manifest.get("requires")
    if not isinstance(requires, list):
        deps = manifest.get("dependencies")
        deps = deps if isinstance(deps, dict) else {}
        requires = [d for d, spec in deps.items() if not (isinstance(spec, dict) and spec.get("optional") is True)]
    h7 = manifest.get("h7")
    min_h7 = manifest.get("min_h7") or (h7.get("min") if isinstance(h7, dict) else None)
    entry = {
        "version": version,
        "description": manifest.get("description") if isinstance(manifest.get("description"), str) else "",
        "author": author,
        "requires": sorted(r for r in requires if isinstance(r, str)),
    }
    if isinstance(min_h7, str) and VERSION.match(min_h7):
        entry["min_h7"] = min_h7
    return entry


def source_index(
    registry_toml: str,
    folders: dict[str, dict[str, bytes]],
    *,
    blobs: dict[str, dict[str, str]] | None = None,
    manifests: dict[str, bytes] | None = None,
) -> dict:
    """The handler's index (format 1 entries) of the 0.5 layout: each
    folder ``plugins/<name>/`` that ``plugins/registry.toml`` lists, with
    its manifest's version, description, author and dependencies, and
    registry.toml's ``default``. A removed plugin, or one whose version
    is yanked, is left out, as is a folder whose plugin.toml cannot be
    read (with a warning).

    ``folders`` holds each folder's files (a local registry): the entry
    gets their hash. A GitHub registry passes ``blobs`` instead (each
    folder's git blob SHAs, from the tree) and the manifests: the entry
    lists the blobs, and its hash is known once the files are downloaded
    (:meth:`Registry.download` checks them against the blobs)."""
    try:
        listed = read_toml(registry_toml).get("plugins")
    except ValueError as e:
        raise Failure(f"the registry's plugins/registry.toml is not valid TOML: {e}") from e
    if not isinstance(listed, dict):
        raise Failure("the registry's plugins/registry.toml has no plugins table")
    names = sorted(folders) if blobs is None else sorted(blobs)
    plugins: dict[str, dict] = {}
    for name in names:
        meta = listed.get(name)
        if not isinstance(meta, dict) or meta.get("removed"):
            continue
        if blobs is None:
            files = folders[name]
            text = files.get("plugin.toml")
        else:
            files = None
            text = (manifests or {}).get(name)
        if text is None:
            continue
        try:
            entry = manifest_entry(read_toml(text.decode("utf-8")))
        except (ValueError, UnicodeDecodeError) as e:
            _warn(f"plugins/{name}/plugin.toml cannot be read ({e}); {name} is left out")
            continue
        yanked = meta.get("yanked")
        if isinstance(yanked, dict) and entry["version"] in yanked:
            continue
        if files is not None:
            entry["files"] = sorted(files)
            entry["hash"] = hash_files(files)
        else:
            entry["files"] = sorted(blobs[name])
            entry["hash"] = None
            entry["blobs"] = dict(blobs[name])
        if meta.get("default") is True:
            entry["default"] = True
        if isinstance(meta.get("h7"), str):
            entry["h7"] = meta["h7"]
        copy_incompatible(meta, entry)
        plugins[name] = entry
    return {"format": INDEX_FORMAT, "plugins": plugins}


def runs_on(entry: dict, h7_version: str | None) -> bool:
    """Whether the entry's registry ``h7`` range (``"<0.6.0"``) allows this
    H7. An entry without one runs on any; with one, an unknown H7 does not
    count as in it. A pre-release counts as its release, as in the server."""
    req = entry.get("h7")
    if not isinstance(req, str):
        return True
    try:
        v = semver.Version.parse(h7_version or "")
        return semver.Req.parse(req).matches(semver.Version.parse(f"{v.major}.{v.minor}.{v.patch}"))
    except semver.SemverError:
        return False


def copy_incompatible(source: dict, entry: dict) -> None:
    """Copies the registry's ``incompatible`` (the first H7 a plugin does
    not start on) and its ``reason`` into an index entry."""
    if isinstance(source.get("incompatible"), str):
        entry["incompatible"] = source["incompatible"]
        if isinstance(source.get("reason"), str):
            entry["reason"] = source["reason"]


def refusal(entry: dict, h7_version: str | None) -> str | None:
    """Why the entry does not start on this H7, or None when it does: the
    registry marks it ``incompatible`` from this H7 or an older one. An H7
    that is not a version is not refused, as with ``min_h7``. A
    pre-release counts as its release, as in the server."""
    first = entry.get("incompatible")
    if not isinstance(first, str):
        return None
    try:
        v = semver.Version.parse(h7_version or "")
        if semver.Version.parse(f"{v.major}.{v.minor}.{v.patch}") < semver.Version.parse(first):
            return None
    except (semver.SemverError, TypeError):
        return None
    reason = entry.get("reason")
    return reason if isinstance(reason, str) and reason else f"the registry marks it as not starting on H7 {first} or newer"


def built_for(entry: dict) -> str:
    """The H7 an entry's registry ``h7`` range is for: "H7 0.5" for
    ``"<0.6.0"``, else "H7 <range>"."""
    req = str(entry.get("h7", "")).strip()
    m = re.fullmatch(r"<\s*(\d+)\.(\d+)\.0", req)
    if m and int(m.group(2)) > 0:
        return f"H7 {m.group(1)}.{int(m.group(2)) - 1}"
    return f"H7 {req}"


# ------------------------------------------------------------------ state


@dataclass
class Home:
    """An H7 home's plugins and lockfile."""

    path: Path
    lock: dict = field(default_factory=dict)

    @staticmethod
    def open(path: Path) -> "Home":
        return Home(path, read_lock(path))

    def save(self) -> None:
        write_lock(self.path, self.lock)

    def dir(self, name: str) -> Path:
        return plugins_dir(self.path) / name

    def installed(self) -> dict[str, dict]:
        """Every plugin folder present, with its lock entry (or ``{}``)."""
        found = {}
        root = plugins_dir(self.path)
        if root.is_dir():
            for d in sorted(root.iterdir()):
                # Schema 3 keeps the code in src/, beside plugin.toml.
                schema_3 = (d / "plugin.toml").is_file() and (d / "src" / "init.luau").is_file()
                if d.is_dir() and ((d / "init.luau").is_file() or schema_3):
                    found[d.name] = self.lock["plugins"].get(d.name, {})
        return found

    def loose(self, name: str) -> bool:
        """A loose ``<name>.luau`` replaces the folder. h7 matches the exact
        name, so compare against the real names (Windows ignores case)."""
        root = plugins_dir(self.path)
        want = f"{name}.luau"
        try:
            return any(p.name == want and p.is_file() for p in root.iterdir())
        except OSError:
            return False

    def schema_3(self, name: str) -> bool:
        """Its code is in src/, or its plugin.toml says schema = 3: the
        folder is taken, but this h7 cannot load it (a schema-3 manifest
        beside a root init.luau is refused too), so it does not count as a
        dependency."""
        d = self.dir(name)
        # A loose <name>.luau replaces the folder: h7 loads that instead.
        if self.loose(name):
            return False
        # h7 loads a root init.luau whenever there is one (and does not
        # look in src/ then): only src/init.luau without it is schema 3.
        if not (d / "init.luau").is_file() and (d / "src" / "init.luau").is_file():
            return True
        try:
            text = (d / "plugin.toml").read_text(encoding="utf-8")
        except (OSError, ValueError):
            return False
        return says_schema_3(text)

    def edited(self, name: str) -> bool:
        """Its files differ from what was installed (or H7 never installed it)."""
        entry = self.lock["plugins"].get(name)
        return entry is None or hash_dir(self.dir(name)) != entry.get("hash")

    def is_default(self, name: str) -> bool:
        """H7 seeded it, or the registry marked it a default when it was installed."""
        entry = self.lock["plugins"].get(name) or {}
        return entry.get("source") == FROM_DEFAULTS or bool(entry.get("default"))

    def requires(self, name: str) -> list[str]:
        entry = self.lock["plugins"].get(name) or {}
        return list(entry.get("requires", []))


# ------------------------------------------------------------- operations


#: Modules h7-server gives a v1 plugin's ``h7.require`` in place of a
#: schema 3 plugin of the name (``BRIDGES`` in
#: server/h7-server/src/plugins.rs): a v1 plugin that needs one loads
#: whatever that plugin is.
BRIDGED = frozenset({"motion"})


@dataclass
class Step:
    name: str
    #: "install" from the registry, or "restore" a removed default.
    kind: str


def resolve(names: list[str], registry: Registry, home: Home, h7_version: str | None) -> list[Step]:
    """What to install for ``names``, dependencies first.

    A dependency already installed is kept as is; a default the user
    removed is restored by h7-server (``"default": true`` in the index);
    anything else comes from the registry.
    """
    available = registry.plugins()
    installed = home.installed()
    plan: list[Step] = []
    planned: set[str] = set()
    # A dependency the user named too is wanted, whatever the order.
    requested = set(names)
    checked: set[str] = set()

    def check_installed(name: str, stack: list[str]) -> None:
        """An installed dependency is kept, so what it needs must load
        too: none of them may be a schema 3 plugin."""
        if name in checked:
            return
        checked.add(name)
        if name in BRIDGED and home.schema_3(name):
            # h7-server bridges it: v1 never sees the folder, nor what it needs.
            return
        if home.schema_3(name):
            raise Failure(
                f"{stack[-1]} needs {name}, but your {name} is a schema 3 plugin, "
                "which this h7 cannot load: move that folder aside first"
            )
        if home.loose(name):
            # h7 loads the loose script, not the folder its lock entry is for.
            return
        for dep in home.requires(name):
            # One the user named too is installed afresh, so is not kept.
            if dep in requested or dep in planned:
                continue
            if dep in installed and dep not in stack:
                check_installed(dep, stack + [name])

    def visit(name: str, stack: list[str], wanted: bool) -> None:
        safe_name(name)
        wanted = wanted or name in requested
        if name in stack:
            raise Failure("plugins need each other in a cycle: " + " -> ".join(stack + [name]))
        if name in planned:
            return
        if name in installed and not wanted:
            if stack:
                check_installed(name, stack)
            return
        entry = available.get(name)
        if entry and entry.get("default") and name in home.lock["removed"] and name not in installed:
            # What it needs comes first, as for an install.
            for dep in entry.get("requires", []):
                visit(dep, stack + [name], False)
            plan.append(Step(name, "restore"))
            planned.add(name)
            return
        if entry is None:
            if stack:
                raise Failure(f"{stack[-1]} needs {name}, which is not in the registry")
            raise Failure(f"no plugin {name} in the registry (h7 plugin search lists them)")
        if h7_version and VERSION.match(h7_version) and not runs_on(entry, h7_version):
            raise Failure(
                f"{name} {entry['version']} is for {built_for(entry)} (it needs H7 {entry['h7']});"
                f" this is H7 {h7_version}"
            )
        need = entry.get("min_h7")
        if need and h7_version and VERSION.match(h7_version):
            if parse_version(h7_version) < parse_version(need):
                raise Failure(f"{name} {entry['version']} needs h7 {need} or later (this is {h7_version})")
        for dep in entry.get("requires", []):
            visit(dep, stack + [name], False)
        plan.append(Step(name, "install"))
        planned.add(name)

    for name in names:
        visit(name, [], True)
    return plan


def built_ref(env) -> str:
    """The branch h7-server was built from: ``H7_DEFAULT_REF`` (the server
    passes it), else what ``$H7_SERVER --registry-ref`` says (``h7 plugin``),
    else ``master``."""
    ref = (env.get("H7_DEFAULT_REF") or "").strip()
    server = env.get("H7_SERVER")
    if not ref and server and Path(server).exists():
        flags = CREATE_NO_WINDOW if sys.platform == "win32" else 0
        try:
            done = subprocess.run(
                [server, "--registry-ref"], capture_output=True, text=True, creationflags=flags, timeout=10
            )
            if done.returncode == 0:
                ref = done.stdout.strip()
        except (OSError, subprocess.SubprocessError):
            ref = ""
    return ref if REF.match(ref) else DEFAULT_REF


def reset_defaults(
    names: list[str], server: str | None, *, force: bool = False, home: Path | None = None
) -> list[str]:
    """Asks h7-server, which carries the defaults, to bring them back
    (``h7-server seed --reset``): all of them without ``names``."""
    if not server or not Path(server).exists():
        which = " ".join(names)
        raise Failure(
            (f"{which} is a default plugin you removed; bring it back with" if names
             else "resetting the defaults needs h7-server; run")
            + f" `h7 plugin reset-defaults{' ' + which if which else ''}`"
        )
    flags = CREATE_NO_WINDOW if sys.platform == "win32" else 0
    done = subprocess.run(
        [server, "seed", "--reset"] + (["--force"] if force else []) + list(names),
        capture_output=True,
        text=True,
        creationflags=flags,
        # This command holds this home's plugin folder lock (WRITES):
        # h7-server works on the same home and must not wait for it.
        env={**os.environ, **({"H7_HOME": str(home), "H7_PLUGINS_LOCKED": str(home)} if home else {})},
    )
    if done.returncode != 0:
        raise Failure((done.stderr or done.stdout).strip().removeprefix("h7-server: "))
    return [line for line in done.stdout.splitlines() if line.strip()]


def place(home: Home, name: str, files: dict[str, bytes], keep: Path | None = None) -> None:
    """Writes a plugin's files into a fresh folder, then swaps it in. With
    ``keep``, the old folder (if any) moves there and stays, for a
    transaction to put back."""
    safe_name(name)
    root = plugins_dir(home.path)
    root.mkdir(parents=True, exist_ok=True)
    final = plugin_folder(home.path, name)
    # Outside the plugin folder, so the server never loads it half-written.
    temp = home.path / ".installing" / name
    if temp.exists():
        shutil.rmtree(temp)
    for rel, data in files.items():
        target = temp / Path(*safe_path(rel).parts)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
    # The old folder moves aside first and comes back if the new one cannot
    # go in, so a failed swap never leaves the plugin missing.
    old = keep or temp.parent / f"{name}.old"
    if os.path.lexists(old):
        _remove(old)
    old.parent.mkdir(parents=True, exist_ok=True)
    had_old = os.path.lexists(final)
    if had_old:
        rename(final, old)
    try:
        rename(temp, final)
    except OSError:
        if had_old:
            rename(old, final)
        raise
    if had_old and keep is None:
        shutil.rmtree(old, ignore_errors=True)
    try:
        temp.parent.rmdir()
    except OSError:
        pass


# ------------------------------------------------------------ transactions


def journal_path(home: Path) -> Path:
    return home / "pkg" / "txn.json"


class Txn:
    """An install's journal (``<home>/pkg/txn.json``): each plugin folder it
    swaps, the old one kept aside (in a folder of this transaction's own)
    and the lock entry it had. If the install stops part-way (an error, or
    the process killed), every swap is undone, so the plugins are as they
    were. Kept folders go once it is done."""

    def __init__(self, home: Home, op: str):
        self.home = home
        self.path = journal_path(home.path)
        self.data = {"op": op, "started": now_utc(), "id": uuid.uuid4().hex[:12], "steps": []}
        self.write()

    def kept(self, name: str) -> Path:
        return txn_dir(self.home.path, self.data["id"]) / name

    def swap(self, name: str, files: dict[str, bytes]) -> None:
        """``place``, journaled first."""
        folder = plugin_folder(self.home.path, name)
        self.data["steps"].append(
            {
                "name": name,
                "had": os.path.lexists(folder),
                "entry": copy.deepcopy(self.home.lock["plugins"].get(name)),
                "removed": name in self.home.lock["removed"],
                "hash": hash_files(files),
                "files": sorted(files),
                "done": False,
            }
        )
        self.write()
        place(self.home, name, files, keep=self.kept(name))
        self.data["steps"][-1]["done"] = True
        self.write()

    def mark(self, entries: dict[str, dict]) -> None:
        """Lock entries about to change without a swap, journaled first as
        they were: an undo puts them back."""
        self.data.setdefault("marks", {}).update(copy.deepcopy(entries))
        self.write()

    def write(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        temp = self.path.with_name(f"txn.{os.getpid()}.tmp")
        with open(temp, "w", encoding="utf-8") as f:
            json.dump(self.data, f, indent=2)
            f.flush()
            os.fsync(f.fileno())
        rename(temp, self.path)

    def commit(self) -> None:
        """Done: the journal goes first (then nothing is undone), then
        what was kept."""
        _unlink(self.path)
        shutil.rmtree(txn_dir(self.home.path, self.data["id"]), ignore_errors=True)
        _tidy(self.home.path)

    def undo(self) -> list[str]:
        names = undo(self.home.path, self.data)
        self.home.lock = read_lock(self.home.path)
        return names


def txn_dir(home: Path, txn_id: str) -> Path:
    if not re.fullmatch(r"[0-9a-f]{1,32}", txn_id or ""):
        raise Failure(f"the install journal {journal_path(home)} is not one h7 wrote")
    return home / ".installing" / f".txn-{txn_id}"


def _unlink(path: Path) -> None:
    """``unlink``, tried again for a moment while Windows refuses it."""
    for attempt in range(10):
        try:
            path.unlink(missing_ok=True)
            return
        except PermissionError:
            if attempt == 9:
                raise
            time.sleep(0.05 * (attempt + 1))


def _tidy(home: Path) -> None:
    try:
        (home / ".installing").rmdir()
    except OSError:
        pass


def undo(home: Path, data: dict) -> list[str]:
    """Puts back what a journal says was swapped, the last first: each
    folder, then every step's lock entry. Safe to run again if it stops
    part-way: a folder goes by a rename into the transaction's own folder,
    and the journal goes last. Anything it cannot be sure of (a journal
    it does not understand, a folder that is not the one installed where an
    old one must come back) stops it, with nothing thrown away. Returns the
    plugins put back."""
    kept_dir = txn_dir(home, data.get("id", ""))
    steps = data.get("steps")
    marks = data.get("marks", {})
    if (
        not isinstance(steps, list)
        or not all(_valid_step(step) for step in steps)
        or not isinstance(marks, dict)
        or not all(isinstance(n, str) and NAME.match(n) and isinstance(e, dict) for n, e in marks.items())
    ):
        raise Failure(f"the install journal {journal_path(home)} is not one h7 wrote; look at it, then delete it")
    lock = read_lock(home)
    # Entries changed without a swap (a dependency marked explicit).
    for name, entry in marks.items():
        lock["plugins"][name] = entry
    names = []
    for n, step in reversed(list(enumerate(steps))):
        name = step["name"]
        # The shape only: a journal from before device names were refused
        # must still undo (on Windows such a folder never existed).
        if not NAME.match(name):
            raise Failure(f"not a valid plugin name: {name!r}")
        final = plugin_folder(home, name)
        kept = kept_dir / name
        gone = kept_dir / f".gone-{n}"
        ours = os.path.lexists(final) and _is_installed(final, step)
        if ours:
            # A step killed before its swap began has no folder of its own
            # yet: what goes, goes there.
            kept_dir.mkdir(parents=True, exist_ok=True)
        if os.path.lexists(kept):
            # The swap started: what is there now is the new one (or nothing).
            if os.path.lexists(final):
                if not ours:
                    raise Failure(
                        f"{final} is not what the stopped install put there, and the old"
                        f" {name} is kept in {kept}: put back what you need, then delete"
                        f" {journal_path(home)}"
                    )
                rename(final, gone)
            rename(kept, final)
        elif not step["had"] and ours:
            # A new plugin goes (a folder made since, or edited, stays).
            rename(final, gone)
        entry = step["entry"]
        if entry is None:
            lock["plugins"].pop(name, None)
        else:
            lock["plugins"][name] = entry
        removed = [r for r in lock["removed"] if r != name]
        if step["removed"]:
            removed.append(name)
        lock["removed"] = removed
        names.append(name)
    write_lock(home, lock)
    _unlink(journal_path(home))
    shutil.rmtree(kept_dir, ignore_errors=True)
    _tidy(home)
    return list(reversed(names))


def _valid_step(step) -> bool:
    return (
        isinstance(step, dict)
        and isinstance(step.get("name"), str)
        and isinstance(step.get("had"), bool)
        and isinstance(step.get("removed"), bool)
        and isinstance(step.get("hash"), str)
        and isinstance(step.get("files"), list)
        and (step.get("entry") is None or isinstance(step.get("entry"), dict))
    )


def _is_installed(folder: Path, step: dict) -> bool:
    """The folder holds exactly the files a step installed: none more (not
    even clutter such as ``.git``), none changed."""
    if folder.is_symlink() or not folder.is_dir():
        return False
    found = read_dir(folder, everything=True)
    return sorted(found) == sorted(step["files"]) and hash_files(found) == step["hash"]


def _remove(path: Path) -> None:
    """A plugin folder, or a link to one (the link only)."""
    if path.is_symlink() or _is_junction(path):
        try:
            os.unlink(path)
        except OSError:
            os.rmdir(path)  # A link to a folder, on Windows.
    elif path.exists():
        shutil.rmtree(path)


def _is_junction(path: Path) -> bool:
    is_junction = getattr(os.path, "isjunction", None)
    return bool(is_junction and is_junction(path))


def recover(home: Path) -> list[str]:
    """Undoes an install that stopped part-way (its journal is still
    there). Run first by every command that changes the plugins, holding
    the lock. Returns a notice, or nothing. A journal that cannot be read
    stops the command: what it kept is never thrown away unread."""
    path = journal_path(home)
    if not path.exists():
        return []
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as e:
        raise Failure(
            f"an earlier install stopped part-way and its journal {path} cannot be read ({e});"
            f" the old plugins it kept are in {home / '.installing'}. Put back what you need,"
            " then delete the journal"
        ) from None
    if not isinstance(data, dict):
        raise Failure(f"the install journal {path} is not one h7 wrote; look at it, then delete it")
    names = undo(home, data)
    what = ", ".join(names) if names else "nothing to put back"
    # A notice before the command's own output, which goes on: no next step.
    said = f"an earlier {data.get('op', 'install')} stopped part-way; undone ({what})"
    return coded(said, Codes.TXN_RECOVERED, step=False)


def rename(source: Path, target: Path, sleep=None) -> None:
    """``os.replace``, tried again for about five seconds while Windows
    refuses it (an antivirus or the search indexer holding a new file a
    moment)."""
    sleep = sleep or time.sleep
    delay = 0.05
    for attempt in range(10):
        try:
            os.replace(source, target)
            return
        except PermissionError:
            if attempt == 9:
                raise
            sleep(delay)
            delay = min(delay * 2, 1.0)


def install(
    names: list[str],
    registry: Registry,
    home: Home,
    *,
    force: bool = False,
    h7_version: str | None = None,
    server: str | None = None,
    upgrade_only: bool = False,
    ask: bool = False,
    yes: bool = False,
) -> list[str]:
    """Installs ``names`` and what they need. Returns what it did, line by
    line. Refuses, before writing anything, to replace files the user
    edited unless ``force``.

    A schema 3 plugin's services that need the user's consent are asked
    about first (``ask``: there is a terminal to answer in; ``yes``: the
    answer is yes), and the yes is recorded once installed. With neither,
    the report says what each runs without and how to allow it."""
    report: list[str] = []
    available = registry.plugins()
    plan = resolve(names, registry, home, h7_version)
    installed = home.installed()

    # Decide everything before touching the disk.
    downloads: dict[str, dict[str, bytes]] = {}
    named: list[str] = []
    for step in plan:
        if step.kind != "install":
            continue
        entry = available[step.name]
        if step.name in installed:
            current = home.lock["plugins"].get(step.name)
            if home.edited(step.name) and not force:
                why = (
                    "you changed its files since it was installed"
                    if current
                    else "a plugin folder of that name exists that h7 did not install"
                )
                raise Failure(f"{step.name}: {why}; --force replaces it (nothing was changed)")
            if current and registry.unchanged(step.name, home) and not force:
                if not upgrade_only:
                    report.append(f"{step.name} {entry['version']} is already installed")
                    # Asked for by name now, though it came as a dependency:
                    # marked once the whole install has worked.
                    if step.name in names:
                        named.append(step.name)
                continue
        downloads[step.name] = registry.download(step.name)

    def mark_named(txn: "Txn | None" = None) -> None:
        marks = {}
        for name in named:
            recorded = home.lock["plugins"].get(name)
            if isinstance(recorded, dict) and recorded.get("explicit") is not True:
                marks[name] = recorded
        if not marks:
            return
        if txn:
            txn.mark(marks)
        for recorded in marks.values():
            recorded["explicit"] = True
        home.save()

    if not downloads and not any(step.kind == "restore" for step in plan):
        mark_named()
        return report
    consenting = v2_downloads(downloads) if server and Path(server).exists() else []
    if consenting and (ask or yes):
        ask_consent(server, home.path, {n: downloads[n] for n in consenting}, yes=yes)
    txn = Txn(home, "update" if upgrade_only else "install")
    try:
        _apply(plan, names, downloads, available, home, txn, report, server, upgrade_only)
        # Inside the transaction: once it is committed, a failure must
        # not fail the command. Journaled: an undo puts the flags back.
        mark_named(txn)
    except BaseException:
        try:
            txn.undo()
        except OSError:
            pass  # The journal stays: the next command undoes it.
        raise
    txn.commit()
    if consenting:
        # Installed now: a failure here must not fail the command.
        verb = "--record" if ask or yes else "--check"
        report.extend(consent_lines(server, home.path, verb, consenting))
    return report


def v2_downloads(downloads: dict[str, dict[str, bytes]]) -> list[str]:
    """The downloaded plugins that are schema 3: they have services that
    may need the user's consent (v1 plugins have none)."""
    return sorted(
        name
        for name, files in downloads.items()
        if says_schema_3(files.get("plugin.toml", b"").decode("utf-8", "replace"))
    )


def ask_consent(server: str, home: Path, downloads: dict[str, dict[str, bytes]], *, yes: bool) -> None:
    """The install prompt for ``downloads``, before anything is written
    (``h7-server plugin consent --ask``): the user answers on this
    terminal. Raises Failure if they did not say yes."""
    flags = CREATE_NO_WINDOW if sys.platform == "win32" else 0
    with tempfile.TemporaryDirectory(prefix="h7-consent-") as tmp:
        dirs = []
        for name, files in sorted(downloads.items()):
            safe_name(name)
            root = Path(tmp) / name
            for rel, data in files.items():
                target = root.joinpath(*safe_path(rel).parts)
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(data)
            dirs.append(str(root))
        try:
            done = subprocess.run(
                [server, "plugin", "consent", "--ask", *(["--yes"] if yes else []), *dirs],
                # The prompt goes to the terminal's stderr: stdout may be
                # the handler's JSON result (`--json`).
                stdout=2,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
                errors="replace",
                creationflags=flags,
                env={**os.environ, "H7_HOME": str(home)},
            )
        except OSError as e:
            raise Failure(f"cannot ask about the plugins' permissions ({e}); nothing was installed")
    if done.returncode != 0:
        said = (done.stderr or "").strip().removeprefix("h7-server: ")
        raise Failure(said or "you did not allow it; nothing was installed")


def consent_lines(server: str, home: Path, verb: str, names: list[str]) -> list[str]:
    """``h7-server plugin consent --record`` (the user said yes) or
    ``--check`` (nobody was asked) for installed plugins ``names``: what
    it says, line by line. A failure is a line too: the install stands."""
    flags = CREATE_NO_WINDOW if sys.platform == "win32" else 0
    try:
        done = subprocess.run(
            [server, "plugin", "consent", verb, *names],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=flags,
            env={**os.environ, "H7_HOME": str(home)},
        )
    except OSError as e:
        return [f"note: cannot record your consent ({e}); run `h7 plugin consent {' '.join(names)}`"]
    lines = [line for line in done.stdout.splitlines() if line.strip()]
    if done.returncode != 0:
        said = (done.stderr or "").strip().removeprefix("h7-server: ")
        lines.append(f"note: {said or 'h7-server failed'}; run `h7 plugin consent {' '.join(names)}`")
    return lines


def _apply(plan, names, downloads, available, home, txn, report, server, upgrade_only) -> None:
    """Install's writes, each folder swap journaled in ``txn``."""
    for step in plan:
        if step.kind == "restore":
            report.extend(reset_defaults([step.name], server, home=home.path))
            home.lock = read_lock(home.path)  # h7-server wrote it
            continue
        if step.name not in downloads:
            continue
        entry = available[step.name]
        before = home.lock["plugins"].get(step.name)
        txn.swap(step.name, downloads[step.name])
        recorded = record(
            home.lock,
            step.name,
            {
                "version": entry["version"],
                "hash": entry["hash"],
                "source": FROM_REGISTRY,
                "requires": list(entry.get("requires", [])),
            },
        )
        if entry.get("default"):
            recorded["default"] = True
        else:
            recorded.pop("default", None)
        if step.name in names and not upgrade_only:
            recorded["explicit"] = True
        else:
            recorded.setdefault("explicit", False)
        home.lock["removed"] = [r for r in home.lock["removed"] if r != step.name]
        home.save()
        loose = plugins_dir(home.path) / f"{step.name}.luau"
        if loose.exists():
            report.append(f"note: your script {loose.name} replaces the {step.name} plugin while it exists")
        if before and before.get("version") != entry["version"]:
            report.append(f"updated {step.name} {before.get('version')} -> {entry['version']}")
        elif before:
            report.append(f"reinstalled {step.name} {entry['version']}")
        else:
            report.append(f"installed {step.name} {entry['version']}")


def update(
    names: list[str],
    registry: Registry,
    home: Home,
    *,
    force: bool = False,
    h7_version: str | None = None,
    server: str | None = None,
    ask: bool = False,
    yes: bool = False,
) -> list[str]:
    """Brings registry plugins up to the index. Defaults update with H7.
    ``ask`` and ``yes`` as for :func:`install`."""
    available = registry.plugins()
    installed = home.installed()
    report: list[str] = []
    targets = names or sorted(
        n for n, e in installed.items() if e.get("source") == FROM_REGISTRY and not e.get("pinned")
    )
    if not names:
        for n, e in sorted(installed.items()):
            if e.get("source") == FROM_REGISTRY and e.get("pinned"):
                report.append(f"{n}: kept at {e.get('version')} (pinned; h7 plugin update {n} updates it)")
    todo = []
    for name in targets:
        entry = home.lock["plugins"].get(name)
        if name not in installed:
            raise Failure(f"{name} is not installed")
        if entry and entry.get("source") == FROM_DEFAULTS:
            report.append(f"{name} is a default plugin: it updates with H7")
            continue
        if name not in available:
            report.append(f"{name} is not in the registry; kept as is")
            continue
        if entry and registry.unchanged(name, home):
            continue
        if not names and not force and home.edited(name):
            # One edited plugin does not hold back the others.
            report.append(
                f"{name}: kept as is: you changed its files since it was installed;"
                f" h7 plugin update {name} --force replaces them"
            )
            continue
        todo.append(name)
    if todo:
        report.extend(
            install(
                todo,
                registry,
                home,
                force=force,
                h7_version=h7_version,
                server=server,
                upgrade_only=True,
                ask=ask,
                yes=yes,
            )
        )
    if not report:
        report.append("everything is up to date")
    return report


def _data_size(folder: Path) -> str | None:
    """Total file size, or None for an empty folder."""
    if not any(folder.iterdir()):
        return None
    size = 0
    for path in folder.rglob("*"):
        try:
            info = path.lstat()
        except FileNotFoundError:
            continue  # The server may have replaced a file while we counted.
        if stat.S_ISREG(info.st_mode):
            size += info.st_size
    if size < 1024:
        return f"{size} B"
    for unit in ("KiB", "MiB", "GiB", "TiB"):
        size /= 1024
        if size < 1024:
            break
    return f"{size:.1f} {unit}"


def _remove_readonly(func, path, exc_info):
    """Retry a Windows deletion after clearing the read-only attribute."""
    error = exc_info[1]
    if (
        sys.platform != "win32"
        or not isinstance(error, PermissionError)
        or func not in (os.unlink, os.rmdir)
    ):
        raise error
    os.chmod(path, stat.S_IWRITE)
    func(path)


def _check_purge(home: Path, folder: Path) -> None:
    """Refuses a data folder that is a link, or under one."""
    if folder.is_symlink() or folder.resolve() != home.resolve() / "plugin-data" / folder.name:
        raise Failure(f"refusing to purge a linked data folder: {folder}")


def _check_live_purge(home: Path, names: list[str]) -> None:
    # A loose script survives removal and keeps using its old store generation.
    for script in plugins_dir(home).glob("*.luau"):
        if script.suffix == ".luau" and script.stem in names and script.is_file():
            raise Failure(f"stop H7 before purging data used by {script.name}")


def _remove_retired(retired: Path) -> None:
    # As in store.rs, persist the rename before removing even the marker.
    # A previous attempt may have stopped before syncing the directory.
    if os.name == "posix":
        fd = os.open(retired.parent, os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    shutil.rmtree(retired, onerror=_remove_readonly)


def _mark_purge(folder: Path) -> None:
    # Each request supersedes even a marker H7 is still processing. Publish
    # a complete id in one rename, staging it outside the directory H7 moves.
    purge_id = uuid.uuid4().hex
    temp = folder.parent / f".purge-{purge_id}.tmp"
    folder.parent.mkdir(parents=True, exist_ok=True)
    try:
        temp.write_bytes(purge_id.encode("ascii"))
        try:
            rename(temp, folder / ".purge")
        except FileNotFoundError:
            # The first write is queued or H7 just retired the old marker.
            folder.mkdir(exist_ok=True)
            rename(temp, folder / ".purge")
    finally:
        temp.unlink(missing_ok=True)


def _purge_data(home: Path, name: str, folder: Path, retired: Path) -> str | None:
    _check_purge(home, folder)
    _check_purge(home, retired)
    # Either H7 or a previous offline purge may have stopped after the rename.
    # Keep server.lock until deletion finishes, as H7 recovers the same path.
    with (home / "server.lock").open("a+b") as handle:
        if _try_lock(handle):
            if not folder.is_dir() and not retired.is_dir():
                return None
            if retired.is_dir():
                _remove_retired(retired)
            if folder.is_dir():
                os.replace(folder, retired)
                _remove_retired(retired)
            return f"deleted {name}'s data in {folder}"
    _check_live_purge(home, [name])  # H7 may have started since the checks in remove.
    # Even the first write can be queued in memory with no directory yet.
    _mark_purge(folder)
    return (
        f"marked {name}'s data in {folder} for deletion. H7 is running, so "
        "the data is deleted when H7 next reads or writes it. You can also run this again once H7 is stopped."
    )


def remove(
    names: list[str], home: Home, *, force: bool = False, purge: bool = False
) -> list[str]:
    """Removes plugins. Refuses if another installed plugin needs one, or
    if the user edited one, unless ``force``. A default stays removed:
    seeding does not bring it back. With ``purge``, also remove data left
    by a previously removed plugin."""
    installed = home.installed()
    data = {name: _data_folders(home.path, name) for name in names}
    for name, folders in data.items():
        if name not in installed:
            if not purge:
                raise Failure(f"{name} is not installed")
            if not any(path.is_dir() for path in folders):
                # After a plain remove only a running server can still
                # have data for a name with no directory. Accept the same
                # local plugin names as remove, including escaped ones.
                plugin_folder(home.path, name)
                with (home.path / "server.lock").open("a+b") as handle:
                    # The server may have drained its first write before unlocking.
                    if _try_lock(handle) and not any(path.is_dir() for path in folders):
                        raise Failure(f"{name} is not installed")
        if purge:
            # Before anything is removed: a refusal leaves everything as it was.
            for path in folders:
                _check_purge(home.path, path)
    if purge:
        with (home.path / "server.lock").open("a+b") as handle:
            if not _try_lock(handle):
                _check_live_purge(home.path, names)
    names = [name for name in data if name in installed]
    if not force:
        for name in names:
            needing = sorted(
                other
                for other in installed
                if other not in names and name in home.requires(other)
            )
            if needing:
                raise Failure(
                    f"{', '.join(needing)} {'needs' if len(needing) == 1 else 'need'}"
                    f" {name}: remove {'it' if len(needing) == 1 else 'them'} too,"
                    " or use --force"
                )
            if home.edited(name):
                raise Failure(
                    f"{name}: you changed its files since it was installed;"
                    " --force removes it anyway (nothing was changed)"
                )
    report = []
    for name in names:
        shutil.rmtree(plugin_folder(home.path, name))
        entry = home.lock["plugins"].pop(name, None)
        if (entry or {}).get("source") == FROM_DEFAULTS or (entry or {}).get("default"):
            if name not in home.lock["removed"]:
                home.lock["removed"].append(name)
            report.append(
                f"removed {name} (a default: it stays removed;"
                f" `h7 plugin reset-defaults {name}` brings it back)"
            )
        else:
            report.append(f"removed {name}")
        home.save()
    for name, (folder, retired) in data.items():
        if purge:
            line = _purge_data(home.path, name, folder, retired)
            if line is not None:
                report.append(line)
        elif folder.is_dir():
            try:
                size = _data_size(folder)
            except OSError:
                # The plugin is removed; what is left is only a hint.
                size = "size unknown"
            if size is not None:
                report.append(
                    f"kept {name}'s data ({size}) in {folder}. "
                    f"You can remove it with h7 plugin remove {name} --purge"
                )
    return report


def v1_gate(env: dict[str, str] | None = None) -> bool:
    """Whether h7-server loads no plugin API v1 code (design spec 20.1:
    H7 0.5 loads none). The server sets ``H7_V1_GATE`` while its gate is
    on; unset (an older server, or the server's own tests of the v1
    runtime), every v1 plugin loads."""
    return (os.environ if env is None else env).get("H7_V1_GATE") is not None


def is_v2_folder(folder: Path) -> bool:
    """A plugin in plugin API v2's layout: a schema 3 (or later)
    ``plugin.toml`` and ``src/init.luau``."""
    try:
        text = (folder / "plugin.toml").read_text(encoding="utf-8")
    except (OSError, ValueError):
        return False
    schema = None
    # The top-level key, before any table (Python 3.9 has no tomllib).
    for line in text.splitlines():
        if line.lstrip().startswith("["):
            break
        found = _SCHEMA.match(line)
        if found:
            schema = int(found.group(1))
    return schema is not None and schema >= 3 and (folder / "src" / "init.luau").is_file()


_SCHEMA = re.compile(r"^\s*schema\s*=\s*(\d+)\s*(?:#.*)?$")


def needs_migrate(path: Path, gated: bool) -> str:
    """`` needs migrate: ...`` for a v1 plugin (folder or loose script) the
    server does not load, else ``""``."""
    if not gated:
        return ""
    if path.is_dir():
        if is_v2_folder(path):
            return ""
        return f"  needs migrate: plugin API v1 code is not loaded (h7 plugin migrate {path})"
    folder = path.with_suffix("")
    return (
        f"  needs migrate: plugin API v1 code is not loaded "
        f"(move it to {folder / 'init.luau'}, then h7 plugin migrate {folder})"
    )


def listing(home: Home, env: dict[str, str] | None = None) -> list[str]:
    installed = home.installed()
    gated = v1_gate(env)
    root = plugins_dir(home.path)
    lines = []
    for name, entry in installed.items():
        migrate = needs_migrate(root / name, gated)
        if not entry:
            lines.append(f"{name}  (yours: not installed by h7){migrate}")
            continue
        state = "  edited" if home.edited(name) else ""
        mark = "  [default]" if home.is_default(name) else ""
        lines.append(f"{name} {entry.get('version', '?')}  {entry.get('source', '?')}{state}{mark}{migrate}")
    for name in sorted(set(home.lock["plugins"]) - set(installed)):
        lines.append(f"{name}  missing: its folder is gone")
    for name in home.lock["removed"]:
        lines.append(f"{name}  removed default (h7 plugin reset-defaults {name})")
    if root.is_dir():
        for script in sorted(root.glob("*.luau")):
            migrate = needs_migrate(script, gated)
            lines.append(f"{script.stem}  (your script {script.name}){migrate}")
    return lines or ["no plugins installed"]


def search(query: str, registry: Registry, home: Home, h7_version: str | None = None) -> list[str]:
    """One line a matching plugin. One that does not run on this H7 (its
    registry ``h7`` range, such as a plugin for H7 0.5) says which H7 it
    is for. One the registry marks as not starting on this H7 is left
    out; ``info`` says why."""
    installed = home.installed()
    query = query.lower()
    lines = []
    for name, entry in sorted(registry.plugins().items()):
        text = f"{name} {entry.get('description', '')}".lower()
        if query and query not in text:
            continue
        if refusal(entry, h7_version) is not None:
            continue
        mark = "  [default]" if entry.get("default") else ""
        mark += "  [installed]" if name in installed else ""
        if not runs_on(entry, h7_version):
            this = f", not this H7 {h7_version}" if h7_version else ""
            mark += f"  [for {built_for(entry)}{this}]"
        lines.append(f"{name} {entry['version']}  {entry.get('description', '')}{mark}")
    return lines or [f"no plugin matches {query!r}" if query else "the registry is empty"]


def available(registry: Registry, home: Home) -> list[str]:
    """Every registry plugin as one JSON object a line, for a plugin
    manager: ``name``, ``version``, ``description``, ``default``,
    ``requires``, ``min_h7``, ``h7`` (registry.toml's range, when set),
    ``notes`` (the latest version's, from index.v2.json) and, when
    installed, ``installed`` (its version, or ``"?"`` for one H7 did not
    install), ``source`` (``registry``,
    ``default``, ...), ``edited``, ``pinned`` and ``update``: whether
    ``h7 plugin update <name>`` would change it (a registry plugin whose
    files differ from the registry's; defaults update with H7)."""
    installed = home.installed()
    lines = []
    for name, entry in sorted(registry.plugins().items()):
        item = {
            "name": name,
            "version": entry.get("version", ""),
            "description": entry.get("description", ""),
            "default": bool(entry.get("default")),
            "requires": list(entry.get("requires", [])),
        }
        if entry.get("min_h7"):
            item["min_h7"] = entry["min_h7"]
        if entry.get("h7"):
            item["h7"] = entry["h7"]
        if entry.get("notes"):
            item["notes"] = entry["notes"]
        if name in installed:
            local = installed[name]
            item["installed"] = local.get("version", "?") if local else "?"
            item["edited"] = bool(local) and home.edited(name)
            item["source"] = local.get("source", "") if local else ""
            item["pinned"] = bool(local.get("pinned")) if local else False
            item["update"] = item["source"] == FROM_REGISTRY and not registry.unchanged(name, home)
        lines.append(json.dumps(item, sort_keys=True))
    return lines


def info(name: str, registry: Registry, home: Home, h7_version: str | None = None) -> list[str]:
    entry = registry.plugins().get(name)
    local = home.lock["plugins"].get(name)
    if entry is None and local is None:
        raise Failure(f"no plugin {name} in the registry")
    lines = [name]
    if entry:
        lines += [
            f"  version:     {entry['version']}",
            f"  description: {entry.get('description', '')}",
            f"  author:      {entry.get('author', '')}",
            f"  requires:    {', '.join(entry.get('requires', [])) or '-'}",
            f"  min h7:      {entry.get('min_h7', '-')}",
            *([f"  for:         {built_for(entry)} (H7 {entry['h7']})"] if entry.get("h7") else []),
            *([f"  starts:      no, not on this H7 {h7_version}: {why}"] if (why := refusal(entry, h7_version)) else []),
            f"  default:     {'yes: H7 ships it' if entry.get('default') else 'no'}",
            f"  files:       {', '.join(entry['files'])}",
            f"  hash:        {entry['hash'] or '- (known once downloaded)'}",
        ]
    if local:
        state = " (edited)" if home.dir(name).is_dir() and home.edited(name) else ""
        lines.append(f"  installed:   {local.get('version')} from {local.get('source')}{state}")
    elif name in home.lock["removed"]:
        lines.append("  installed:   no (a removed default)")
    else:
        lines.append("  installed:   no")
    return lines
