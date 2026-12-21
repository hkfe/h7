#!/usr/bin/env python3
"""Which CI jobs a change needs, and the `ci` gate. Standard library only.

    changes.py plan --event EVENT [--files FILE] [--labels FILE] [--ref REF]
                    [--diff FILE] [--platform-files FILE] [--base BRANCH]
        Print `key=value` lines for $GITHUB_OUTPUT: `true|false` for each
        job group (rust, tui, e2e, qa, snap, python, index, luau,
        actionlint, build, upload, coverage), `full`, `native` (a job of
        ci-platform.yml runs) and `macos` (its macOS leg runs), and
        `platforms`, the JSON matrix of ci-platform.yml's calls (one per
        runner, with its number of test shards). FILE holds the changed
        paths (or the labels), one per line; the diff is the pull
        request's (`git diff BASE HEAD`) and the platform files those that
        already branch on the platform (PLATFORM_FILES_GREP), read for the
        macOS rule. A
        Markdown table of the plan goes to $GITHUB_STEP_SUMMARY when that
        is set.
    changes.py platform-grep
        Print the `git grep -E` pattern of the files that branch on the
        platform (for --platform-files).
    changes.py gate NEEDS_JSON [--plan PLAN_JSON]
        NEEDS_JSON is `toJSON(needs)` of the gate job. Exits 1 when a job
        failed or was cancelled, or was skipped although the plan (the
        `changes` job's outputs) said it should run. A job skipped as
        irrelevant counts as passed. With --plan (ci-platform.yml's own
        gate, `toJSON(inputs)`), the plan is PLAN_JSON and the jobs are
        that workflow's (PLATFORM_JOB_KEYS).

Pull requests run only what their paths need. Pushes (staging, master),
the merge queue (merge_group), workflow_dispatch and schedule run
everything, and so does a pull request labelled `ci:full`. A pull request
builds the release archives only when a build input changed or it is
labelled `build` or `preview`; `preview` also uploads them.

On a pull request macOS runs only when the change can behave differently
there (MACOS_PATHS, a changed line matching PLATFORM_LINE, a file that
already branches on the platform), or with
`ci:full`; Linux and Windows always run. Every other event runs macOS.

The rules are below (GROUPS); CONTRIBUTING.md ("CI") has the same table
for people.
"""

import argparse
import json
import os
import re
import sys
from fnmatch import fnmatchcase

# `*` matches across `/`: "server/*" is everything under server/.
RUST_INPUTS = [
    "protocol/*",
    "server/*",
    "devtools/fake-claude/*",
    "devtools/h7-snap/*",
    "devtools/h7-qa/*",
    # Workspace tests run the fuzz targets on seeds and saved regressions.
    "devtools/h7-fuzz-targets/*",
    "devtools/fuzz/regressions/*",
    # h7-claude's reads test checks the parser against it.
    "devtools/drift/reads.toml",
    # h7-qa's scenarios and stored chats: its tests parse every one.
    "qa/scenarios/*",
    "qa/fixtures/*.jsonl",
    # Legacy (branches from before the move to layout C); check-deps L1
    # fails them. Remove after v0.3.1.
    "crates/*",
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "rust-toolchain",
    ".cargo/*",
    "clippy.toml",
    "rustfmt.toml",
    ".rustfmt.toml",
    ".config/nextest.toml",
]

