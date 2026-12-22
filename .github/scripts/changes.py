#!/usr/bin/env python3
"""Which CI jobs a change needs, and the `ci` gate. Standard library only.

    changes.py plan --event EVENT [--files FILE] [--labels FILE] [--ref REF]
        Print `key=true|false` lines for $GITHUB_OUTPUT: one per job group
        (rust, tui, e2e, qa, snap, python, index, luau, apis, actionlint,
        build, upload, coverage) and `full`. FILE holds the changed paths (or the labels),
        one per line. A Markdown table of the plan goes to $GITHUB_STEP_SUMMARY
        when that is set.
    changes.py gate NEEDS_JSON
        NEEDS_JSON is `toJSON(needs)` of the gate job. Exits 1 when a job
        failed or was cancelled, or was skipped although the plan (the
        `changes` job's outputs) said it should run. A job skipped as
        irrelevant counts as passed.

Pull requests run only what their paths need. Pushes (staging, master),
the merge queue (merge_group), workflow_dispatch and schedule run
everything, and so does a pull request labelled `ci:full`. A pull request
builds the release archives only when a build input changed or it is
labelled `build` or `preview`; `preview` also uploads them.

The rules are below (GROUPS); CONTRIBUTING.md ("CI") has the same table
for people.
"""

import argparse
import json
import os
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
    # server reads tools/h7pkg (pkg.rs) and embeds tools/plugin-toolchain*
    # (toolchain.rs) and its tests read .gitattributes, and h7-protocol
    # checks the TUI's generated protocol.ts.
    # apis/: h7-api's method-set test reads it (design spec 12.4).
    "rust": RUST_INPUTS
    + [
        "plugin-registry/*",
        "tools/h7pkg/*",
        "tools/plugin-toolchain*",
        ".gitattributes",
        "clients/tui/src/protocol.ts",
        "qa/fixtures/*",
        "apis/*",
    ],
    # The TUI, and the protocol it is generated from (ts-rs).
    # The snapshot corpus: the TUI's `.snap` writer must read and write it.
    # apis/ui: the generated components.ts (design spec 12.4).
    "tui": ["clients/tui/*", "protocol/rust/*", "tui/*", "devtools/h7-snap/tests/corpus/*", "apis/*"],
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
        # registry.py reads the schema-1 permissions from it.
        "server/h7-manifest/src/services.rs",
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
        # apigen, the generator over apis/, its tests, and what it writes
        # (its tests check those are up to date).
        "devtools/apigen/*",
        "server/h7-api/*",
        "server/h7-manifest/src/gen/*",
        "protocol/rust/src/view/components.json",
        "clients/tui/src/view/components.ts",
        "docs/plugins/api/*",
        "scripts/dev",
        "scripts/dev.cmd",
        # The plugin API v2 folder (tools/test_apis_bundle.py checks its layout),
        # and the other files that test reads: the TUI palette its Tokens must
        # cover, the plugins, settings form, HTTP limits, plugin name rule and
        # v1 rules (api.rs, store.rs, run.rs, net/tests.rs, complete.rs, notify.rs, h7-notify) the API must match, and CONTRIBUTING's CI table. tools/test_changes.py checks this list
        # against the test's reads.
        "apis/*",
        "clients/tui/src/ui/theme.ts",
        "plugin-registry/approvals/init.luau",
        "plugin-registry/discord/plugin.toml",
        "plugin-registry/dispatch/init.luau",
        "plugin-registry/working/plugin.toml",
        "plugin-registry/worktrees/init.luau",
        "server/h7-claude/src/complete.rs",
        "server/h7-core/src/run.rs",
        "server/h7-lua/src/api.rs",
        "server/h7-lua/src/http.rs",
        "server/h7-lua/src/settings_form.rs",
        "server/h7-lua/src/store.rs",
        "server/h7-notify/src/lib.rs",
        "server/h7-server/src/net/tests.rs",
        "server/h7-server/src/notify.rs",
        "server/h7-manifest/src/parse.rs",
        # The co-author check's tests read these (tools/test_coauthor_check.py).
        "AGENTS.md",
        "CLAUDE.md",
        "CONTRIBUTING.md",
        ".github/pull_request_template.md",
        ".github/workflows/pr-hygiene.yml",
        # The parity ledger and its gate (tools/test_parity.py, which runs
        # parity.yml's step). The `parity` check (parity.yml) runs on every
        # change, so it is not planned.
        "qa/parity/*",
        ".github/workflows/parity.yml",
    ],
    # h7-qa's scenarios against the real server: any server code, h7-qa,
    # fake-claude, the scenarios, and the default plugins the server seeds.
    "qa": RUST_INPUTS + ["plugin-registry/*"],
    # registry.py checks schema-2 manifests with h7-manifest and reads the plugin API version.
    # apis/: the manifest's service list is generated from it (design spec 12.4).
    "index": [
        "plugin-registry/*", "scripts/registry.py", "tools/h7pkg/*",
        "server/h7-manifest/*", "server/h7-lua/src/api_version.rs", "apis/*",
    ],
    # apigen's gates (design spec 12.4): `gen.py --check` (every output is
    # up to date) and `gen.py semver --base <the PR's base>` (each service's
    # version and CHANGELOG match its change). apis/ feeds the rust, tui,
    # luau and index groups too, and the docs it writes are checked here.
    "apis": [
        "apis/*",
        "devtools/apigen/*",
        # What apigen writes (gen.py --list): a hand edit fails --check.
        "server/h7-api/src/gen/*",
        "server/h7-api/types/*",
        "server/h7-manifest/src/gen/*",
        "protocol/rust/src/view/components.json",
        "clients/tui/src/view/components.ts",
        "docs/plugins/api/*",
    ],
    # The registry test and the plugin specs run the plugins on the server
    # and its Luau runtime (h7-lua, h7-server's plugin-test): the server's
    # crates and how they build, not the dev tools and scenarios. The plugin
    # API v2 type bundle (apis/) is checked by luau-lsp here too.
    "luau": [
        "plugin-registry/*", "server/*", "protocol/*", "crates/*",
        "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "rust-toolchain", ".cargo/*",
        "apis/*", ".github/scripts/apis_bundle.py",
    ],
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
    "scripts/check-site-links.sh",
    "scripts/site-build.sh",
    "scripts/pr-label.sh",
    ".github/pull_request_template.md",
    ".github/ISSUE_TEMPLATE/*",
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
]

# Events that always run everything.
FULL_EVENTS = {"push", "merge_group", "workflow_dispatch", "schedule"}

# The pulls/N/files API lists at most 3000 files: more may be missing.
MAX_FILES = 3000

KEYS = ["rust", "tui", "e2e", "qa", "snap", "python", "index", "luau", "apis", "actionlint", "build", "upload", "coverage"]

# Gate: which plan key says each job must run. Jobs not listed here
# (changes, report) must always succeed or be skipped.
JOB_KEYS = {
    "rust": "rust",
    "tui": "tui",
    "e2e": "e2e",
    "qa": "qa",
    "snap": "snap",
    "python": "python",
    "index": "index",
    "luau": "luau",
    "apis": "apis",
    "actionlint": "actionlint",
    "build": "build",
    "coverage": "coverage",
}


def matches(path, patterns):
    return any(fnmatchcase(path, p) for p in patterns)


def plan(event, files, labels, ref=""):
    """The plan: {key: bool} for KEYS plus `full`."""
    labels = set(labels)
    full = event in FULL_EVENTS or "ci:full" in labels or len(files) >= MAX_FILES
    result = {}
    for key in ["rust", "tui", "e2e", "qa", "snap", "python", "index", "luau", "apis", "actionlint"]:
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
    return "\n".join(lines) + "\n"


def gate(needs):
    """Problems with the jobs in `needs` (toJSON(needs)); empty when it passes."""
    problems = []
    changes = needs.get("changes")
    if changes is None or changes.get("result") != "success":
        result = changes.get("result") if changes else "missing"
        return [f"changes: {result} (the plan is unknown)"]
    outputs = changes.get("outputs") or {}
    for job, info in sorted(needs.items()):
        result = info.get("result")
        if result in ("failure", "cancelled"):
            problems.append(f"{job}: {result}")
        elif result == "skipped":
            key = JOB_KEYS.get(job)
            if key and outputs.get(key) == "true":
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
    g = sub.add_parser("gate")
    g.add_argument("needs")
    args = parser.parse_args(argv)

    if args.command == "plan":
        files = read_lines(args.files)
        result = plan(args.event, files, read_lines(args.labels), args.ref)
        for key in KEYS + ["full"]:
            print(f"{key}={'true' if result[key] else 'false'}")
        step_summary = os.environ.get("GITHUB_STEP_SUMMARY")
        if step_summary:
            with open(step_summary, "a", encoding="utf-8") as f:
                f.write(summary(result, args.event, files))
        return 0

    needs = json.loads(args.needs)
    for job, info in sorted(needs.items()):
        print(f"{job}: {info.get('result')}")
    problems = gate(needs)
    if problems:
        for problem in problems:
            print(f"::error title=ci gate::{problem}")
        return 1
    print("ci: every job that had to run passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
