#!/usr/bin/env python3
"""Which CI jobs a change needs, and the `ci` gate. Standard library only.

    changes.py plan --event EVENT [--files FILE] [--labels FILE] [--ref REF]
                    [--base BRANCH] [--head BRANCH] [--diffed] [--draft]
                    [--root DIR]
        Print `key=true|false` lines for $GITHUB_OUTPUT: one per job group
        (rust, tui, sdk, desktop, python, index, luau, plugins, apis,
        actionlint, build, upload, coverage), the legs (windows, macos,
        python_windows), `sync` and `full`. FILE holds the changed paths
        (or the labels), one per line. --diffed says FILE is a push's own
        diff (see below). A Markdown table of the plan goes to
        $GITHUB_STEP_SUMMARY when that is set.
    changes.py gate NEEDS_JSON
        NEEDS_JSON is `toJSON(needs)` of the gate job. Exits 1 when a job
        failed or was cancelled, or was skipped although the plan (the
        `changes` job's outputs) said it should run. A job skipped as
        irrelevant counts as passed.
    changes.py check-workflow CI_YML
        Lint ci.yml against this file: every gated job (JOB_KEYS) is in
        the `ci` job's needs, every plan key is an output of the `changes`
        job, every job with a macOS leg reads `outputs.macos`, the rust
        job reads `outputs.windows` and the python job reads
        `outputs.python_windows`. Exits 1 on a problem.

Pull requests run only what their paths need, and so do pushes to staging,
core-0.6 and v2: ci.yml lists the files changed since the branch's last green run
(the compare API; usually the push's own diff, `before...sha`, but also
what a replaced or red run left unchecked) and passes --diffed. A push it
could not diff runs everything: a new branch (`before` is all zeros), a
force push, no green run, a failed compare or one that is not `ahead`, or
MAX_COMPARE_FILES files or more (the compare lists no more). Pushes to master, the merge queue
(merge_group), workflow_dispatch (the release workflows start CI on
release/ and back-merge/ branches this way) and schedule run everything,
and so does a pull request labelled `ci:full`. A pull request builds the
release archives only when a build input changed or it is labelled
`build` or `preview`; `preview` also uploads them. A push has no labels.

A staging push runs `coverage` (cargo-llvm-cov over every Rust test)
when it runs `rust`: the numbers change only with what the Rust tests
read. The publish gates (`plugins`) run on pull requests only: they read
the pull request.

A change to `plugins/` alone runs the publish gates (`plugins`, from
.github/workflows/plugins.yml) and the registry checks (`index`), not the
Rust and TUI jobs (spec 14.1). The gates run only for the plugins a
pull request changes, so a full run without a list of files has none; a
change to the gates themselves runs them on their fixture plugin. Some
Rust tests read plugins' files (include_str!, plugin folders), so a
change to a default plugin (`default = true` in plugins/registry.toml,
read with --root), to registry.toml or to a plugin a Rust file under
server/ names (`plugins/<name>`) also runs `rust`.

The desktop app (clients/desktop/) is a Cargo workspace of its own with a
job of its own: a change to it alone runs `desktop`, not the Rust and TUI
jobs. The two files generated into it are checked by `rust`
(protocol.ts) and by `python` and `apis` (components.ts).

Release-layer paths (RELEASE_LAYER: tests/e2e-06) plan no pull request
job: they run on release pull requests.

The legs. On a pull request `rust` runs on Linux, and on Windows too
(`windows`) when the change can behave differently there: a build,
toolchain, packaging or updater input (MACOS_PATHS), a diff that branches
on the platform (PLATFORM_CODE), or a file or folder named for the
platform or for processes, pipes, paths or the file system
(PLATFORM_NAMES). Windows breaks far more often than macOS here (named
pipes, paths, the static CRT). macOS (`macos`) never runs on a pull
request by itself: such a change gets a notice in the plan naming the
`ci:macos` label. Both legs also run on a pull request into master or
from a release/ branch, on a full run, or with the `ci:windows` or
`ci:macos` label (`ci:full` runs both). Pushes to staging, core-0.6,
master and v2 run every leg of the jobs they run, so each merge is
checked on every system right after it lands, and the nightly runs
everything. The desktop job's macOS leg follows `macos` too. The python
job's Windows leg runs when Python code changes (`python_windows`), not
when only what its tests read does (apis/, docs, server files).

A draft pull request (--draft) plans only the lint jobs (DRAFT_KEYS); the
`ci` gate passes with a note. Marking it ready for review starts the full
run (ci.yml's `ready_for_review` type), so a pull request is fully tested
once, not on every push while it is being written.

The sync pull request (head SYNC_HEADS, core-0.6, into another branch)
plans nothing unless it is labelled `ci:sync`: its diff is huge, so every
push to core-0.6 started a full run of it on every system, which the
push run of core-0.6 itself already does. The plan says `sync=true`, and
the gate then fails with a note to add the label, so the sync is never
merged on an empty run.

The rules are below (GROUPS); CONTRIBUTING.md ("CI") has the same table
for people.
"""

