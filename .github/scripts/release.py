#!/usr/bin/env python3
"""Release helpers for the GitHub workflows. Standard library only.

    release.py current
        Print the workspace version from the root Cargo.toml.
    release.py next BUMP [--version V] [--allow-current]
        Print the next version: BUMP (patch, minor or major) applied to the
        current version, or V when given. V must be newer than the current
        version, or equal to it with --allow-current (first release of a
        version that was never tagged).
    release.py set-version V
        Rewrite `[workspace.package] version` in the root Cargo.toml.
    release.py changelog V DATE PRS_JSON [--last-tag TAG]
        Prepend a `## [V] - DATE` section to CHANGELOG.md. PRS_JSON is the
        output of `gh pr list --json number,title,mergeCommit`; a PR is listed
        when its merge commit is in HEAD and not in TAG. Text under
        `## [Unreleased]` moves into the new section.
    release.py section V
        Print the body of the `## [V]` section of CHANGELOG.md.

Version rules (Semantic Versioning, https://semver.org):
    patch  X.Y.Z -> X.Y.(Z+1)
    minor  X.Y.Z -> X.(Y+1).0
    major  X.Y.Z -> (X+1).0.0
A pre-release suffix (e.g. -rc.1) is dropped by every bump; pass --version to
cut a pre-release. Before 1.0.0 breaking changes bump minor, not major:
`major` from 0.x is the deliberate move to 1.0.0.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CARGO_TOML = ROOT / "Cargo.toml"
CHANGELOG = ROOT / "CHANGELOG.md"

_IDENT = r"(?:0|[1-9]\d*|\d*[a-zA-Z-][0-9a-zA-Z-]*)"
SEMVER = re.compile(
    rf"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-({_IDENT}(?:\.{_IDENT})*))?$"
)

CHANGELOG_HEADER = """# Changelog

