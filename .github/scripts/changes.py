#!/usr/bin/env python3
"""Which CI jobs a change needs, and the `ci` gate. Standard library only.

    changes.py plan --event EVENT [--files FILE] [--labels FILE] [--ref REF]
                    [--base BRANCH] [--head BRANCH] [--diffed] [--root DIR]
                    [--legacy true|false]
        Print `key=true|false` lines for $GITHUB_OUTPUT: one per job group
        (rust, tui, sdk, e2e, desktop, qa, snap, python, index, luau, plugins,
        apis, actionlint, build, upload, coverage), the legs (macos,
        python_windows), `full` and `legacy`. FILE holds the changed paths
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
        job, every job with a macOS leg reads `outputs.macos`, and the
        python job reads `outputs.python_windows`. Exits 1 on a problem.

Pull requests run only what their paths need, and so do pushes to staging
and v2: ci.yml lists the files changed since the branch's last green run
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
Rust, TUI and e2e jobs (spec 14.1). The gates run only for the plugins a
pull request changes, so a full run without a list of files has none; a
change to the gates themselves runs them on their fixture plugin. The
server embeds the default plugins (`default = true` in
plugins/registry.toml, read with --root), so a change to one, or to
registry.toml, also runs `luau`, `snap` and `qa`. The Rust tests build the
server and read some plugins' files (include_str!, plugin folders), so a
change to a default plugin, to registry.toml or to a plugin a Rust file
under server/ names (`plugins/<name>`) also runs `rust`.

The desktop app (clients/desktop/) is a Cargo workspace of its own with a
job of its own: a change to it alone runs `desktop`, not the Rust, TUI and
e2e jobs. The two files generated into it are checked where the TUI's are
(protocol.ts from `rust`, components.ts from `python` and `apis`).

Zones. The 0.5 app jobs (e2e, qa, snap, luau) build and drive h7-server,
fake-claude, h7-qa and h7-snap. On a pull request a file under a
workspace crate folder, or the root Cargo.toml or Cargo.lock (LEGACY_ZONE:
server/, protocol/, devtools/h7-*, devtools/fake-claude), plans them only
when the change reaches those packages (`--legacy true`, from
`affected.py --touches --base`, which counts a manifest or lock change
only when it changes what those packages build). Their other inputs (the
TUI, qa/, plugins, apis/, the toolchain, CI itself) plan them as before.
So a change to 0.6 crates, with the new crate's members line and lock
entries, plans rust only; rust still tests every package on a manifest
or lock change. Release-layer paths (RELEASE_LAYER: tests/e2e-06) plan no
pull request job: they run on release pull requests.

The legs. On a pull request the macOS legs of rust, qa and snap run only
when the change can behave differently there (`macos`): a build,
toolchain, packaging or updater input (MACOS_PATHS), a diff that branches
on the platform (PLATFORM_CODE in its added, removed or context lines), a
source file or folder named for the platform (PLATFORM_NAMES: unix,
macos, darwin, windows, platform, sys, os), a pull request into master or
from a release/ branch, or the `ci:full` or `ci:macos` label. The
workspace manifests and lock do not: platform code shows in a diff, and
pushes to staging, master and v2 run every leg. core-0.6 has no push run,
so there a macOS-only break that no rule here catches (an edit deep
inside a cfg block, a lock bump) shows first on a release pull request
(macOS is the release layer). macOS runners queue
(five at a time for the whole account) and cost the most. The python job's
Windows leg runs when Python code changes (`python_windows`), not when only
what its tests read does (apis/, docs, server files). A push runs every leg
of the jobs it runs, and the merge queue and manual runs run every leg, so
staging still checks every system for what changed.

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
    "devtools/h7-qa/*",
    # Cross-crate test crates. The e2e tests themselves are release layer
    # (RELEASE_LAYER below), never in the PR gate.
    "tests/*",
    # Workspace tests run the fuzz targets on seeds and saved regressions.
    "devtools/h7-fuzz-targets/*",
    "devtools/fuzz/regressions/*",
    # h7-claude's reads test checks the parser against it.
    "devtools/drift/reads.toml",
    # h7-qa's scenarios and stored chats: its tests parse every one.
    "qa/scenarios/*",
    "qa/fixtures/*.jsonl",
    # The golden captures: h7-qa parses their scenarios, and the qa job
    # captures them again and compares.
    "qa/golden/*",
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
    # The server reads tools/h7pkg (pkg.rs) and embeds
    # tools/plugin-toolchain* (toolchain.rs) and its tests read
    # .gitattributes, and h7-protocol checks the TUI's and the desktop's
    # generated protocol.ts; h7-api's method-set test reads apis/ (design spec 12.4).
    # Plugins are not here: their gates are `plugins`, and
    # plan() adds the ones the server embeds or its tests read.
    # h7-qa checks its golden clients declare the TUI's capabilities.
    # h7-core checks the TUI's list of the variables a thread keeps
    # (connection/env.ts).
    "rust": RUST_INPUTS
    + [
        "tools/h7pkg/*",
        "tools/plugin-toolchain*",
        ".gitattributes",
        "clients/tui/src/protocol.ts",
        "clients/desktop/src/protocol.ts",
        "clients/tui/src/connection/declare.ts",
        "clients/tui/src/connection/env.ts",
        "qa/fixtures/*",
        "apis/*",
        # h7-services-gen's sdk_ts_fresh checks the generated TS SDK.
        "sdk/ts/src/gen/*",
    ],
    # The TUI, and the protocol it is generated from (ts-rs).
    # The snapshot corpus: the TUI's `.snap` writer must read and write it.
    # The shared row id cases: the TUI's tests read them too; apis/ui: the
    # generated components.ts (design spec 12.4).
    # The golden captures: clients/tui/test/golden.test.ts reads them, and
    # h7-qa's spawn.rs (its env list and repo config).
    # The TS SDK: the TUI imports @h7/sdk (file:../../sdk/ts), so an SDK
    # change must typecheck and test the TUI too.
    "tui": [
        "clients/tui/*", "protocol/rust/*", "tui/*", "devtools/h7-snap/tests/corpus/*", "qa/fixtures/row-ids.json", "apis/*",
        "qa/golden/*", "devtools/h7-qa/*", "sdk/ts/*",
    ],
    # The TS SDK (sdk/ts/scripts/check.sh): its sources and tests, the
    # protos, service schema and generator it makes src/gen from (the job
    # reruns gen.sh and diffs all of src/gen), plus the golden vectors that
    # test/golden_contract.test.ts checks (a Rust re-bless must run it too).
    "sdk": [
        "sdk/ts/*", "server/kernel/proto/*", "server/wire/proto/*", "server/services/schema/*",
        "server/services/gen/*", "server/kernel/tests/golden/*", "server/wire/tests/golden/*",
    ],
    # The TUI against the real server: any server or TUI code. The server is
    # every crate (they are all its dependencies or fake-claude).
    "e2e": RUST_INPUTS + ["clients/tui/*", "tui/*"],
    # The desktop app: the page, its Rust core (a workspace of its own, so
    # no Rust job builds it) and the crates that core uses (protocol/). The
    # root Cargo.toml has the version and the dependencies those crates
    # inherit, and the toolchain, lint and cargo settings apply to every
    # folder below. The installers name the licence of every crate the server
    # has, so its crates run it. No other server change does: the TUI's e2e
    # does. A
    # default plugin does (SEEDED_KEYS).
    "desktop": [
        "clients/desktop/*",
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
    # The snapshot scenes (clients/tui/snap): whatever can change a frame
    # (the TUI, the server, fake-claude) or how frames are compared and
    # drawn (h7-snap, which RUST_INPUTS has).
    "snap": RUST_INPUTS + ["clients/tui/*"],
    # install.py, tools/ (h7up, h7pkg, the tests of .github/scripts) and what
    # those tests read.
    "python": [
        "install.py",
        "tools/*",
        # tools/test_release.py checks the release bumps every H7 crate in it.
        "clients/desktop/src-tauri/Cargo.lock",
        "devtools/drift/*",
        # The testing rules check and its tests (the test-rules job runs the
        # check itself on every change).
        "devtools/test-rules/*",
        # Drift checks the recorded lines against their fingerprint.
        "server/h7-claude/tests/fixtures/*.jsonl",
        "server/h7-claude/tests/fixtures/shape.json",
        ".github/scripts/*",
        "scripts/registry.py",
        # The choice lint's baseline (tools/choice_lint.py).
        "clients/choice-lint.toml",
        # plugins/registry.toml and the index (tools/test_registry_index.py),
        # and the publish gates (tools/test_plugin_gates.py, which reads the
        # maintainers from CODEOWNERS).
        "devtools/registry/*",
        ".github/CODEOWNERS",
        # registry.py reads the schema-1 permissions from it.
        "server/h7-manifest/src/services.rs",
        ".github/workflows/dispatch-bot.yml",
        # The v2 branch's workflows (tools/test_v2_branch.py reads them).
        ".github/workflows/nightly.yml",
        ".github/workflows/nightly-branch.yml",
        ".github/workflows/v2-sync.yml",
        ".github/dispatch-app.json",
        # Shared fixtures (tools/test_contract_fixtures.py checks them).
        "qa/fixtures/*",
        # The snapshot comment's checks (snap-comment.yml runs them).
        "devtools/h7-snap/*.py",
        # The editor definitions and the reference made from them
        # (tools/test_gen_plugin_docs.py checks it is up to date).
        "server/h7-lua/types/*",
        "docs/plugins/api.md",
        # The docs generator (h7.adam.lol/docs) and its tests, which build the
        # plugin guides and the components gallery from the repo.
        "devtools/docs/*",
        "docs/plugins/guide/*",
        "clients/tui/test/snapshots/view_gallery.txt",
        # `h7 dev` and its shims (tools/test_dev.py).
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
        "scripts/dev",
        "scripts/dev.cmd",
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
        # The plugin API v2 folder (tools/test_apis_bundle.py checks its layout),
        # and the other files that test reads: the TUI palette its Tokens must
        # cover, the plugins, settings form, HTTP limits, plugin name rule and
        # v1 rules (api.rs, store.rs, run.rs, net/tests.rs, complete.rs,
        # notify.rs, h7-notify) the API must match, and CONTRIBUTING's CI
        # table (listed above). tools/test_changes.py checks this list
        # against the test's reads.
        "apis/*",
        "clients/tui/src/view/palette.ts",
        "plugins/approvals/src/match.luau",
        "server/h7-lua/src/harness/fake.luau",
        "plugins/discord/plugin.toml",
        "plugins/dispatch/src/agent.luau",
        "plugins/working/plugin.toml",
        "plugins/worktrees/plugin.toml",
        "plugins/worktrees/src/init.luau",
        "server/h7-claude/src/complete.rs",
        "server/h7-core/src/run.rs",
        "server/h7-lua/src/api.rs",
        "server/h7-lua/src/http.rs",
        "server/h7-lua/src/settings_form.rs",
        "server/h7-lua/src/store.rs",
        "server/h7-notify/src/lib.rs",
        "server/h7-server/src/net/tests.rs",
        "server/h7-server/src/notify.rs",
        "server/h7-manifest/src/parse/names.rs",
        # The nextest config's lint (tools/test_nextest_config.py).
        ".config/nextest.toml",
        # The devbox benchmark (tools/test_devbox_bench.py). The devbox CLI is
        # tools/devbox/, above.
        "infra/devbox/bench/*",
    ],
    # h7-qa's scenarios against the real server: any server code, h7-qa,
    # fake-claude and the scenarios.
    "qa": RUST_INPUTS,
    # registry.py checks schema-2 manifests with h7-manifest and reads the plugin API version;
    # build_index.py checks plugins/registry.toml; plugin-registry/ keeps the frozen v1 indexes.
    # apis/: the manifest's service list is generated from it (design spec 12.4).
    "index": [
        "plugins/*", "plugin-registry/*", "scripts/registry.py", "devtools/registry/*", "tools/h7pkg/*",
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
        "server/plugins/host/src/manifest/gen/*",
        "protocol/rust/src/view/components.json",
        "clients/tui/src/view/components.ts",
        "clients/desktop/src/view/components.ts",
        "docs/plugins/api/*",
    ],
    # The registry test and every plugin's specs on the server and its Luau
    # runtime (h7-lua, h7-server's plugin-test): the server's crates and how
    # they build, not the dev tools and scenarios. A changed plugin's own
    # specs run in `plugins`. And the plugin API v2 type bundle (apis/),
    # checked by luau-lsp.
    "luau": [
        "server/*", "protocol/*", "crates/*",
        "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "rust-toolchain", ".cargo/*",
        "apis/*", ".github/scripts/apis_bundle.py",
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
# The 0.6.0 spike: its own Cargo workspace, excluded from the root one, so
# no CI job builds it (its devbox run is the gate). plan() drops its paths
# before matching, so its build.rs plans no release build either.
SPIKE = ["spike/*"]

# The release layer: the 0.6 end-to-end scenarios (tests/e2e-06, package
# h7-e2e) run on release pull requests with real binaries, never in the
# PR gate. plan() drops these paths like SPIKE's.
RELEASE_LAYER = ["tests/e2e-06/*"]

# Workspace crate folders, and the root manifest and lock. On a pull
# request a file here plans the 0.5 app jobs (LEGACY_KEYS) only when the
# change reaches the packages they build (`--legacy`, affected.py --touches
# h7-server,fake-claude,h7-qa,h7-snap --base: a manifest or lock change
# reaches them only when it changes what they build). Without --base,
# --touches counts every manifest and lock change, so they plan as before.
LEGACY_ZONE = ["server/*", "protocol/*", "devtools/h7-*", "devtools/fake-claude/*", "Cargo.toml", "Cargo.lock"]
LEGACY_KEYS = ("e2e", "qa", "snap", "luau")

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
    # Who reviews what: read by GitHub, not by any build or test.
    ".github/CODEOWNERS",
    # The devbox's scheduler, Terraform and NixOS flake: devbox.yml tests them.
    "infra/devbox/*",
    # Criterion benches: a standalone workspace the nightly job runs.
    "devtools/bench/*",
    # The sanitizer runs: nightly-deep.yml runs them, never a pull request.
    "devtools/sanitizers/*",
    # Bench baselines: the nightly benches compare against them (layer 2).
    "bench/*",
    # ASan/TSan suppressions and runner: nightly-deep.yml runs them.
    "devtools/sanitizers/*",
    *SPIKE,
    *RELEASE_LAYER,
]

# The jobs that run what h7-server embeds (server/h7-server/build.rs): the
# default plugins, listed in plugins/registry.toml. e2e drives their commands
# and keys (clients/tui/test/server.e2e.test.ts), and the desktop's tests and
# smoke run wait for the status plugin's segment.
SEEDED_KEYS = ("luau", "snap", "qa", "e2e", "desktop")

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
    "scripts/check-deps.py",
    "tools/test_changes.py",
    "tools/test_affected.py",
    "tools/test_junit_report.py",
    "tools/test_ci_summary.py",
]

# The macOS legs (rust, qa, snap) on a pull request: what builds, packs or
# installs H7 differently there. Not the manifests and lock: nearly every
# change edits them, and a platform-specific dependency shows as platform
# code in the diff that uses it.
MACOS_PATHS = [
    "rust-toolchain.toml",
    "rust-toolchain",
    ".cargo/*",
    "build.rs",
    "*/build.rs",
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

# Source files named for the platform (unix.rs, windows.ts, os/mod.rs), or
# under a folder so named. An edit deep inside an existing `#[cfg(unix)]`
# block, far from the cfg line, is caught here, on the push to staging
# (every leg), or for core-0.6 (no push run) on a release pull request.
PLATFORM_NAMES = re.compile(
    r"(?:^|/)(?:unix|macos|darwin|windows|platform|sys|os)(?:/(?:[^/]+/)*[^/]+)?\.(?:rs|ts|tsx|py)$",
    re.IGNORECASE,
)

# The python job's Windows leg: Python code, and the Windows shims.
PYTHON_WINDOWS = ["*.py", "*.cmd", "*.ps1", "scripts/dev", "tools/h7up/*", "tools/h7pkg/*", "devtools/dev/*"]

# Events that always run everything. A push does too, unless it is to a
# DIFF_REFS branch and the workflow listed its files (--diffed).
FULL_EVENTS = {"merge_group", "workflow_dispatch", "schedule"}

# The branches whose pushes run only what they change.
DIFF_REFS = ("refs/heads/staging", "refs/heads/v2")

# The pulls/N/files API lists at most 3000 files: more may be missing.
MAX_FILES = 3000

# The compare API (a push's files) lists at most 300.
MAX_COMPARE_FILES = 300

KEYS = [
    "rust", "tui", "sdk", "e2e", "desktop", "qa", "snap", "python", "index", "luau", "plugins", "apis", "actionlint", "build",
    "upload", "coverage", "macos", "python_windows",
]

# Not jobs: which systems some jobs' matrices include (the legs above).
LEGS = ["macos", "python_windows"]

# The jobs whose matrix includes the python_windows leg: each must read it
# (check-workflow). Any job with a macos-latest leg must read `macos`.
PYTHON_WINDOWS_JOBS = ["python"]

# Gate: which plan key says each job must run. Jobs not listed here
# (changes, report) must always succeed or be skipped.
JOB_KEYS = {
    "rust": "rust",
    "tui": "tui",
    "sdk": "sdk",
    "e2e": "e2e",
    "desktop": "desktop",
    "qa": "qa",
    "snap": "snap",
    "python": "python",
    "index": "index",
    "luau": "luau",
    "plugins": "plugins",
    "apis": "apis",
    "actionlint": "actionlint",
    "build": "build",
    "coverage": "coverage",
}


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
    """Why the change touches platform code: PLATFORM_CODE in `patch` (the
    diff's hunks), in a file of `unpatched` (no diff sent: read whole from
    `root`), or a path of `files` that matches PLATFORM_NAMES."""
    reasons = []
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


def plan(event, files, labels, ref="", defaults=(), read_by_rust=(), base="", head="", platform=(), legacy=True,
         diffed=False):
    """The plan: {key: bool} for KEYS plus `full` and `legacy`. `defaults`
    are the default plugins' names; `read_by_rust` the plugins Rust tests
    read; `base` and `head` the pull request's branches; `platform` why it
    touches platform code (platform_reasons); `legacy` whether the change
    reaches the 0.5 app's packages (affected.py --touches); `diffed` that
    `files` is a push's diff (a push without one runs everything)."""
    labels = set(labels)
    files = [f for f in files if not matches(f, SPIKE) and not matches(f, RELEASE_LAYER)]
    push = event == "push"
    if push:
        full = not (diffed and ref in DIFF_REFS) or len(files) >= MAX_COMPARE_FILES
    else:
        full = event in FULL_EVENTS or len(files) >= MAX_FILES
    full = full or "ci:full" in labels
    legacy = full or legacy
    seeded = ["plugins/registry.toml"] + [f"plugins/{name}/*" for name in defaults]
    read = seeded + [f"plugins/{name}/*" for name in read_by_rust]
    result = {}
    for key in ["rust", "tui", "sdk", "e2e", "desktop", "qa", "snap", "python", "index", "luau", "apis", "actionlint"]:
        paths = GROUPS[key] + (seeded if key in SEEDED_KEYS else []) + (read if key == "rust" else [])
        # Crates the 0.5 app does not reach do not plan its jobs.
        considered = files if legacy or key not in LEGACY_KEYS else [f for f in files if not matches(f, LEGACY_ZONE)]
        result[key] = full or any(matches(f, CI_ITSELF) or matches(f, paths) for f in considered)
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
    # Archives are uploaded except on pull requests, where `preview` asks
    # for them (h7 update --pr N fetches them).
    result["upload"] = result["build"] and (event != "pull_request" or "preview" in labels)
    # Coverage of every Rust test, after a staging push that runs them.
    result["coverage"] = push and ref == "refs/heads/staging" and result["rust"]
    # The legs: only where their job runs at all.
    # A push runs every leg of the jobs it runs: the pull request may have
    # skipped them (staging catches what the rules above miss).
    macos_reason = (
        full
        or push
        or base == "master"
        or head.startswith("release/")
        or "ci:macos" in labels
        or bool(platform)
        or any(matches(f, MACOS_PATHS) for f in files)
    )
    result["macos"] = (result["rust"] or result["qa"] or result["snap"]) and macos_reason
    result["python_windows"] = result["python"] and (
        full or push or any(matches(f, CI_ITSELF) or matches(f, PYTHON_WINDOWS) for f in files)
    )
    result["full"] = full
    result["legacy"] = legacy
    return result


