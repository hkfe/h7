#!/usr/bin/env python3
"""The compat matrix (plugin API v3 spec 17.8): which H7 each registry
plugin version works with.

    python devtools/registry/compat.py run --h7 VERSION --bin PATH --plugins DIR --out FILE
        [--only NAME]... [--timeout SECONDS]
    python devtools/registry/compat.py merge --results DIR --out FILE
        [--previous FILE] [--date YYYY-MM-DD] [--summary FILE]

``run`` runs each ``DIR/<name>/``'s specs on one H7: ``--bin`` is that H7's
``h7-server`` and ``--h7`` its version. H7 0.6 and later run them with
``h7-server plugin test <dir>``, older ones with ``h7-server plugin-test
<dir>``. A plugin passes when the command exits 0 within ``--timeout``
seconds (120 by default). Each run gets a fresh, empty ``H7_HOME``. It
writes one results file::

    {"h7": "0.5.0", "results": {"git": {"version": "0.4.0", "result": "pass"}}}

where a result is ``pass``, ``fail`` or ``timeout``. ``--only`` limits the
run to the plugins it names.

``merge`` reads every results file in ``--results`` and writes
``compat.json``::

    {"format": 1, "checked": "2026-12-30", "h7": ["0.4.1", "0.5.0", "0.6.0-dev"],
     "plugins": {"git": {"0.4.0": {"0.5.0": "pass", "0.6.0-dev": "fail"}}}}

``h7`` is the H7 versions this run checked. A plugin's folder holds only
its latest version, so ``--previous`` (the last ``compat.json``) keeps the
results of the versions this run did not check, and of the H7 releases a
version was checked on before. A result on a pre-release H7 (a staging
build, ``0.6.0-dev``) is kept only until the next run: staging moves, its
version does not.

``build_index.py build --compat FILE`` turns it into each version's
``works_with``: the H7 versions its specs passed on.

Standard library only (Python 3.11+, for ``tomllib``).
"""

from __future__ import annotations

import datetime
import json
import os
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "packaging"))

from h7pkg import semver  # noqa: E402

FORMAT = 1
RESULTS = ("pass", "fail", "timeout")
#: The first H7 whose command is ``plugin test``; older ones have ``plugin-test``.
PLUGIN_TEST = semver.Version.parse("0.6.0-0")
TIMEOUT = 120


class CompatError(Exception):
    pass


def version(text) -> semver.Version:
    try:
        return semver.Version.parse(text)
    except (semver.SemverError, TypeError, AttributeError):
        raise CompatError(f"{text!r} is not an H7 version") from None


def test_command(h7: str, binary: str, folder: Path) -> list[str]:
    """The command that runs ``folder``'s specs on H7 ``h7``."""
    if version(h7) < PLUGIN_TEST:
        return [binary, "plugin-test", str(folder)]
    return [binary, "plugin", "test", str(folder)]


def plugins(root: Path, only: list[str] | None = None) -> dict[str, tuple[Path, str]]:
    """{name: (folder, version)} for each folder of ``root`` with a
    plugin.toml that names a version."""
    found = {}
    for folder in sorted(p for p in root.iterdir() if p.is_dir()):
        if only and folder.name not in only:
            continue
        path = folder / "plugin.toml"
        if not path.is_file():
            continue
        try:
            manifest = tomllib.loads(path.read_text(encoding="utf-8"))
        except (ValueError, UnicodeDecodeError):
            continue
        if isinstance(manifest.get("version"), str):
            found[folder.name] = (folder, manifest["version"])
    missing = sorted(set(only or ()) - set(found))
    if missing:
        raise CompatError(f"no plugin folder in {root} for {', '.join(missing)}")
    return found


def run_one(command: list[str], timeout: int) -> str:
    """``pass``, ``fail`` or ``timeout`` for one plugin's specs."""
    with tempfile.TemporaryDirectory() as home:
        env = {**os.environ, "H7_HOME": home}
        try:
            done = subprocess.run(command, env=env, timeout=timeout, stdin=subprocess.DEVNULL)
        except subprocess.TimeoutExpired:
            return "timeout"
        except OSError:
            return "fail"
    return "pass" if done.returncode == 0 else "fail"


def run(h7: str, binary: str, root: Path, only: list[str] | None = None, timeout: int = TIMEOUT, runner=run_one) -> dict:
    """The results file for one H7. ``runner`` runs one command."""
    version(h7)
    results = {}
    for name, (folder, plugin_version) in plugins(root, only).items():
        print(f"::group::{name} {plugin_version} on H7 {h7}", flush=True)
        result = runner(test_command(h7, binary, folder), timeout)
        print("::endgroup::", flush=True)
        print(f"{name} {plugin_version} on H7 {h7}: {result}", flush=True)
        results[name] = {"version": plugin_version, "result": result}
    return {"h7": h7, "results": results}


def read_results(data, where: str) -> tuple[str, dict[str, tuple[str, str]]]:
    """(h7, {name: (version, result)}) from one results file."""
    if not isinstance(data, dict) or not isinstance(data.get("results"), dict):
        raise CompatError(f"{where}: not a results file")
    h7 = data.get("h7")
    version(h7)
    found = {}
    for name, entry in data["results"].items():
        if not isinstance(entry, dict) or not isinstance(entry.get("version"), str):
            raise CompatError(f"{where}: {name} has no version")
        if entry.get("result") not in RESULTS:
            raise CompatError(f"{where}: {name} has result {entry.get('result')!r}, not one of {', '.join(RESULTS)}")
        found[name] = (entry["version"], entry["result"])
    return h7, found