GROUPS = {
    # Plugins are tested from Rust (h7-lua, h7-server's registry test), the
    # server reads tools/h7pkg (pkg.rs), and h7-protocol checks the TUI's
    # generated protocol.ts.
    "rust": RUST_INPUTS + ["plugin-registry/*", "tools/h7pkg/*", "clients/tui/src/protocol.ts", "qa/fixtures/*"],
    # The TUI, and the protocol it is generated from (ts-rs).
    # The snapshot corpus: the TUI's `.snap` writer must read and write it.
    "tui": ["clients/tui/*", "protocol/rust/*", "tui/*", "devtools/h7-snap/tests/corpus/*"],
    # The TUI against the real server: any server or TUI code. The server is
    # every crate (they are all its dependencies or fake-claude), and it
    # seeds the default plugins.
    "e2e": RUST_INPUTS + ["plugin-registry/*", "clients/tui/*", "tui/*"],
    # The snapshot scenes (clients/tui/snap): whatever can change a frame
    # (the TUI, the server and its plugins, fake-claude) or how frames are
    # compared and drawn (h7-snap, which RUST_INPUTS has).
    "snap": RUST_INPUTS + ["plugin-registry/*", "clients/tui/*"],
    # install.py, tools/ (h7up, h7pkg, the tests of .github/scripts) and what
    # those tests read.
    "python": [
        "install.py",
        "tools/*",
        "devtools/drift/*",
        # Drift checks the recorded lines against their fingerprint.
        "server/h7-claude/tests/fixtures/*.jsonl",
        "server/h7-claude/tests/fixtures/shape.json",
        ".github/scripts/*",
        "scripts/registry.py",
        ".github/workflows/dispatch-bot.yml",
        ".github/dispatch-app.json",
        # Shared fixtures (tools/test_contract_fixtures.py checks them).
        "qa/fixtures/*",
        # The snapshot comment's checks (snap-comment.yml runs them).
        "devtools/h7-snap/*.py",
        # The editor definitions and the reference made from them
        # (tools/test_gen_plugin_docs.py checks it is up to date).
        "server/h7-lua/types/*",
        "docs/plugins/api.md",
        # The docs generator (h7.dev/docs) and its tests.
        "devtools/docs/*",
        # `h7 dev` and its shims (tools/test_dev.py).
        "devtools/dev/*",
        "scripts/dev",
        "scripts/dev.cmd",
    ],
    # h7-qa's scenarios against the real server: any server code, h7-qa,
    # fake-claude, the scenarios, and the default plugins the server seeds.
    "qa": RUST_INPUTS + ["plugin-registry/*"],
    # registry.py checks schema-2 manifests with h7-manifest and reads the plugin API version.
    "index": [
        "plugin-registry/*", "scripts/registry.py", "tools/h7pkg/*",
        "server/h7-manifest/*", "server/h7-lua/src/api_version.rs",
    ],
    "luau": ["plugin-registry/*"],
    "actionlint": [".github/workflows/*", ".github/actions/*"],
    # Release archives (build.yml): what changes how they are built.
    "build": [
        "Cargo.lock",
        "build.rs",
        "*/build.rs",
        "scripts/build",
        "scripts/build.*",
        "scripts/pe-imports.py",
        ".cargo/*",
        "rust-toolchain.toml",
        "clients/tui/package.json",
        "clients/tui/package-lock.json",
        "clients/tui/scripts/*",
        ".github/workflows/build.yml",
        # Packed into the server-only archives.
        "packaging/systemd/h7-server.service",
        ".github/workflows/release.yml",
        ".github/workflows/tag-release.yml",
        ".github/workflows/prepare-release.yml",
        ".github/scripts/release.py",
    ],
}

# Paths that need no job: docs, the site, packaging and repo meta. Only the
# tests read this list (every tracked path either plans a job or is here),
# so a new top-level path is placed by a person, deliberately.
NO_JOB = [
    # Regressions plan jobs above. The rest of cargo-fuzz runs locally.
    "devtools/fuzz/*",
    "docs/*",
    "*.md",
    "site/*",
    "vercel.json",
    "packaging/*",
    # Read by Anthropic's OSS Scanner, which builds it; no CI job runs it.
    ".oss-scanner/*",
    # The Homebrew formula: hkfe/h7 is its own tap, and brew reads it there.
    "HomebrewFormula/*",
    "LICENSE",
    ".gitignore",
    ".gitattributes",
    "scripts/check-site-links.sh",
    "scripts/site-build.sh",
    "scripts/pr-label.sh",
    ".github/pull_request_template.md",
    ".github/ISSUE_TEMPLATE/*",
    # Who reviews what (GitHub reads it; no job tests it).
    ".github/CODEOWNERS",
]

# A change to CI itself runs every test job on its pull request (not the
# release build, which has its own inputs above).
CI_ITSELF = [
    ".github/workflows/ci.yml",
    ".github/scripts/changes.py",
    ".github/scripts/affected.py",
    ".github/scripts/junit_report.py",
    ".github/scripts/bun-test.sh",
    ".github/scripts/ci_summary.py",
    "scripts/check-deps.py",
    "tools/test_changes.py",
    "tools/test_affected.py",
    "tools/test_junit_report.py",
    "tools/test_ci_summary.py",
    ".github/workflows/ci-platform.yml",
    ".github/scripts/shards.py",
    "tools/test_shards.py",
    # The shards' balance; refreshed with `ci_stats.py timings`.
    ".config/test-timings.json",
]