import argparse
import json
import os
import re
import sys
import tomllib
from fnmatch import fnmatchcase
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

# `*` matches across `/`: "server/*" is everything under server/.
RUST_INPUTS = [
    "protocol/*",
    "server/*",
    "devtools/fake-claude/*",
    "devtools/h7-snap/*",
    # Cross-crate test crates. The e2e tests themselves are release layer
    # (RELEASE_LAYER below), never in the PR gate.
    "tests/*",
    # Workspace tests run the fuzz targets on seeds and saved regressions.
    "devtools/h7-fuzz-targets/*",
    "devtools/fuzz/regressions/*",
    # h7-claude's reads test checks the parser against it.
    "devtools/drift/reads.toml",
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
    # h7-manifest's tests read tools/h7pkg (scaffold.py), qa/fixtures and
    # apis/ (design spec 12.4), and h7-protocol checks the desktop's
    # generated protocol.ts. Plugins are not here: their gates
    # are `plugins`, and plan() adds the ones Rust tests read.
    "rust": RUST_INPUTS
    + [
        "tools/h7pkg/*",
        ".gitattributes",
        "clients/desktop/src/protocol.ts",
        "qa/fixtures/*",
        "apis/*",
        # h7-services-gen's sdk_ts_fresh checks the generated TS SDK.
        "sdk/ts/src/gen/*",
    ],
    # The TUI, and the protocol it is generated from (ts-rs).
    # The snapshot corpus: the TUI's `.snap` writer must read and write it.
    # The shared row id cases: the TUI's tests read them too; apis/ui: the
    # generated components.ts (design spec 12.4).
    # The TS SDK: the TUI imports @h7/sdk (file:../../sdk/ts), so an SDK
    # change must typecheck and test the TUI too.
    "tui": [
        "clients/tui/*", "protocol/rust/*", "tui/*", "devtools/h7-snap/tests/corpus/*", "qa/fixtures/row-ids.json", "apis/*",
        "sdk/ts/*",
    ],
    # The TS SDK (sdk/ts/scripts/check.sh): its sources and tests, the
    # protos, service schema and generator it makes src/gen from (the job
    # reruns gen.sh and diffs all of src/gen), plus the golden vectors that
    # test/golden_contract.test.ts checks (a Rust re-bless must run it too).
    "sdk": [
        "sdk/ts/*", "server/kernel/proto/*", "server/wire/proto/*", "server/services/schema/*",
        "server/services/gen/*", "server/kernel/tests/golden/*", "server/wire/tests/golden/*",
    ],
    # The desktop app: the page, its Rust core (a workspace of its own, so
    # no Rust job builds it) and the crates that core uses (protocol/). The
    # root Cargo.toml has the version and the dependencies those crates
    # inherit, and the toolchain, lint and cargo settings apply to every
    # folder below. The installers name the licence of every crate the server
    # has, so its crates run it. No other server change does. The recorded
    # 0.5 event streams: clients/desktop/test/transcript.test.ts reads them.
    "desktop": [
        "clients/desktop/*",
        "qa/golden/*",
        "protocol/*",
        "Cargo.toml",
        "Cargo.lock",
        "server/*/Cargo.toml",
        "rust-toolchain.toml",
        "rust-toolchain",
        ".cargo/*",
        "clippy.toml",
        "rustfmt.toml",
        ".rustfmt.toml",
    ],
    # install.py, tools/ (h7up, h7pkg), .github/scripts and its tests, and
    # what those tests read.
    "python": [
        "install.py",
        "tools/*",
        # The plugin authoring tools: signing, key setup, the toolchain pins.
        "devtools/plugins/*",
        # The tests of scripts/ (check-deps.py itself is CI_ITSELF).
        "devtools/scripts/tests/*",
        # The client parity tools and their tests (the ledger is NO_JOB).
        "qa/parity/*.py",
        # The code size count.
        "devtools/tokens/*",
        # .github/scripts/tests/test_release.py checks the release bumps every H7 crate in it.
        "clients/desktop/src-tauri/Cargo.lock",
        # The snapshot comment's checks (snap-comment.yml runs them).
        "devtools/h7-snap/*.py",
        "devtools/drift/*",
        # The testing rules check and its tests (the test-rules job runs the
        # check itself on every change).
        "devtools/test-rules/*",
        # Drift checks the recorded lines against their fingerprint.
        "server/h7-claude/tests/fixtures/*.jsonl",
        "server/h7-claude/tests/fixtures/shape.json",
        ".github/scripts/*",
        "devtools/scripts/registry.py",
        # The choice lint's baseline (qa/parity/choice_lint.py).
        "clients/choice-lint.toml",
        # plugins/registry.toml and the index (devtools/registry/test_registry_index.py),
        # and the publish gates (devtools/registry/test_plugin_gates.py, which reads the
        # maintainers from CODEOWNERS).
        "devtools/registry/*",
        ".github/CODEOWNERS",
        # registry.py reads the schema-1 permissions from it.
        "server/h7-manifest/src/services.rs",
        ".github/workflows/dispatch-bot.yml",
        # The nightly branch builds (.github/scripts/tests/test_nightly_branch.py reads them).
        ".github/workflows/nightly.yml",
        ".github/workflows/nightly-branch.yml",
        ".github/dispatch-app.json",
        # Shared fixtures (qa/fixtures/test_contract_fixtures.py checks them).
        "qa/fixtures/*",
        "docs/plugins/api.md",
        # The docs generator (h7.adam.lol/docs) and its tests, which build the
        # plugin guides and the components gallery from the repo.
        "devtools/docs/*",
        "docs/plugins/guide/*",
        "clients/tui/test/snapshots/view_gallery.txt",
        # `h7 dev` and its shims (devtools/dev/test_dev.py).
        "devtools/dev/*",
        # apigen, the generator over apis/, its tests, and what it writes
        # (its tests check those are up to date).
        "devtools/apigen/*",
        "server/h7-api/*",
        "server/h7-manifest/src/gen/*",
        "server/plugins/host/src/manifest/gen/*",
        "protocol/rust/src/view/components.json",
        "clients/tui/src/view/components.ts",
        "clients/desktop/src/view/components.ts",
        "docs/plugins/api/*",
        "devtools/scripts/dev",
        "devtools/scripts/dev.cmd",
        # The co-author check's tests read these (.github/scripts/tests/test_coauthor_check.py).
        "AGENTS.md",
        "CLAUDE.md",
        "CONTRIBUTING.md",
        ".github/pull_request_template.md",
        ".github/workflows/pr-hygiene.yml",
        # The plugin API v2 folder (.github/scripts/tests/test_apis_bundle.py checks its layout),
        # and the other files that test reads: the TUI palette its Tokens must
        # cover, the plugins, settings form, HTTP limits, plugin name rule and
        # v1 rules (api.rs, store.rs, run.rs, net/tests.rs, complete.rs,
        # notify.rs, h7-notify) the API must match, and CONTRIBUTING's CI
        # table (listed above). .github/scripts/tests/test_changes.py checks this list
        # against the test's reads.
        "apis/*",
        "clients/tui/src/view/palette.ts",
        "plugins/approvals/src/match.luau",
        "plugins/discord/plugin.toml",
        "plugins/dispatch/src/agent.luau",
        "plugins/working/plugin.toml",
        "plugins/worktrees/plugin.toml",
        "plugins/worktrees/src/init.luau",
        "server/h7-claude/src/complete.rs",
        "server/h7-notify/src/lib.rs",
        "server/h7-manifest/src/parse/names.rs",
        # The nextest config's lint (.github/scripts/tests/test_nextest_config.py).
        ".config/nextest.toml",
        # The devbox benchmark (tools/test_devbox_bench.py). The devbox CLI is
        # tools/devbox/, above.
        "infra/devbox/bench/*",
    ],
    # registry.py checks schema-2 manifests with h7-manifest and reads the plugin API version;
    # build_index.py checks plugins/registry.toml; plugin-registry/ keeps the frozen v1 indexes.
    # apis/: the manifest's service list is generated from it (design spec 12.4).
    "index": [
        "plugins/*", "plugin-registry/*", "devtools/scripts/registry.py", "devtools/registry/*", "tools/h7pkg/*",
        "server/h7-manifest/*", "apis/*",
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
        "server/plugins/host/src/manifest/gen/*",
        "protocol/rust/src/view/components.json",
        "clients/tui/src/view/components.ts",
        "clients/desktop/src/view/components.ts",
        "docs/plugins/api/*",
    ],
    # The plugin API v2 type bundle (apis/) and the manifest checker's
    # generated type fixtures, checked by luau-lsp.
    "luau": [
        "apis/*", ".github/scripts/apis_bundle.py", "server/h7-manifest/*", "devtools/plugins/plugin-toolchain.toml",
    ],
    # The publish gates for each changed plugins/<name>/ (plugins.yml), and
    # the gates themselves (they then check their fixture plugin).
    "plugins": [
        "plugins/*", "devtools/registry/gates.py", "devtools/registry/fixture/*", ".github/workflows/plugins.yml",
    ],
    "actionlint": [".github/workflows/*", ".github/actions/*"],
    # Release archives (build.yml): what changes how they are built.
    "build": [
        "Cargo.lock",
        "build.rs",
        # Not clients/desktop's: the archives do not hold the desktop app.
        "server/*/build.rs",
        "protocol/*/build.rs",
        "devtools/scripts/build",
        "devtools/scripts/build.*",
        # The one-release forwarders for h7 update from 0.6.0 and older.
        "scripts/build",
        "scripts/build.*",
        ".github/scripts/pe-imports.py",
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
# The 0.6.0 spike: its own Cargo workspace, excluded from the root one, so
# no CI job builds it (its devbox run is the gate). plan() drops its paths
# before matching, so its build.rs plans no release build either.
SPIKE = ["spike/*"]

# The release layer: the 0.6 end-to-end scenarios (tests/e2e-06, package
# h7-e2e) run on release pull requests with real binaries, never in the
# PR gate. plan() drops these paths like SPIKE's.
RELEASE_LAYER = ["tests/e2e-06/*"]

NO_JOB = [
    # The 0.5 plugin behaviour ledger, kept as a record: its gate went with
    # the 0.5 server, which ran the plugins its rows were tested on.
    "qa/parity/*",
    # Regressions plan jobs above. The rest of cargo-fuzz runs locally.
    "devtools/fuzz/*",
    "docs/*",
    "*.md",
    "site/*",
    "vercel.json",
    # The site's Vercel Functions (/api/tokens): Vercel deploys them with the site.
    "api/*",
    "packaging/*",
    # Read by Anthropic's OSS Scanner, which builds it; no CI job runs it.
    ".oss-scanner/*",
    # The Homebrew formula: hkfe/h7 is its own tap, and brew reads it there.
    "HomebrewFormula/*",
    "LICENSE",
    ".gitignore",
    "devtools/scripts/check-site-links.sh",
    "devtools/scripts/site-build.sh",
    # Line coverage of the 0.6 crates: run by hand on the devbox, no CI job.
    "devtools/scripts/coverage-06.sh",
    ".github/pull_request_template.md",
    ".github/ISSUE_TEMPLATE/*",
    # Who reviews what: read by GitHub, not by any build or test.
    ".github/CODEOWNERS",
    # The devbox's scheduler, Terraform and NixOS flake: devbox.yml tests them.
    "infra/devbox/*",
    # Criterion benches: a standalone workspace the nightly job runs.
    "devtools/bench/*",
    # The sanitizer runs: nightly-deep.yml runs them, never a pull request.
    "devtools/sanitizers/*",
    # ASan/TSan suppressions and runner: nightly-deep.yml runs them.
    "devtools/sanitizers/*",
    *SPIKE,
    *RELEASE_LAYER,
]

# A change to CI itself runs every test job on its pull request (not the
# release build, which has its own inputs above).
CI_ITSELF = [
    ".github/workflows/ci.yml",
    # The toolchain and cache setup of every Rust job.
    ".github/actions/rust/*",
    ".github/scripts/changes.py",
    ".github/scripts/affected.py",
    ".github/scripts/junit_report.py",
    ".github/scripts/bun-test.sh",
    ".github/scripts/ci_summary.py",
    "devtools/scripts/check-deps.py",
    ".github/scripts/tests/test_changes.py",
    ".github/scripts/tests/test_affected.py",
    ".github/scripts/tests/test_junit_report.py",
    ".github/scripts/tests/test_ci_summary.py",
]

# A pull request that may behave differently on Windows or macOS (a
# notice in the plan, not a leg): what builds, packs or installs H7
# differently there. Not the manifests and lock: nearly every
# change edits them, and a platform-specific dependency shows as platform
# code in the diff that uses it.
MACOS_PATHS = [
    "rust-toolchain.toml",
    "rust-toolchain",
    ".cargo/*",
    "build.rs",
    "*/build.rs",
    "devtools/scripts/build",
    "devtools/scripts/build.*",
    "scripts/build",
    "scripts/build.*",
    "packaging/*",
    "HomebrewFormula/*",
    "install.py",
    "tools/h7up/*",
]

# A line that branches on the platform or reaches into its APIs, in the
# pull request's diff (its hunks, context lines included). A changed file
# the API sends no diff for (too large) is read whole.
PLATFORM_CODE = re.compile(
    r"cfg!?\(\s*(?:(?:all|any|not)\(\s*)*(?:unix|windows|target_os|target_family|target_vendor)"
    r"|cfg_attr\(\s*(?:(?:all|any|not)\(\s*)*(?:unix|windows|target_os|target_family)"
    r"|std::os::(?:unix|windows|macos|fd)|\blibc::|\bnix::"
    r"|process\.platform|sys\.platform|platform\.system\(|\bos\.name\b"
)

# Files larger than this are not read for PLATFORM_CODE (generated data).
MAX_SCAN_BYTES = 2_000_000

# Source files named for the platform or for what differs between systems
# (unix.rs, windows.ts, os/mod.rs, ipc/pipe.rs, process.rs, paths.rs,
# fs.rs), or under a folder so named. An edit deep inside an existing
# `#[cfg(unix)]` block, far from the cfg line, is caught here, or on the
# push (every leg).
PLATFORM_NAMES = re.compile(
    r"(?:^|/)(?:unix|macos|darwin|windows|platform|sys|os|ipc|pipes?|process|spawn|pty|signals?|paths?|fs)"
    r"(?:/(?:[^/]+/)*[^/]+)?\.(?:rs|ts|tsx|py)$",
    re.IGNORECASE,
)

# The python job's Windows leg: Python code, and the Windows shims.
PYTHON_WINDOWS = ["*.py", "*.cmd", "*.ps1", "devtools/scripts/dev", "tools/h7up/*", "tools/h7pkg/*", "devtools/dev/*"]

# Branches whose pull requests into another branch are syncs (see above).
SYNC_HEADS = ("core-0.6",)
SYNC_LABEL = "ci:sync"

# Events that always run everything. A push does too, unless it is to a
# DIFF_REFS branch and the workflow listed its files (--diffed).
FULL_EVENTS = {"merge_group", "workflow_dispatch", "schedule"}

# The branches whose pushes run only what they change.
DIFF_REFS = ("refs/heads/staging", "refs/heads/core-0.6", "refs/heads/v2")

# The pulls/N/files API lists at most 3000 files: more may be missing.
MAX_FILES = 3000

# The compare API (a push's files) lists at most 300.
MAX_COMPARE_FILES = 300

KEYS = [
    "rust", "tui", "sdk", "desktop", "python", "index", "luau", "plugins", "apis", "actionlint", "build",
    "upload", "coverage", "windows", "macos", "python_windows", "sync", "draft", "build_all",
]

# Not jobs: which systems some jobs' matrices include (the legs above).
LEGS = ["windows", "macos", "python_windows"]

# Not jobs either: plan keys that say something about the whole run.
FLAGS = ["sync", "draft", "build_all"]

# What a draft pull request runs: the lints (seconds, no build).
DRAFT_KEYS = ["actionlint", "apis"]

# The jobs whose windows-latest leg follows `windows` (check-workflow). The
# other jobs' Windows legs take a minute or two and always run.
WINDOWS_JOBS = ["rust"]

# The jobs whose matrix includes the python_windows leg: each must read it
# (check-workflow). Any job with a macos-latest leg must read `macos`.
PYTHON_WINDOWS_JOBS = ["python"]

# Gate: which plan keys say each job must run (any of them). Jobs not
# listed here (changes) must always succeed or be skipped. Some plan keys
# are steps of a job rather than jobs: `tui` and `sdk` of `ts`, and
# `actionlint`, `apis` and `luau` of `lint`, which runs on every run but
# the unlabelled sync (ALWAYS_JOBS).
JOB_KEYS = {
    "rust": ("rust",),
    "ts": ("tui", "sdk"),
    "desktop": ("desktop",),
    "python": ("python",),
    "index": ("index",),
    "plugins": ("plugins",),
    "build": ("build",),
    "coverage": ("coverage",),
}

# Jobs that run on every run except the unlabelled sync pull request.
ALWAYS_JOBS = ["lint"]

# Plan keys that are steps of a job: each must be read in that job.
STEP_KEYS = {"lint": ["actionlint", "apis", "luau"], "ts": ["tui", "sdk"]}


def matches(path, patterns):
    return any(fnmatchcase(path, p) for p in patterns)


def default_plugins(root):
    """The plugins plugins/registry.toml under `root` marks `default = true`."""
    path = Path(root) / "plugins" / "registry.toml"
    if not path.is_file():
        return []
    entries = tomllib.loads(path.read_text(encoding="utf-8")).get("plugins", {})
    return sorted(name for name, entry in entries.items() if isinstance(entry, dict) and entry.get("default") is True)


PLUGIN_REF = re.compile(r"plugins/([A-Za-z0-9_-]+)")


def rust_plugins(root):
    """The plugins a Rust file under server/ in `root` names as
    `plugins/<name>` (its tests read their files), that exist in plugins/."""
    root = Path(root)
    plugins = root / "plugins"
    names = set()
    for path in (root / "server").rglob("*.rs"):
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        names.update(PLUGIN_REF.findall(text))
    return sorted(name for name in names if (plugins / name).is_dir())


def platform_reasons(root, files, patch="", unpatched=()):
    """Why the change may behave differently on another system: a path of
    `files` in MACOS_PATHS, PLATFORM_CODE in `patch` (the diff's hunks), in
    a file of `unpatched` (no diff sent: read whole from `root`), or a path
    of `files` that matches PLATFORM_NAMES."""
    reasons = [f"input: {name}" for name in files if matches(name, MACOS_PATHS)]
    hit = PLATFORM_CODE.search(patch)
    if hit:
        reasons.append(f"diff: {hit.group(0)}")
    reasons += [f"file: {name}" for name in has_platform_code(root, unpatched)]
    reasons += [f"name: {name}" for name in files if PLATFORM_NAMES.search(name)]
    return reasons


def has_platform_code(root, files):
    """The files under `root` that hold PLATFORM_CODE."""
    found = []
    for name in files:
        path = Path(root) / name
        try:
            if not path.is_file() or path.stat().st_size > MAX_SCAN_BYTES:
                continue
            text = path.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        if PLATFORM_CODE.search(text):
            found.append(name)
    return found


def plan(event, files, labels, ref="", defaults=(), read_by_rust=(), base="", head="", diffed=False, platform=(),
         draft=False):
    """The plan: {key: bool} for KEYS plus `full`. `defaults` are the
    default plugins' names; `read_by_rust` the plugins Rust tests read;
    `base` and `head` the pull request's branches; `diffed` that `files` is
    a push's diff (a push without one runs everything); `platform` why the
    change may differ between systems (platform_reasons); `draft` that the
    pull request is a draft."""
    labels = set(labels)
    if event == "pull_request" and head in SYNC_HEADS and base != head and SYNC_LABEL not in labels:
        result = {key: False for key in KEYS}
        result["sync"] = True
        result["full"] = False
        return result
    if event == "pull_request" and draft:
        result = plan(event, files, labels, ref, defaults, read_by_rust, base, head, diffed, platform)
        for key in KEYS:
            if key not in DRAFT_KEYS:
                result[key] = False
        result["draft"] = True
        return result
    files = [f for f in files if not matches(f, SPIKE) and not matches(f, RELEASE_LAYER)]
    push = event == "push"
    if push:
        full = not (diffed and ref in DIFF_REFS) or len(files) >= MAX_COMPARE_FILES
    else:
        full = event in FULL_EVENTS or len(files) >= MAX_FILES
    full = full or "ci:full" in labels
    seeded = ["plugins/registry.toml"] + [f"plugins/{name}/*" for name in defaults]
    read = seeded + [f"plugins/{name}/*" for name in read_by_rust]
    result = {}
    for key in ["rust", "tui", "sdk", "desktop", "python", "index", "luau", "apis", "actionlint"]:
        paths = GROUPS[key] + (read if key == "rust" else [])
        result[key] = full or any(matches(f, CI_ITSELF) or matches(f, paths) for f in files)
    # Per changed plugin: nothing to gate without a changed plugin path.
    # On pull requests only: plugins.yml reads the pull request (its files,
    # its base, its review), and the pull request into a branch ran them.
    result["plugins"] = event == "pull_request" and any(matches(f, GROUPS["plugins"]) for f in files)
    # A staging or v2 push builds only when a build input changed: the pull
    # request already ran the tests, the nightly builds both anyway
    # (nightly, nightly-v2), and four release builds per merge starved the
    # pull requests' runners.
    nightly_push = push and ref in DIFF_REFS
    result["build"] = (full and not nightly_push) or bool(labels & {"build", "preview"}) or any(matches(f, GROUPS["build"]) for f in files)
    # Every target (six, two of them macOS) except on an ordinary pull
    # request, which builds one Linux and one Windows target: the others
    # build on every push and nightly. `build` and `preview` labels, full
    # runs and release pull requests build all six.
    result["build_all"] = result["build"] and (
        event != "pull_request" or full or bool(labels & {"build", "preview"}) or base == "master"
        or head.startswith("release/")
    )
    # Archives are uploaded except on pull requests, where `preview` asks
    # for them (h7 update --pr N fetches them).
    result["upload"] = result["build"] and (event != "pull_request" or "preview" in labels)
    # Coverage of every Rust test, after a staging push that runs them.
    result["coverage"] = push and ref == "refs/heads/staging" and result["rust"]
    # The legs: only where their job runs at all. A pull request runs
    # Linux only, unless it is a release one or asks with a label; a push
    # runs every leg of the jobs it runs (the pull request skipped them).
    every_system = full or push or base == "master" or head.startswith("release/")
    result["windows"] = result["rust"] and (
        every_system or "ci:windows" in labels or (event == "pull_request" and bool(platform))
    )
    result["macos"] = result["rust"] and (every_system or "ci:macos" in labels)
    result["python_windows"] = result["python"] and (
        full or push or any(matches(f, CI_ITSELF) or matches(f, PYTHON_WINDOWS) for f in files)
    )
    result["sync"] = False
    result["draft"] = False
    result["full"] = full
    return result


def summary(result, event, files, platform=()):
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
    hint = platform_hint(result, event, platform)
    if hint:
        lines += ["", hint]
    if result["draft"]:
        lines += ["", "A draft: lint only. Marking it ready for review starts the full run."]
    return "\n".join(lines) + "\n"


def platform_hint(result, event, platform):
    """A line for a pull request that may behave differently on macOS but
    does not run it (Windows runs for it, see plan()); empty otherwise."""
    if event != "pull_request" or not platform or not result["rust"] or result["macos"]:
        return ""
    return (
        f"This change may behave differently on macOS ({platform[0]}): Windows runs for it, macOS after it "
        "merges. To run macOS now, add the `ci:macos` label and re-run."
    )


def gate(needs):
    """Problems with the jobs in `needs` (toJSON(needs)); empty when it passes."""
    problems = []
    changes = needs.get("changes")
    if changes is None or changes.get("result") != "success":
        result = changes.get("result") if changes else "missing"
        return [f"changes: {result} (the plan is unknown)"]
    outputs = changes.get("outputs") or {}
    if outputs.get("sync") == "true":
        problems.append(
            f"the sync pull request ran nothing: add the `{SYNC_LABEL}` label and re-run for a full run before merging"
        )
    for job, info in sorted(needs.items()):
        result = info.get("result")
        if result in ("failure", "cancelled"):
            problems.append(f"{job}: {result}")
        elif result == "skipped":
            keys = JOB_KEYS.get(job, ())
            if any(outputs.get(key) == "true" for key in keys) or (
                job in ALWAYS_JOBS and outputs.get("sync") != "true"
            ):
                problems.append(f"{job}: skipped, but the plan says it should run")
        elif result != "success":
            problems.append(f"{job}: {result}")
    return problems


def workflow_jobs(text):
    """{job id: its lines} of a workflow's top-level `jobs:` mapping (job
    ids indented two spaces). Enough YAML for check_workflow, with the
    standard library only."""
    jobs = {}
    current = None
    inside = False
    for line in text.replace("\r\n", "\n").split("\n"):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if not line.startswith(" "):
            inside = line.rstrip() == "jobs:"
            current = None
            continue
        if not inside:
            continue
        m = re.match(r"^  ([A-Za-z0-9_-]+):\s*$", line)
        if m:
            current = m.group(1)
            jobs[current] = []
        elif current:
            jobs[current].append(line)
    return jobs


def job_needs(lines):
    """The `needs` of a job (its lines, comments dropped), as a set."""
    for i, line in enumerate(lines):
        m = re.match(r"^    needs:\s*(.*)$", line)
        if not m:
            continue
        value = m.group(1).split(" #")[0].strip()
        if value.startswith("["):
            return {n.strip() for n in value.strip("[]").split(",") if n.strip()}
        if value:
            return {value}
        found = set()
        for item in lines[i + 1:]:
            m = re.match(r"^      - +([A-Za-z0-9_-]+)", item)
            if not m:
                break
            found.add(m.group(1))
        return found
    return set()


def job_outputs(lines):
    """The output names of a job (its lines, comments dropped)."""
    found = set()
    inside = False
    for line in lines:
        if re.match(r"^    outputs:\s*$", line):
            inside = True
            continue
        if inside:
            m = re.match(r"^      ([A-Za-z0-9_-]+):", line)
            if m:
                found.add(m.group(1))
            elif not line.startswith("       "):
                break
    return found


def check_workflow(text):
    """Problems of ci.yml (`text`) against this file; empty when they agree."""
    jobs = workflow_jobs(text)
    problems = []
    gate_needs = job_needs(jobs.get("ci", []))
    for job in list(JOB_KEYS) + ALWAYS_JOBS:
        if job not in jobs:
            problems.append(f"{job}: in JOB_KEYS but not a job of the workflow")
        elif job not in gate_needs:
            problems.append(f"{job}: gated (JOB_KEYS) but not in the ci job's needs")
    outputs = job_outputs(jobs.get("changes", []))
    for key in KEYS + ["full"]:
        if key not in outputs:
            problems.append(f"changes: plan key `{key}` is not a job output")
    for job, lines in jobs.items():
        if any("macos-latest" in line for line in lines) and not any("needs.changes.outputs.macos" in line for line in lines):
            problems.append(f"{job}: has a macos-latest leg but does not read needs.changes.outputs.macos")
    for job, keys in STEP_KEYS.items():
        lines = jobs.get(job, [])
        for key in keys:
            if not any(f"needs.changes.outputs.{key} " in line for line in lines):
                problems.append(f"{job}: does not read needs.changes.outputs.{key} for its {key} steps")
    for job in WINDOWS_JOBS:
        lines = jobs.get(job, [])
        if not any("needs.changes.outputs.windows" in line for line in lines):
            problems.append(f"{job}: its windows-latest leg does not read needs.changes.outputs.windows")
    for job in PYTHON_WINDOWS_JOBS:
        lines = jobs.get(job, [])
        if not any("needs.changes.outputs.python_windows" in line for line in lines):
            problems.append(f"{job}: its windows-latest leg does not read needs.changes.outputs.python_windows")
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
    p.add_argument("--base", default="", help="a pull request's base branch")
    p.add_argument("--head", default="", help="a pull request's head branch")
    p.add_argument("--patch", help="the pull request's diff hunks (for PLATFORM_CODE)")
    p.add_argument("--unpatched", help="changed files the diff omits, one per line (read whole)")
    p.add_argument("--diffed", action="store_true", help="--files is a push's diff (else a push runs everything)")
    p.add_argument("--draft", action="store_true", help="the pull request is a draft (lint only)")
    p.add_argument("--root", default=str(ROOT), help="the checkout whose plugins/registry.toml lists the defaults")
    g = sub.add_parser("gate")
    g.add_argument("needs")
    w = sub.add_parser("check-workflow")
    w.add_argument("workflow")
    args = parser.parse_args(argv)

    if args.command == "plan":
        files = read_lines(args.files)
        patch = ""
        if args.patch and os.path.isfile(args.patch):
            with open(args.patch, encoding="utf-8", errors="ignore") as f:
                patch = f.read()
        platform = platform_reasons(args.root, files, patch, read_lines(args.unpatched))
        result = plan(
            args.event, files, read_lines(args.labels), args.ref, default_plugins(args.root), rust_plugins(args.root),
            args.base, args.head, args.diffed, platform, args.draft,
        )
        for reason in platform[:10]:
            print(f"Platform code ({reason})", file=sys.stderr)
        hint = platform_hint(result, args.event, platform)
        if hint:
            print(f"::notice title=ci plan::{hint}", file=sys.stderr)
        for key in KEYS + ["full"]:
            print(f"{key}={'true' if result[key] else 'false'}")
        step_summary = os.environ.get("GITHUB_STEP_SUMMARY")
        if step_summary:
            with open(step_summary, "a", encoding="utf-8") as f:
                f.write(summary(result, args.event, files, platform))
        return 0

    if args.command == "check-workflow":
        with open(args.workflow, encoding="utf-8") as f:
            problems = check_workflow(f.read())
        for problem in problems:
            print(f"::error title=ci.yml::{problem}")
        if problems:
            return 1
        print(f"{args.workflow}: agrees with changes.py")
        return 0

    needs = json.loads(args.needs)
    for job, info in sorted(needs.items()):
        print(f"{job}: {info.get('result')}")
    problems = gate(needs)
    if problems:
        for problem in problems:
            print(f"::error title=ci gate::{problem}")
        return 1
    if (needs.get("changes", {}).get("outputs") or {}).get("draft") == "true":
        print("::notice title=ci gate::A draft: only the lints ran. Mark it ready for review for the full run.")
    print("ci: every job that had to run passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
