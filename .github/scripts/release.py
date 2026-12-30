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
        Rewrite `[workspace.package] version` in the root Cargo.toml, and the
        version in clients/tui/package.json and clients/tui/package-lock.json. (The TUI's
        build reads Cargo.toml; the package files are kept equal to it.)
        The desktop app's too: its package files, and its Cargo.toml and
        Cargo.lock in clients/desktop/src-tauri, a workspace of its own
        that `cargo update --workspace` at the root does not reach.
        And the version on the README's release badge, for a stable V.
    release.py changelog V DATE PRS_JSON [--last-tag TAG]
        Prepend a `## [V] - DATE` section to CHANGELOG.md. Text under
        `## [Unreleased]` moves into the new section. With TAG, the PRs
        merged since TAG are added to it, sorted into sections by label
        (see "The changelog from pull requests" below): PRS_JSON is the
        output of `gh pr list --json number,title,mergeCommit,labels,body`,
        and a PR is listed when its merge commit is in HEAD and not in TAG.
        Without TAG (the first release) no PRs are listed: the history
        before it includes iteration 01's, and the hand-written notes
        cover it.
    release.py notes PRS_JSON [--since TAG] [--until REF]
        Print the changelog sections of the PRs merged after TAG up to REF
        (default HEAD), as `changelog` would add them, without touching
        CHANGELOG.md. For release notes and checks.
    release.py section V
        Print the body of the `## [V]` section of CHANGELOG.md.
    release.py rolling-assets DIR --version V --channel C --commit SHA
        Turn the archives build.yml made in DIR into a release's assets:
        their <archive>.sha256 files become one SHA256SUMS (each checked),
        and manifest.json lists version, channel, commit, date and, per
        target, the archive's name, SHA-256 and size (`assets`; the
        server-only h7-server-<version>-<target> archives in `server`). For the nightly and
        preview releases (nightly.yml, preview.yml).

The changelog from pull requests (git-cliff style, from labels):
    type:feature -> Added      type:change -> Changed    type:fix -> Fixed
    type:removal -> Removed    type:security -> Security
    type:docs, type:ci, type:chore, type:test, type:release: left out
    no type: label -> Changed (as before labels existed)
    changelog:skip leaves any PR out; breaking puts "**Breaking:**" first.
