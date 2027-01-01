#!/usr/bin/env python3
"""Scan every plugin version before it is signed (plugin API v3 spec 17.8).

    python devtools/registry/scan.py check [--summary FILE] DIR...
    python devtools/registry/scan.py run --plugins DIR --out FILE [--checks DIR] [--summary FILE]

Each plugin folder gets four checks:

- secrets: no file holds a key or token in a known format (a private key
  block, cloud and service API keys);
- obfuscation: no Luau file calls ``loadstring`` or holds a long encoded
  string (a run of 200 or more base64 or hex characters, or 32 or more
  escaped bytes in a row);
- analytics: no ``net`` host in plugin.toml is on ``analytics_hosts.txt``
  or under one of its domains (spec 17.6);
- plugin check: ``h7-server plugin check --strict`` passed (the plain
  check for a plugin marked incompatible, which is not meant to start).
  The scan does not run it: ``--checks`` is the pack job's folder, where
  a plugin whose check failed has ``<name>/check-failed.txt``. That job
  runs cargo and is not trusted, so its result can only fail a plugin,
  never pass one.

``check`` is plugins.yml's step: it prints each problem and exits 1 if
any plugin has one. ``run`` is plugins-publish.yml's: it scans each
``DIR/<name>/`` with a plugin.toml and writes::

    {"git": "passed", "notes": "failed: secrets: a GitHub token in src/init.luau:3"}

``sign_plugin.py publish --scan FILE`` holds each new version that failed,
with ``scan = "failed: <reason>"`` in the index, and records
``scan = "passed"`` on each one it publishes. A reason names the first
problem and how many more there are. It never quotes the secret.

Standard library only (Python 3.11+, for ``tomllib``).
"""

from __future__ import annotations

import argparse
import json
import re
import sys
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
HOSTS = HERE / "analytics_hosts.txt"
#: What the pack job writes for a plugin whose ``plugin check`` failed.
CHECK_FAILED = "check-failed.txt"
#: Files the obfuscation check reads.
CODE = (".luau", ".lua")
#: A longer reason is cut here, so the index stays readable.
REASON_MAX = 200