# A pull request runs the macOS legs (ci-platform.yml) only when it
# touches what can behave differently there: packaging and the
# installer, how H7 is built, and the code that starts or signals
# processes, holds terminals, pipes, sockets and locks. `*` matches
# across `/`, so "*process*" is any path with "process" in it.
MACOS_PATHS = GROUPS["build"] + [
    "packaging/*",
    "HomebrewFormula/*",
    "tools/h7up/*",
    "install.py",
    "Cargo.toml",
    "*/Cargo.toml",
    "rust-toolchain",
    ".github/workflows/upgrade.yml",
    # CI's own: how every runner, macOS too, builds and runs the tests.
    ".github/workflows/ci.yml",
    ".github/workflows/ci-platform.yml",
    ".github/scripts/shards.py",
    ".github/scripts/junit_report.py",
    ".github/scripts/ci_summary.py",
    ".config/nextest.toml",
    ".config/test-timings.json",
    # By name: processes, terminals, signals, pipes, IPC, locks.
    "*process*",
    "*/proc.rs",
    "*pty*",
    "*terminal*",
    "*signal*",
    "*spawn*",
    "*pipe*",
    "*ipc*",
    "*lock*.rs",
    "*clipboard*",
    # By what they hold (each starts, signals or waits on processes, or
    # binds sockets, pipes or files that the OS shapes).
    "protocol/rust/src/transport.rs",
    "server/h7-backend/src/tree.rs",
    "server/h7-core/src/home.rs",
    "server/h7-core/src/run.rs",
    "server/h7-acp/src/driver.rs",
    "server/h7-codex/src/driver.rs",
    "server/h7-claude/src/complete.rs",
    "server/h7-notify/*",
    "server/h7-server/src/main.rs",
    "server/h7-server/src/listener.rs",
    "server/h7-server/src/net.rs",
    "server/h7-server/src/net/*",
    "server/h7-server/src/crash.rs",
    "server/h7-server/src/kept.rs",
    "server/h7-server/src/job.rs",
    "server/h7-server/tests/children.rs",
    "server/h7-server/tests/crash.rs",
    "devtools/fake-claude/src/*",
    "clients/tui/src/connection/*",
    "clients/tui/src/dev_window.ts",
    "clients/tui/src/update.ts",
    "clients/tui/src/crash.ts",
]

# A changed (added or removed) line that branches on the platform, in any
# file but CI's own (which name platforms as data) and the docs.
PLATFORM_LINE = re.compile(
    r"cfg(_attr)?!?\s*\(.*\b(unix|windows|macos)\b"
    r"|target_os|target_family|target_vendor"
    r"|process\.platform|sys\.platform|platform\.system\(|\bos\.name\b|os\.platform\("
    r"|consts::(OS|FAMILY)\b"
    r"|std::os::\w+|libc::|windows_sys|signal::unix|SignalKind"
    r"|\bSIG(TERM|KILL|INT|HUP|CHLD|PIPE|QUIT|STOP|CONT)\b"
    # Starting processes.
    r"|Command::new|\.spawn\(|child_process|Bun\.spawn"
)

# Files that already branch on the platform somewhere: an edit inside
# their `#[cfg(unix)]` block changes no line PLATFORM_LINE sees, so any
# change to them runs macOS. The `changes` job lists them (git grep -E:
# POSIX ERE, no Python-only syntax; tools/test_changes.py runs git grep).
PLATFORM_FILES_GREP = (
    r"cfg(_attr)?!?\((.*[^a-z_])?(unix|windows|macos)\b|target_os|process\.platform"
    r"|sys\.platform|platform\.system\(|\bos\.name\b|consts::(OS|FAMILY)\b"
)

# The runners of ci-platform.yml and their number of test shards (the
# Rust test archive is split across that many jobs). Windows is the
# slowest; macOS also has the fewest runners (5 at a time).
# The reference runner draws the snapshot report and is the one whose snap
# job can fail `ci`.
PLATFORMS = [("windows-latest", 3), ("ubuntu-latest", 2), ("macos-latest", 2)]
SNAP_REFERENCE = "ubuntu-latest"

# Events that always run everything.
FULL_EVENTS = {"push", "merge_group", "workflow_dispatch", "schedule"}

# The pulls/N/files API lists at most 3000 files: more may be missing.
MAX_FILES = 3000

KEYS = ["rust", "tui", "e2e", "qa", "snap", "python", "index", "luau", "actionlint", "build", "upload", "coverage"]