The entry is the bullets of the PR body's `## Changelog` section, else its
title, followed by (#N). A `## Changelog` section that says only "none"
(or "-") leaves the PR out too.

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
import datetime
import hashlib
import importlib.util
import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CARGO_TOML = ROOT / "Cargo.toml"
CHANGELOG = ROOT / "CHANGELOG.md"
TUI_PACKAGE = ROOT / "clients" / "tui" / "package.json"
TUI_LOCK = ROOT / "clients" / "tui" / "package-lock.json"
DESKTOP = ROOT / "clients" / "desktop"
RELEASE_BADGE = ROOT / "docs" / "assets" / "readme" / "badge-release.svg"


def _load_coauthor_check():
    """The co-author check (.github/scripts/coauthor_check.py), whose
    trailer and Markdown code rules the changelog shares."""
    spec = importlib.util.spec_from_file_location("coauthor_check", Path(__file__).resolve().with_name("coauthor_check.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


coauthor_check = _load_coauthor_check()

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
    set_npm_version(TUI_PACKAGE, version, ["version"])
    set_npm_version(TUI_LOCK, version, ["version"], ["packages", "", "version"])
    set_desktop_version(version)
    set_badge_version(version)
    bump_default_plugins()


def set_badge_version(version: str) -> None:
    """The version on the README's release badge. Its characters are pixel
    glyphs defined once in the SVG (`#c<code>`); the version is a row of
    <use>, 7px apart, centred in the box that starts at data-x and holds
    data-box characters. A prerelease keeps the last stable version; a
    branch from before the badge (a hotfix) has none."""
    if parse(version)[3] or not RELEASE_BADGE.exists():
        return
    label = f"v{version}"

    def stamp(m: re.Match) -> str:
        box = int(m["box"])
        if len(label) > box:
            fail(f"{label} is wider than the version box in {RELEASE_BADGE.relative_to(ROOT)}")
        x = int(m["x"]) + (box - len(label)) * 7 // 2
        return m["head"] + "".join(f'<use href="#c{ord(c)}" x="{x + i * 7}"/>' for i, c in enumerate(label)) + "</g>"

    text = RELEASE_BADGE.read_text(encoding="utf-8")
    new, count = re.subn(r'(?P<head><g class="ver" data-x="(?P<x>\d+)" data-box="(?P<box>\d+)"[^>]*>).*?</g>', stamp, text)
    if count != 1:
        fail(f"no version box in {RELEASE_BADGE.relative_to(ROOT)}")
    RELEASE_BADGE.write_text(new, encoding="utf-8", newline="\n")


def set_desktop_version(version: str) -> None:
    """The desktop app's package files, Cargo.toml and Cargo.lock. A branch
    from before the app (a hotfix) has none of them."""
    set_npm_version(DESKTOP / "package.json", version, ["version"])
    set_npm_version(DESKTOP / "package-lock.json", version, ["version"], ["packages", "", "version"])
    manifest = DESKTOP / "src-tauri" / "Cargo.toml"
    if manifest.exists():
        set_toml_versions(manifest, "[package]", ["h7-desktop"], version)
    lock = DESKTOP / "src-tauri" / "Cargo.lock"
    if lock.exists():
        set_toml_versions(lock, "[[package]]", path_crates(lock), version)


def path_crates(lock: Path) -> list[str]:
    """The crates in a lock file that have no `source`: H7's own, which carry
    its version."""
    packages = lock.read_text(encoding="utf-8").split("[[package]]")[1:]
    return [re.search(r'^name = "(.+)"$', p, re.M)[1] for p in packages if not re.search(r"^source = ", p, re.M)]


def set_toml_versions(path: Path, header: str, names, version: str) -> None:
    """Sets `version` in each `header` table of a Cargo file whose `name` is
    one of `names`, as text, so nothing else in the file changes. Each name
    must be there once, and in a lock file must be a path crate (no
    `source`): a registry crate of the same name is not ours."""
    lines = path.read_text(encoding="utf-8").splitlines(keepends=True)
    starts = [i for i, line in enumerate(lines) if line.startswith("[")] + [len(lines)]
    done = []
    for start, end in zip(starts, starts[1:]):
        if lines[start].strip() != header:
            continue
        keys = {}
        for index in range(start + 1, end):
            match = re.match(r'(name|version|source)\s*=\s*"([^"]*)"', lines[index])
            if match:
                keys[match.group(1)] = (index, match.group(2))
        if "name" not in keys or keys["name"][1] not in names or "source" in keys or "version" not in keys:
            continue
        index = keys["version"][0]
        lines[index] = re.sub(r'"[^"]*"', f'"{version}"', lines[index], count=1)
        done.append(keys["name"][1])
    if sorted(done) != sorted(names):
        fail(f"could not set the version of {', '.join(names)} in {path.relative_to(ROOT)}")
    path.write_text("".join(lines), encoding="utf-8")


def bump_default_plugins() -> None:
    """Default plugins carry H7's own version (registry.py check fails a
    release otherwise): bump them."""
    registry = ROOT / "devtools" / "scripts" / "registry.py"
    if not registry.exists():
        return
    done = subprocess.run([sys.executable, str(registry), "bump"], cwd=ROOT, capture_output=True, text=True)
    if done.returncode != 0:
        fail(f"registry.py bump failed: {(done.stderr or done.stdout).strip()}")


def set_npm_version(path: Path, version: str, *keys: list[str]) -> None:
    """Sets the version at each key path of a JSON file, keeping its layout.

    Only the root's own `"version"` lines change: the file is edited as text
    (so npm's formatting stays), then parsed to check every key path.
    """
    if not path.exists():
        return
    text = path.read_text(encoding="utf-8")
    data = json.loads(text)
    root_name = data.get("name")
    # In package.json the root version is the first one; in the lock file
    # the first two (the lock's own and packages[""]'s) are the root's.
    out, done = [], 0
    for line in text.splitlines(keepends=True):
        if done < len(keys) and re.match(r'^\s*"version":\s*"[^"]*"', line):
            line = re.sub(r'("version":\s*)"[^"]*"', rf'\g<1>"{version}"', line, count=1)
            done += 1
        out.append(line)
    new = "".join(out)
    data = json.loads(new)
    for key in keys:
        node = data
        for part in key:
            node = node[part]
        if node != version:
            fail(f"could not set the version in {path.relative_to(ROOT)}")
    if data.get("name") != root_name:
        fail(f"{path.relative_to(ROOT)} changed shape")
    path.write_text(new, encoding="utf-8")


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


#: Keep a Changelog's sections, in its order.
SECTIONS = ["Added", "Changed", "Deprecated", "Removed", "Fixed", "Security"]
SECTION_OF_LABEL = {
    "type:feature": "Added",
    "type:change": "Changed",
    "type:deprecation": "Deprecated",
    "type:removal": "Removed",
    "type:fix": "Fixed",
    "type:security": "Security",
}
LEFT_OUT_LABELS = {"type:docs", "type:ci", "type:chore", "type:test", "type:release", "changelog:skip"}


def label_names(pr: dict) -> set[str]:
    return {str(label.get("name") if isinstance(label, dict) else label) for label in pr.get("labels") or []}


def changelog_lines(body: str | None) -> list[str] | None:
    """The bullets of a PR body's `## Changelog` section: None when it has
    no such section (the title is used), [] when it says none."""
    if not body:
        return None
    # Comments first (an unclosed one hides the rest), then the lines from
    # a `## Changelog` heading to the next heading of level 1 or 2. Code
    # (fenced, indented or <pre>) is read as the co-author check reads it:
    # `shown` has each line, blank where it is code.
    text = re.sub(r"<!--.*?(?:-->|\Z)", "", body, flags=re.DOTALL).replace("\r\n", "\n")
    shown = coauthor_check.visible(text).split("\n")
    # When a `## Changelog` section starts before the last trailer outside
    # code, what follows that trailer is a bot's: its own section does not
    # count. Earlier trailers are quoted text (a commit message pasted as
    # is). With no section before it, the trailer may be pasted too, so the
    # whole body is read.
    heading = re.compile(r"^\s{0,3}##\s+changelog\s*$", re.IGNORECASE)
    ends = [i for i, seen in enumerate(shown) if coauthor_check.is_trailer(seen)]
    end = len(shown)
    if ends and any(heading.match(seen) for seen in shown[: ends[-1]]):
        end = ends[-1]
    section: list[tuple[str, str]] | None = None
    for line, seen in zip(text.split("\n")[:end], shown[:end]):
        if re.match(r"^\s{0,3}#{1,2}(?:\s|$)", seen):
            if section is not None:
                break
            if heading.match(seen):
                section = []
            continue
        if section is not None:
            section.append((line, seen))
    if section is None:
        return None
    bullets: list[str] = []
    for line, seen in section:
        line = line.rstrip()
        if coauthor_check.is_trailer(seen):
            # A quoted trailer, outside code, is no bullet.
            continue
        m = re.match(r"^\s*[-*+]\s+(.*)$", line)
        if m:
            bullets.append(m.group(1).strip())
        elif line.strip() and bullets:
            # A wrapped bullet goes on.
            bullets[-1] += " " + line.strip()
        elif line.strip():
            bullets.append(line.strip())
    if [b.lower().rstrip(".") for b in bullets] in (["none"], ["-"], ["n/a"]):
        return []
    return [b for b in bullets if b] or None


def group_entries(prs: list[dict]) -> dict[str, list[str]]:
    """Changelog lines by section (``SECTIONS``) for these PRs."""
    grouped: dict[str, list[str]] = {}
    for pr in sorted(prs, key=lambda p: p["number"]):
        title = str(pr.get("title") or "").strip()
        if is_release_plumbing(title):
            continue
        labels = label_names(pr)
        if labels & LEFT_OUT_LABELS and not labels & set(SECTION_OF_LABEL):
            continue
        if "changelog:skip" in labels:
            continue
        section = next((SECTION_OF_LABEL[l] for l in sorted(labels) if l in SECTION_OF_LABEL), "Changed")
        lines = changelog_lines(pr.get("body"))
        if lines == []:
            continue
        prefix = "**Breaking:** " if "breaking" in labels else ""
        for line in lines or [title]:
            grouped.setdefault(section, []).append(f"- {prefix}{line} (#{pr['number']})")
    return grouped


def merged_prs(prs_json: Path, since: str | None, until: str = "HEAD") -> list[dict]:
    """The PRs of PRS_JSON whose merge commit is in ``until`` and not in
    ``since``."""
    prs = json.loads(prs_json.read_text(encoding="utf-8"))
    taken = []
    for pr in prs:
        commit = (pr.get("mergeCommit") or {}).get("oid")
        if not commit or not git_is_ancestor(commit, until):
            continue
        if since and git_is_ancestor(commit, since):
            continue
        taken.append(pr)
    return taken


def pr_entries(prs_json: Path, last_tag: str | None) -> dict[str, list[str]]:
    return group_entries(merged_prs(prs_json, last_tag))


def render_sections(grouped: dict[str, list[str]]) -> str:
    return "\n\n".join(f"### {s}\n\n" + "\n".join(grouped[s]) for s in SECTIONS if grouped.get(s))


def merge_sections(body: str, grouped: dict[str, list[str]]) -> str:
    """Adds each section's lines to the hand-written ``body``: after its
    own `### Section` list when it has one, else as a new section in Keep a
    Changelog's order."""
    for section in SECTIONS:
        lines = grouped.get(section)
        if not lines:
            continue
        bullets = "\n".join(lines)
        found = re.search(rf"^### {section}[^\n]*(?:\n|\Z)", body, re.MULTILINE)
        if found:
            after = body[found.end() :]
            nxt = re.search(r"^### ", after, re.MULTILINE)
            cut = found.end() + (nxt.start() if nxt else len(after))
            body = body[:cut].rstrip() + "\n" + bullets + "\n\n" + body[cut:].lstrip()
            continue
        # Before the first later section, else at the end.
        later = [m for m in re.finditer(r"^### (\w+)", body, re.MULTILINE)
                 if m.group(1) in SECTIONS and SECTIONS.index(m.group(1)) > SECTIONS.index(section)]
        block = f"### {section}\n\n{bullets}\n\n"
        if later:
            body = body[: later[0].start()] + block + body[later[0].start() :]
        else:
            body = (body.rstrip() + "\n\n" if body.strip() else "") + block
    return body.strip()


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
    grouped = pr_entries(prs_json, last_tag) if last_tag else {}
    if grouped:
        body = merge_sections(body, grouped)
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


ARCHIVE = re.compile(r"^h7-(?P<server>server-)?(?P<version>.+)-(?P<target>[a-z0-9_]+-(?:pc|apple|unknown)-[a-z0-9_]+(?:-[a-z0-9_]+)?)\.(?:zip|tar\.gz)$")


def rolling_assets(folder: Path, version: str, channel: str, commit: str, now: datetime.datetime | None = None) -> dict:
    """Writes ``SHA256SUMS`` and ``manifest.json`` in ``folder``; returns the
    manifest. Every archive must be of ``version`` and match its
    ``.sha256`` file, which is then removed."""
    if not SEMVER.match(version):
        fail(f"{version!r} is not a semantic version")
    archives = sorted(p for p in folder.iterdir() if ARCHIVE.match(p.name))
    if not archives:
        fail(f"{folder} holds no h7-<version>-<target> archive")
    lines, assets, server = [], {}, {}
    for archive in archives:
        m = ARCHIVE.match(archive.name)
        assert m
        if m.group("version") != version:
            fail(f"{archive.name} is not of version {version}")
        kind = server if m.group("server") else assets
        if m.group("target") in kind:
            fail(f"two archives for {m.group('target')}: {kind[m.group('target')]['name']} and {archive.name}")
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        listed = folder / (archive.name + ".sha256")
        if not listed.exists():
            fail(f"{archive.name} has no {listed.name} from its build")
        said = listed.read_text(encoding="utf-8").split()
        if not said or said[0].lower() != digest:
            fail(f"{archive.name} does not match {listed.name}")
        listed.unlink()
        lines.append(f"{digest}  {archive.name}\n")
        kind[m.group("target")] = {"name": archive.name, "sha256": digest, "size": archive.stat().st_size}
    left = sorted(p.name for p in folder.glob("*.sha256"))
    if left:
        fail(f"{', '.join(left)} belong to no archive")
    (folder / "SHA256SUMS").write_text("".join(lines), encoding="utf-8", newline="\n")
    when = (now or datetime.datetime.now(datetime.timezone.utc)).strftime("%Y-%m-%dT%H:%M:%SZ")
    manifest = {"version": version, "channel": channel, "commit": commit, "date": when, "assets": assets, "server": server}
    (folder / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\n")
    return manifest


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
    p_roll = sub.add_parser("rolling-assets")
    p_roll.add_argument("folder", type=Path)
    p_roll.add_argument("--version", required=True)
    p_roll.add_argument("--channel", required=True)
    p_roll.add_argument("--commit", required=True)
    p_notes = sub.add_parser("notes")
    p_notes.add_argument("prs_json", type=Path)
    p_notes.add_argument("--since")
    p_notes.add_argument("--until", default="HEAD")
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
    elif args.command == "rolling-assets":
        manifest = rolling_assets(args.folder, args.version, args.channel, args.commit)
        print(f"SHA256SUMS and manifest.json for {len(manifest['assets'])} archive(s) of {args.version}")
    elif args.command == "notes":
        for ref in [r for r in (args.since, args.until) if r]:
            if subprocess.run(["git", "rev-parse", "--verify", "--quiet", f"{ref}^{{commit}}"],
                              cwd=ROOT, capture_output=True).returncode != 0:
                fail(f"{ref} is no commit, tag or branch here")
        print(render_sections(group_entries(merged_prs(args.prs_json, args.since or None, args.until))))


if __name__ == "__main__":
    main()