def read_previous(data, where: str) -> dict:
    """The plugins table of the last compat.json."""
    if not isinstance(data, dict) or data.get("format") != FORMAT or not isinstance(data.get("plugins"), dict):
        raise CompatError(f"{where}: not a format {FORMAT} compat.json")
    return data["plugins"]


def merge(results: list[tuple[str, dict]], previous: dict | None = None, checked: str = "") -> dict:
    """compat.json from this run's ``results`` ((h7, {name: (version,
    result)}) per H7) over the ``previous`` plugins table."""
    table: dict[str, dict[str, dict[str, str]]] = {}
    for name, versions in (previous or {}).items():
        if not isinstance(versions, dict):
            continue
        for plugin_version, by_h7 in versions.items():
            if not isinstance(by_h7, dict):
                continue
            # A pre-release result is only good until the next run.
            kept = {
                h7: result
                for h7, result in by_h7.items()
                if result in RESULTS and not version(h7).pre
            }
            if kept:
                table.setdefault(name, {})[plugin_version] = kept
    checked_on = set()
    for h7, found in results:
        if h7 in checked_on:
            raise CompatError(f"two results files for H7 {h7}")
        checked_on.add(h7)
        for name, (plugin_version, result) in found.items():
            table.setdefault(name, {}).setdefault(plugin_version, {})[h7] = result
    return {
        "format": FORMAT,
        "checked": checked,
        "h7": sorted(checked_on, key=version),
        "plugins": {
            name: {v: dict(sorted(by_h7.items(), key=lambda kv: version(kv[0]))) for v, by_h7 in sorted(versions.items())}
            for name, versions in sorted(table.items())
        },
    }


def works_with(compat: dict) -> dict[str, dict[str, list[str]]]:
    """{name: {version: [H7 versions its specs passed on]}} from compat.json."""
    found = {}
    for name, versions in read_previous(compat, "compat.json").items():
        if not isinstance(versions, dict):
            continue
        for plugin_version, by_h7 in versions.items():
            if isinstance(by_h7, dict):
                passed = [h7 for h7, result in by_h7.items() if result == "pass"]
                found.setdefault(name, {})[plugin_version] = sorted(passed, key=version)
    return found


def summary(compat: dict) -> str:
    """A Markdown table of this run's H7 versions."""
    h7s = compat["h7"]
    lines = [
        "## Plugin compat",
        "",
        "| Plugin | Version | " + " | ".join(h7s) + " |",
        "|---|---|" + "---|" * len(h7s),
    ]
    for name, versions in compat["plugins"].items():
        for plugin_version, by_h7 in versions.items():
            if any(h7 in by_h7 for h7 in h7s):
                cells = [by_h7.get(h7, "") for h7 in h7s]
                lines.append(f"| {name} | {plugin_version} | " + " | ".join(cells) + " |")
    return "\n".join(lines) + "\n"


def render(data: dict) -> str:
    return json.dumps(data, indent=2, sort_keys=False, ensure_ascii=False) + "\n"


USAGE = """usage: python devtools/registry/compat.py run --h7 VERSION --bin PATH --plugins DIR --out FILE [--only NAME]... [--timeout SECONDS]
       python devtools/registry/compat.py merge --results DIR --out FILE [--previous FILE] [--date YYYY-MM-DD] [--summary FILE]"""


def options(argv: list[str], single: set[str], many: set[str] = frozenset()) -> dict | None:
    if len(argv) % 2:
        return None
    found: dict = {key: [] for key in many}
    for key, value in zip(argv[::2], argv[1::2]):
        if key in many:
            found[key].append(value)
        elif key in single and key not in found:
            found[key] = value
        else:
            return None
    return found


def read_json(path: Path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as e:
        raise CompatError(f"{path}: {e}") from None


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8", newline="\n")


def main(argv: list[str]) -> int:
    command, rest = (argv[0], argv[1:]) if argv else ("", [])
    try:
        if command == "run":
            opts = options(rest, {"--h7", "--bin", "--plugins", "--out", "--timeout"}, {"--only"})
            if opts is None or not {"--h7", "--bin", "--plugins", "--out"} <= set(opts):
                print(USAGE, file=sys.stderr)
                return 2
            timeout = int(opts.get("--timeout", TIMEOUT))
            data = run(opts["--h7"], opts["--bin"], Path(opts["--plugins"]), opts["--only"], timeout)
            write(Path(opts["--out"]), render(data))
            return 0
        if command == "merge":
            opts = options(rest, {"--results", "--out", "--previous", "--date", "--summary"})
            if opts is None or not {"--results", "--out"} <= set(opts):
                print(USAGE, file=sys.stderr)
                return 2
            results = [
                read_results(read_json(path), str(path))
                for path in sorted(Path(opts["--results"]).rglob("*.json"))
            ]
            previous = None
            if "--previous" in opts and Path(opts["--previous"]).is_file():
                path = Path(opts["--previous"])
                previous = read_previous(read_json(path), str(path))
            checked = opts.get("--date") or datetime.datetime.now(datetime.timezone.utc).date().isoformat()
            data = merge(results, previous, checked)
            write(Path(opts["--out"]), render(data))
            if "--summary" in opts:
                with open(opts["--summary"], "a", encoding="utf-8") as f:
                    f.write(summary(data))
            print(f"{opts['--out']}: {len(data['plugins'])} plugins on H7 {', '.join(data['h7']) or '(none)'}")
            return 0
    except (CompatError, ValueError) as e:
        print(f"compat: {e}", file=sys.stderr)
        return 1
    print(USAGE, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