# Printed besides KEYS: whether ci-platform.yml runs at all, and its macOS leg.
EXTRA_KEYS = ["native", "macos"]

# Gate: which plan key says each job must run. Jobs not listed here
# (changes, report) must always succeed or be skipped. `platform` calls
# ci-platform.yml once per runner, which gates its own jobs
# (PLATFORM_JOB_KEYS).
JOB_KEYS = {
    "platform": "native",
    "tui": "tui",
    "python": "python",
    "index": "index",
    "luau": "luau",
    "actionlint": "actionlint",
    "build": "build",
    "coverage": "coverage",
}

# ci-platform.yml's jobs and the input that says each must run (its `done`
# job runs the gate with --plan).
PLATFORM_JOB_KEYS = {
    "build": "native",
    "test": "rust",
    "testkit": "testkit",
    "e2e": "e2e",
    "qa": "qa",
    "snap": "snap",
}


def matches(path, patterns):
    return any(fnmatchcase(path, p) for p in patterns)


def changed_lines(diff):
    """(path, line) for every added or removed line of a unified diff.
    File headers (`--- a/x`, `+++ b/x`) are read only between `diff --git`
    and the first hunk, so a removed `-- comment` line is a line."""
    path = None
    in_header = False
    for line in diff.splitlines():
        if line.startswith("diff --git "):
            path = None
            in_header = True
        elif in_header and (line.startswith("+++ ") or line.startswith("--- ")):
            name = line[4:].strip()
            if name != "/dev/null":
                path = name[2:] if name[:2] in ("a/", "b/") else name
        elif line.startswith("@@"):
            in_header = False
        elif path and not in_header and line[:1] in ("+", "-"):
            yield path, line[1:]


def needs_macos(event, files, labels, diff, platform_files=(), base=""):
    """Whether the macOS legs run (see MACOS_PATHS, PLATFORM_LINE and
    PLATFORM_FILES_GREP; `platform_files` are the files that grep found,
    None when it failed). Pull requests into master (hotfixes) always do."""
    if event != "pull_request" or "ci:full" in labels or len(files) >= MAX_FILES:
        return True
    if base == "master":
        return True
    if any(matches(f, MACOS_PATHS) for f in files):
        return True
    if platform_files is None:
        # The grep failed: run it rather than guess.
        return True
    platform_files = set(platform_files)
    if any(f in platform_files and not matches(f, CI_ITSELF) and not matches(f, NO_JOB) for f in files):
        return True
    if diff is None:
        # No diff to read: run it rather than guess.
        return True
    for path, line in changed_lines(diff):
        if matches(path, CI_ITSELF) or matches(path, NO_JOB):
            continue
        if PLATFORM_LINE.search(line):
            return True
    return False


def platforms(result):
    """The matrix of ci-platform.yml's calls: {"include": [{os, shards}]}."""
    include = []
    for os_name, count in PLATFORMS:
        if os_name.startswith("macos") and not result["macos"]:
            continue
        include.append({
            "os": os_name,
            "shards": count,
            "shard_list": json.dumps(list(range(1, count + 1)), separators=(",", ":")),
            "snap_reference": os_name == SNAP_REFERENCE,
        })
    return {"include": include}


def plan(event, files, labels, ref="", diff=None, platform_files=(), base=""):
    """The plan: {key: bool} for KEYS, EXTRA_KEYS and `full`. `diff` is
    the pull request's unified diff (None when it could not be read)."""
    labels = set(labels)
    full = event in FULL_EVENTS or "ci:full" in labels or len(files) >= MAX_FILES
    result = {}
    for key in ["rust", "tui", "e2e", "qa", "snap", "python", "index", "luau", "actionlint"]:
        result[key] = full or any(matches(f, CI_ITSELF) or matches(f, GROUPS[key]) for f in files)
    # A staging push builds only when a build input changed: the pull request
    # already ran the tests, the nightly builds staging anyway, and four
    # release builds per merge starved the pull requests' runners.
    staging_push = event == "push" and ref == "refs/heads/staging"
    result["build"] = (full and not staging_push) or bool(labels & {"build", "preview"}) or any(matches(f, GROUPS["build"]) for f in files)
    # Archives are uploaded except on pull requests, where `preview` asks
    # for them (h7 update --pr N fetches them).
    result["upload"] = result["build"] and (event != "pull_request" or "preview" in labels)
    result["coverage"] = event == "push" and ref == "refs/heads/staging"
    result["full"] = full
    result["native"] = any(result[k] for k in ("rust", "e2e", "qa", "snap"))
    result["macos"] = needs_macos(event, files, labels, diff, platform_files, base)
    return result