All notable changes to H7 are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]
"""


def fail(message: str) -> None:
    print(f"error: {message}", file=sys.stderr)
    sys.exit(1)


def parse(version: str) -> tuple[int, int, int, list[str]]:
    match = SEMVER.match(version)
    if not match:
        fail(f"not a semantic version (X.Y.Z or X.Y.Z-pre): {version!r}")
    major, minor, patch, pre = match.groups()
    return int(major), int(minor), int(patch), pre.split(".") if pre else []


def precedence(version: str) -> tuple:
    """A sort key that follows semver precedence (build metadata unsupported)."""
    major, minor, patch, pre = parse(version)
    if not pre:
        return (major, minor, patch, 1, ())
    ids = tuple((0, int(p), "") if p.isdigit() else (1, 0, p) for p in pre)
    return (major, minor, patch, 0, ids)


# Cargo.toml


def workspace_version_line(lines: list[str]) -> int:
    table = None
    for index, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("["):
            table = stripped
        elif table == "[workspace.package]" and re.match(r"version\s*=", stripped):
            return index
    fail("no `version` under [workspace.package] in Cargo.toml")
    return -1


def current_version() -> str:
    lines = CARGO_TOML.read_text(encoding="utf-8").splitlines()
    line = lines[workspace_version_line(lines)]
    match = re.search(r'"([^"]+)"', line)
    if not match:
        fail(f"cannot read the version from: {line}")
    return match.group(1)


def set_version(version: str) -> None:
    parse(version)
    text = CARGO_TOML.read_text(encoding="utf-8")
    lines = text.splitlines(keepends=True)
    index = workspace_version_line(lines)
    lines[index] = re.sub(r'"[^"]*"', f'"{version}"', lines[index], count=1)
    CARGO_TOML.write_text("".join(lines), encoding="utf-8")


def next_version(bump: str, override: str | None, allow_current: bool) -> str:
    current = current_version()
    if override:
        override = override.strip().removeprefix("v")
        parse(override)
        if precedence(override) < precedence(current) or (
            override == current and not allow_current
        ):
            fail(f"version {override} is not newer than the current {current}")
        return override
    major, minor, patch, _ = parse(current)
    if bump == "major":
        return f"{major + 1}.0.0"
    if bump == "minor":
        return f"{major}.{minor + 1}.0"
    if bump == "patch":
        return f"{major}.{minor}.{patch + 1}"
    fail(f"unknown bump {bump!r}")
    return ""


# CHANGELOG.md


def git_is_ancestor(commit: str, of: str) -> bool:
    result = subprocess.run(
        ["git", "merge-base", "--is-ancestor", commit, of],
        cwd=ROOT,
        capture_output=True,
    )
    if result.returncode not in (0, 1):
        # Unknown commit (e.g. merged into a branch that was since deleted).
        return False
    return result.returncode == 0


def is_release_plumbing(title: str) -> bool:
    return bool(re.match(r"^(Release v\d|Back-merge v\d)", title))


def pr_entries(prs_json: Path, last_tag: str | None) -> list[str]:
    prs = json.loads(prs_json.read_text(encoding="utf-8"))
    entries = []
    for pr in sorted(prs, key=lambda p: p["number"]):
        commit = (pr.get("mergeCommit") or {}).get("oid")
        if not commit or is_release_plumbing(pr["title"]):
            continue
        if not git_is_ancestor(commit, "HEAD"):
            continue
        if last_tag and git_is_ancestor(commit, last_tag):
            continue
        entries.append(f"- {pr['title'].strip()} (#{pr['number']})")
    return entries


def split_changelog(text: str) -> tuple[str, str, str]:
    """(everything up to and including the Unreleased heading, its body, the rest)."""
    match = re.search(r"^## \[Unreleased\][^\n]*\n", text, re.MULTILINE)
    if not match:
        fail("CHANGELOG.md has no `## [Unreleased]` heading")
    rest = re.search(r"^## \[", text[match.end() :], re.MULTILINE)
    end = match.end() + rest.start() if rest else len(text)
    return text[: match.end()], text[match.end() : end], text[end:]


def write_changelog(version: str, date: str, prs_json: Path, last_tag: str | None) -> None:
    text = CHANGELOG.read_text(encoding="utf-8") if CHANGELOG.exists() else CHANGELOG_HEADER
    if re.search(rf"^## \[{re.escape(version)}\]", text, re.MULTILINE):
        fail(f"CHANGELOG.md already has a section for {version}")
    head, unreleased, rest = split_changelog(text)
    body = unreleased.strip()
    entries = pr_entries(prs_json, last_tag)
    if entries:
        bullets = "\n".join(entries)
        changed = re.search(r"^### Changed[^\n]*\n", body, re.MULTILINE)
        if changed:
            # Append to the hand-written Changed list, before the next subsection.
            after = body[changed.end() :]
            nxt = re.search(r"^### ", after, re.MULTILINE)
            cut = changed.end() + (nxt.start() if nxt else len(after))
            body = body[:cut].rstrip() + "\n" + bullets + "\n\n" + body[cut:].lstrip()
        else:
            body = (body + "\n\n" if body else "") + "### Changed\n\n" + bullets
    if not body.strip():
        body = "No user-facing changes."
    section = f"## [{version}] - {date}\n\n{body.strip()}\n\n"
    CHANGELOG.write_text(f"{head}\n{section}{rest}".rstrip() + "\n", encoding="utf-8")


def changelog_section(version: str) -> str:
    if not CHANGELOG.exists():
        return ""
    text = CHANGELOG.read_text(encoding="utf-8")
    match = re.search(rf"^## \[{re.escape(version)}\][^\n]*\n", text, re.MULTILINE)
    if not match:
        return ""
    rest = re.search(r"^## \[", text[match.end() :], re.MULTILINE)
    end = match.end() + rest.start() if rest else len(text)
    return text[match.end() : end].strip()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("current")
    p_next = sub.add_parser("next")
    p_next.add_argument("bump", choices=["patch", "minor", "major"])
    p_next.add_argument("--version")
    p_next.add_argument("--allow-current", action="store_true")
    p_set = sub.add_parser("set-version")
    p_set.add_argument("version")
    p_log = sub.add_parser("changelog")
    p_log.add_argument("version")
    p_log.add_argument("date")
    p_log.add_argument("prs_json", type=Path)
    p_log.add_argument("--last-tag")
    p_sec = sub.add_parser("section")
    p_sec.add_argument("version")
    args = parser.parse_args()

    if args.command == "current":
        print(current_version())
    elif args.command == "next":
        print(next_version(args.bump, args.version, args.allow_current))
    elif args.command == "set-version":
        set_version(args.version)
    elif args.command == "changelog":
        write_changelog(args.version, args.date, args.prs_json, args.last_tag or None)
    elif args.command == "section":
        print(changelog_section(args.version))


if __name__ == "__main__":
    main()