SECRETS = (
    ("a private key", re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----")),
    ("an AWS access key", re.compile(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b")),
    ("a GitHub token", re.compile(r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{50,})")),
    ("a GitLab token", re.compile(r"\bglpat-[A-Za-z0-9_-]{20,}")),
    ("a Slack token", re.compile(r"\bxox[abposr]-[A-Za-z0-9-]{10,}")),
    ("a Slack webhook", re.compile(r"hooks\.slack\.com/services/T[A-Za-z0-9]+/B[A-Za-z0-9]+/[A-Za-z0-9]+")),
    ("a Discord webhook", re.compile(r"discord(?:app)?\.com/api/webhooks/\d+/[A-Za-z0-9_-]{30,}")),
    ("an Anthropic key", re.compile(r"\bsk-ant-[A-Za-z0-9_-]{20,}")),
    ("an OpenAI key", re.compile(r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{20,}T3BlbkFJ[A-Za-z0-9_-]{20,}")),
    ("a Google API key", re.compile(r"\bAIza[0-9A-Za-z_-]{35}")),
    ("a Stripe key", re.compile(r"\b(?:sk|rk)_live_[0-9A-Za-z]{20,}")),
    ("an npm token", re.compile(r"\bnpm_[A-Za-z0-9]{36}\b")),
    ("a PyPI token", re.compile(r"\bpypi-AgEIcHlwaS5vcmc[A-Za-z0-9_-]{50,}")),
)
LOADSTRING = re.compile(r"\bloadstring\b")
#: Base64 and hex share these; a run needs a digit and a letter, so a
#: line of slashes or one long word is not a string.
ENCODED = re.compile(r"[A-Za-z0-9+/_-]{200,}={0,2}")
ESCAPED = re.compile(r"(?:\\x[0-9A-Fa-f]{2}|\\[0-9]{1,3}|\\u\{[0-9A-Fa-f]+\}){32,}")


class ScanError(Exception):
    """A folder that cannot be scanned at all."""


def analytics_hosts(path: Path = HOSTS) -> list[str]:
    """The domains on ``path``, lower case."""
    hosts = []
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.split("#", 1)[0].strip().lower()
        if line:
            hosts.append(line)
    return hosts


def _host(text: str) -> str:
    """A ``net`` host without scheme, port, path or trailing dot."""
    host = text.strip().lower()
    host = host.split("://", 1)[-1]
    host = host.split("/", 1)[0]
    if not host.startswith("["):
        host = host.rsplit(":", 1)[0]
    return host.rstrip(".")


def _under(host: str, domain: str) -> bool:
    return host == domain or host.endswith("." + domain)


def analytics_match(host: str, domains: list[str]) -> str | None:
    """The listed domain ``host`` reaches, or None. A wildcard host
    (``*.example.com``) reaches every name under it."""
    host = _host(host)
    if host.startswith("*."):
        base = host[2:]
        for domain in domains:
            if _under(domain, base) or _under(base, domain):
                return domain
        return None
    for domain in domains:
        if _under(host, domain):
            return domain
    return None


def net_hosts(manifest: dict) -> list[str]:
    """The ``hosts`` of plugin.toml's ``net`` service, in order."""
    services = manifest.get("services", {})
    if not isinstance(services, dict):
        return []
    hosts: list[str] = []
    for key, spec in services.items():
        if key.lower() == "net" and isinstance(spec, dict):
            value = spec.get("hosts", [])
            if isinstance(value, list):
                hosts += [h for h in value if isinstance(h, str)]
    return hosts


def _files(folder: Path) -> list[Path]:
    """Every regular file under ``folder``, sorted. Links are not followed:
    the packer refuses them anyway."""
    out = []
    for path in sorted(folder.rglob("*")):
        if path.is_symlink() or not path.is_file():
            continue
        if any((folder / p).is_symlink() for p in path.relative_to(folder).parents):
            continue
        out.append(path)
    return out


def _text(path: Path) -> str | None:
    """The file as text, or None when it is binary (a screenshot)."""
    data = path.read_bytes()
    if b"\0" in data:
        return None
    return data.decode("utf-8", errors="replace")


def _line(text: str, at: int) -> int:
    return text.count("\n", 0, at) + 1


def scan_text(rel: str, text: str) -> list[str]:
    """The secrets and obfuscation in one file's text."""
    problems = []
    for what, pattern in SECRETS:
        for m in pattern.finditer(text):
            problems.append(f"secrets: {what} in {rel}:{_line(text, m.start())}")
    if rel.endswith(CODE):
        for m in LOADSTRING.finditer(text):
            problems.append(f"obfuscation: loadstring in {rel}:{_line(text, m.start())}")
        for m in ENCODED.finditer(text):
            run = m.group(0)
            if any(c.isdigit() for c in run) and any(c.isalpha() for c in run):
                problems.append(f"obfuscation: a {len(run)}-character encoded string in {rel}:{_line(text, m.start())}")
        for m in ESCAPED.finditer(text):
            problems.append(f"obfuscation: a run of escaped bytes in {rel}:{_line(text, m.start())}")
    return problems


def scan(folder: Path, domains: list[str], checks: Path | None = None) -> list[str]:
    """Every problem in one plugin folder, in a stable order."""
    manifest_path = folder / "plugin.toml"
    try:
        manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, ValueError, UnicodeDecodeError) as e:
        raise ScanError(f"{manifest_path}: {e}") from None
    problems = []
    if checks is not None:
        failed = checks / folder.name / CHECK_FAILED
        if failed.is_file():
            lines = [ln.strip() for ln in failed.read_text(encoding="utf-8", errors="replace").splitlines()]
            first = next((ln for ln in lines if ln), "it failed")
            problems.append(f"plugin check: {first}")
    for path in _files(folder):
        text = _text(path)
        if text is not None:
            problems += scan_text(path.relative_to(folder).as_posix(), text)
    for host in net_hosts(manifest):
        domain = analytics_match(host, domains)
        if domain is not None:
            problems.append(f"analytics: net host {host} is {domain}, an analytics service")
    return problems


def reason(problems: list[str]) -> str:
    """The index's one line for a failed scan."""
    text = problems[0]
    if len(text) > REASON_MAX:
        text = text[: REASON_MAX - 3] + "..."
    if len(problems) > 1:
        text += f" (and {len(problems) - 1} more)"
    return text


def run(root: Path, domains: list[str], checks: Path | None = None) -> dict[str, tuple[str, list[str]]]:
    """{name: (result, problems)} for each ``root/<name>/`` with a plugin.toml."""
    out = {}
    for folder in sorted(p for p in root.iterdir() if p.is_dir()):
        if not (folder / "plugin.toml").is_file():
            continue
        problems = scan(folder, domains, checks)
        out[folder.name] = (f"failed: {reason(problems)}" if problems else "passed", problems)
    return out


def _report(results: dict[str, tuple[str, list[str]]]) -> str:
    lines = []
    for name, (result, problems) in results.items():
        if not problems:
            lines.append(f"- {name}: passed")
            continue
        lines.append(f"- {name}: failed")
        lines += [f"  - {p}" for p in problems]
    return "\n".join(lines or ["- no plugins"])


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="scan.py", description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("check", help="scan plugin folders; exit 1 on any problem")
    p.add_argument("--summary", type=Path)
    p.add_argument("dirs", nargs="+", type=Path)
    p = sub.add_parser("run", help="scan every plugin and write the results for sign_plugin.py")
    p.add_argument("--plugins", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--checks", type=Path)
    p.add_argument("--summary", type=Path)
    args = parser.parse_args(argv)
    try:
        domains = analytics_hosts()
        if args.command == "check":
            results = {}
            for folder in args.dirs:
                problems = scan(folder, domains)
                results[folder.name] = ("failed" if problems else "passed", problems)
        else:
            results = run(args.plugins, domains, args.checks)
            data = {name: result for name, (result, _) in results.items()}
            args.out.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8", newline="\n")
    except (ScanError, OSError) as e:
        print(f"scan: {e}", file=sys.stderr)
        return 1
    text = _report(results)
    print(text)
    if args.summary:
        with args.summary.open("a", encoding="utf-8") as f:
            f.write(f"### Plugin scan\n\n{text}\n")
    # At publish a failed plugin stops only its own build (sign_plugin.py
    # holds it), so only `check` fails the job.
    level = "error" if args.command == "check" else "warning"
    failed = [name for name, (_, problems) in results.items() if problems]
    for name in failed:
        for problem in results[name][1]:
            print(f"::{level} title=plugin scan::{name}: {problem}")
    return 1 if failed and args.command == "check" else 0


if __name__ == "__main__":
    sys.exit(main())