def summary(result, event, files):
    lines = [
        "### CI plan",
        "",
        f"Event `{event}`, {len(files)} changed file(s)" + (", **full run**" if result["full"] else "") + ".",
        "",
        "| Job | Runs |",
        "| --- | --- |",
    ]
    for key in KEYS:
        lines.append(f"| {key} | {'yes' if result[key] else 'no'} |")
    if result["native"]:
        legs = ", ".join(f"{p['os']} ({p['shards']} test shards)" for p in platforms(result)["include"])
        lines += ["", f"Platforms: {legs}." + ("" if result["macos"] else " macOS is skipped: nothing in the change is platform-specific (add `ci:full` to run it).")]
    return "\n".join(lines) + "\n"


def gate(needs, plan_inputs=None):
    """Problems with the jobs in `needs` (toJSON(needs)); empty when it
    passes. With `plan_inputs` (ci-platform.yml's inputs) the plan is that
    and the jobs are PLATFORM_JOB_KEYS; otherwise the plan is the
    `changes` job's outputs."""
    problems = []
    if plan_inputs is None:
        job_keys = JOB_KEYS
        changes = needs.get("changes")
        if changes is None or changes.get("result") != "success":
            result = changes.get("result") if changes else "missing"
            return [f"changes: {result} (the plan is unknown)"]
        outputs = changes.get("outputs") or {}
    else:
        job_keys = PLATFORM_JOB_KEYS
        outputs = plan_inputs
        # Every job of the workflow is in `needs`: one left out is never gated.
        for job in sorted(set(job_keys) - set(needs)):
            problems.append(f"{job}: not in the gate's needs")
    for job, info in sorted(needs.items()):
        result = info.get("result")
        if result in ("failure", "cancelled"):
            problems.append(f"{job}: {result}")
        elif result == "skipped":
            key = job_keys.get(job)
            # Inputs are booleans; job outputs are strings.
            if key and outputs.get(key) in (True, "true"):
                problems.append(f"{job}: skipped, but the plan says it should run")
        elif result != "success":
            problems.append(f"{job}: {result}")
    return problems


def read_lines(path):
    if not path:
        return []
    with open(path, encoding="utf-8") as f:
        return [line.strip() for line in f if line.strip()]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("plan")
    p.add_argument("--event", required=True)
    p.add_argument("--files")
    p.add_argument("--labels")
    p.add_argument("--ref", default="")
    p.add_argument("--diff")
    p.add_argument("--platform-files")
    p.add_argument("--base", default="", help="the pull request's base branch")
    sub.add_parser("platform-grep", help="print PLATFORM_FILES_GREP, for git grep -E")
    g = sub.add_parser("gate")
    g.add_argument("needs")
    g.add_argument("--plan")
    args = parser.parse_args(argv)

    if args.command == "plan":
        files = read_lines(args.files)
        diff = None
        if args.diff and os.path.exists(args.diff):
            with open(args.diff, encoding="utf-8", errors="replace") as f:
                diff = f.read()
        platform_files = ()
        if args.platform_files:
            # Missing: the grep failed (macOS runs).
            platform_files = read_lines(args.platform_files) if os.path.exists(args.platform_files) else None
        result = plan(args.event, files, read_lines(args.labels), args.ref, diff, platform_files, args.base)
        for key in KEYS + EXTRA_KEYS + ["full"]:
            print(f"{key}={'true' if result[key] else 'false'}")
        print(f"platforms={json.dumps(platforms(result), separators=(',', ':'))}")
        step_summary = os.environ.get("GITHUB_STEP_SUMMARY")
        if step_summary:
            with open(step_summary, "a", encoding="utf-8") as f:
                f.write(summary(result, args.event, files))
        return 0

    if args.command == "platform-grep":
        print(PLATFORM_FILES_GREP)
        return 0

    needs = json.loads(args.needs)
    for job, info in sorted(needs.items()):
        print(f"{job}: {info.get('result')}")
    problems = gate(needs, json.loads(args.plan) if args.plan else None)
    if problems:
        for problem in problems:
            print(f"::error title=ci gate::{problem}")
        return 1
    print("ci: every job that had to run passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