def summary(result, event, files):
    lines = [
        "### CI plan",
        "",
        f"Event `{event}`, {len(files)} changed file(s)" + (", **full run**" if result["full"] else "")
        + ("" if result["legacy"] else ", the 0.5 app is not reached") + ".",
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
    for job in JOB_KEYS:
        if job not in jobs:
            problems.append(f"{job}: in JOB_KEYS but not a job of the workflow")
        elif job not in gate_needs:
            problems.append(f"{job}: gated (JOB_KEYS) but not in the ci job's needs")
    outputs = job_outputs(jobs.get("changes", []))
    for key in KEYS + ["full", "legacy"]:
        if key not in outputs:
            problems.append(f"changes: plan key `{key}` is not a job output")
    for job, lines in jobs.items():
        if any("macos-latest" in line for line in lines) and not any("needs.changes.outputs.macos" in line for line in lines):
            problems.append(f"{job}: has a macos-latest leg but does not read needs.changes.outputs.macos")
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
    p.add_argument("--root", default=str(ROOT), help="the checkout whose plugins/registry.toml lists the defaults")
    p.add_argument("--legacy", choices=["true", "false"], default="true",
                   help="whether the change reaches the 0.5 app's packages (affected.py --touches)")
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
            args.base, args.head, platform, args.legacy == "true", args.diffed,
        )
        for reason in platform[:10]:
            print(f"Platform code ({reason})", file=sys.stderr)
        for key in KEYS + ["full", "legacy"]:
            print(f"{key}={'true' if result[key] else 'false'}")
        step_summary = os.environ.get("GITHUB_STEP_SUMMARY")
        if step_summary:
            with open(step_summary, "a", encoding="utf-8") as f:
                f.write(summary(result, args.event, files))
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
    print("ci: every job that had to run passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
