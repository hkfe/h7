"""`devbox ci`: the Linux jobs of .github/workflows/ci.yml, on the devbox,
before you push.

    devbox ci [--all] [--job NAME ...] [--base REF] [--plan] [--timeout SECS]

It works out which CI jobs the change needs the way CI does
(.github/scripts/changes.py, on the files changed since the merge base
with --base, uncommitted and untracked files included), ships the working
tree like `devbox run`, and runs each job as its own devbox job, so they
take separate slots and run side by side. It prints one line per step as
the jobs go, a pass/fail table at the end, and exits 1 when a job failed.

Where the commands come from: JOBS below lists, for each job, the exact
`run:` text of each ci.yml step it runs (`ci`), and the local command when
the box needs a different one (`run`, with the reason). check_drift() reads
ci.yml and fails when a step listed here is not in ci.yml any more, or
ci.yml has a step that JOBS neither runs nor skips with a reason (SKIPPED).
tools/test_devbox.py runs that check on every change to ci.yml, and
`devbox ci` warns about drift in the tree it ships, so the two cannot
silently part.

The box is Linux: the Windows and macOS legs, the release build and the
other jobs in NOT_RUN still need GitHub CI. Standard library only."""

import importlib.util
import queue
import re
import shlex
import sys
import tempfile
import threading
from pathlib import Path

from . import DEVBOX_ERROR, DevboxError, ship

TIMEOUT_EXIT = 124
STEP_MARK = "::devbox-ci-step::"
FAIL_MARK = "::devbox-ci-fail::"
HEARTBEAT = 60.0
TAIL_LINES = 40
# Above this many changed paths, Rust tests every package (as CI does for
# a full run) instead of sending the list to the box.
MAX_FILES_SENT = 300


class Step:
    """One ci.yml step. `ci` is its `run:` text exactly as in ci.yml (a
    block scalar dedented, without the trailing newline); `run` replaces it
    on the box when given (`why` says why). `env` values are shell words,
    expanded on the box. `when` is a bash condition for steps CI runs only
    sometimes; `always` runs the step after an earlier one failed (CI's
    `if: !cancelled()`); `then` is shell run after the step in the same
    shell, to turn a step's output into the environment of the next.
    `ci_job` names the ci.yml job the step is from when it is not the
    job's own."""

    def __init__(self, name, ci, run=None, why=None, cwd=".", env=None, when=None, always=False, then=None,
                 ci_job=None):
        self.name = name
        self.ci_job = ci_job
        self.ci = ci
        self.run = run
        self.why = why
        self.cwd = cwd
        self.env = env or {}
        self.when = when
        self.always = always
        self.then = then

    def command(self):
        return self.run if self.run is not None else self.ci


class Job:
    """A job `devbox ci` runs: `group` is changes.py's plan key, `ci_job`
    the ci.yml job its steps come from, `setup` shell run first (it can
    set variables for the steps through $GITHUB_ENV). `link_target` links
    target/ to the slot's target dir, for steps that say target/debug/...;
    only where needed, since a linked target/ is not ignored by git."""

    def __init__(self, name, group, ci_job, steps, setup="", env=None, link_target=False):
        self.name = name
        self.link_target = link_target
        self.group = group
        self.ci_job = ci_job
        self.steps = steps
        self.setup = setup
        self.env = env or {}


# ci.yml's `npm ci`: the box has bun, not node. bun installs from
# package-lock.json (writing a bun.lock, removed again unless tracked).
NPM_CI = "npm ci"
BUN_INSTALL = (
    "bun install --frozen-lockfile\n"
    "git ls-files --error-unmatch bun.lock > /dev/null 2>&1 || rm -f bun.lock"
)
BUN_WHY = "the box has bun, not node and npm"

# Prebuilt tools CI installs with actions, cached per user on the box.
NEXTEST_SETUP = (
    'if ! command -v cargo-nextest > /dev/null; then\n'
    '  mkdir -p "$DEVBOX_CI_BIN"\n'
    '  curl -fsSL https://get.nexte.st/latest/linux | tar -xzf - -C "$RUNNER_TEMP"\n'
    '  mv -f "$RUNNER_TEMP/cargo-nextest" "$DEVBOX_CI_BIN/cargo-nextest"\n'
    'fi'
)
SHELLCHECK_VERSION = "v0.10.0"
SHELLCHECK_SETUP = (
    'if ! command -v shellcheck > /dev/null; then\n'
    '  mkdir -p "$DEVBOX_CI_BIN"\n'
    '  curl -fsSL "https://github.com/koalaman/shellcheck/releases/download/{v}/shellcheck-{v}.linux.x86_64.tar.xz"'
    ' | tar -xJf - -C "$RUNNER_TEMP"\n'
    '  mv -f "$RUNNER_TEMP/shellcheck-{v}/shellcheck" "$DEVBOX_CI_BIN/shellcheck"\n'
    'fi'
).format(v=SHELLCHECK_VERSION)

LOCK_DIR_RUST = (
    'echo "H7_LOCK_DIR=$RUNNER_TEMP/h7-locks-backstop" >> "$GITHUB_ENV"\n'
    'echo "H7_ARTIFACTS=$RUNNER_TEMP/h7-artifacts" >> "$GITHUB_ENV"'
)
LOCK_DIR = 'echo "H7_LOCK_DIR=$RUNNER_TEMP/h7-locks-backstop" >> "$GITHUB_ENV"'

AFFECTED = """set -euo pipefail
touch "$RUNNER_TEMP/files"
if [ "$EVENT" = pull_request ]; then
  cargo metadata --no-deps --format-version 1 > "$RUNNER_TEMP/metadata.json"
  packages="$(python3 .github/scripts/affected.py --metadata "$RUNNER_TEMP/metadata.json" --files "$RUNNER_TEMP/files")"
  mkdir -p "$RUNNER_TEMP/base"
  git show HEAD^1:Cargo.toml > "$RUNNER_TEMP/base/Cargo.toml"
  git show HEAD^1:Cargo.lock > "$RUNNER_TEMP/base/Cargo.lock"
  legacy="$(python3 .github/scripts/affected.py --metadata "$RUNNER_TEMP/metadata.json" --files "$RUNNER_TEMP/files" \\
    --touches h7-server,fake-claude,h7-qa,h7-snap --base "$RUNNER_TEMP/base")"
else
  packages=all
  legacy=true
fi
echo "packages=$packages" | tee -a "$GITHUB_OUTPUT"
echo "legacy=$legacy" | tee -a "$GITHUB_OUTPUT\""""

RUST_PACKAGES = """set -euo pipefail
packages="$AFFECTED"
if [ "$FULL" = true ] || [ "$RUST" != true ] || [ -z "$packages" ]; then packages=all; fi
echo "packages=$packages" | tee -a "$GITHUB_OUTPUT"
echo "Rust packages to test: \\`$packages\\`" >> "$GITHUB_STEP_SUMMARY\""""

CLIPPY = """if [ "$OS" = ubuntu-latest ] || [ "$PACKAGES" = all ]; then
  cargo clippy --locked --workspace --all-targets -- -D warnings
else
  read -ra pkgs <<< "$PACKAGES"
  args=()
  for pkg in "${pkgs[@]}"; do args+=(-p "$pkg"); done
  cargo clippy --locked "${args[@]}" --all-targets -- -D warnings
fi"""

PACKAGES = """read -ra pkgs <<< "$PACKAGES"
# The release layer's packages (tests/e2e-06) never run here:
# affected.py leaves them out of a package list, and `all` excludes them.
if [ "$PACKAGES" = all ]; then
  if python3 -c "" > /dev/null 2>&1; then py=python3; else py=python; fi
  args="--workspace"
  for pkg in $("$py" .github/scripts/affected.py --release-only); do args="$args --exclude $pkg"; done
else
  args="$(printf -- '-p %s ' "${pkgs[@]}")"
fi
if [ "$PACKAGES" = all ] || [[ " $PACKAGES " == *" h7-server "* ]]; then
  args="$args --features h7-server/testkit"
fi
echo "NEXTEST_PACKAGES=$args" >> "$GITHUB_ENV"
echo "Testing: $args\""""

UNIT = """read -ra args <<< "$NEXTEST_PACKAGES"
cargo nextest run --locked --profile ci-unit --no-tests=pass "${args[@]}\""""

INTEGRATION = """read -ra args <<< "$NEXTEST_PACKAGES"
cores="${NUMBER_OF_PROCESSORS:-$(getconf _NPROCESSORS_ONLN)}"
cargo nextest run --locked --profile ci-integration --no-tests=pass \\
  --test-threads "$((cores * 2))" "${args[@]}\""""
# On the box: nextest's own default, one thread per core of the whole box.
# Twice the box's 32 cores in each slot would crowd the other slots.
INTEGRATION_BOX = """read -ra args <<< "$NEXTEST_PACKAGES"
cargo nextest run --locked --profile ci-integration --no-tests=pass "${args[@]}\""""
INTEGRATION_WHY = "two threads per core is for CI's 4-core runners; the box's 32 cores are shared by its slots"

QA_BUILD = "cargo build --locked -p h7-server -p fake-claude -p h7-qa -j 2 --features h7-server/testkit"

QA_SCENARIOS = """set -o pipefail
mkdir -p "$RUNNER_TEMP/qa/kept"
# A failed scenario's folder (home, server.log, work) is kept
# here and uploaded.
export TMPDIR="$RUNNER_TEMP/qa/kept" TEMP="$RUNNER_TEMP/qa/kept" TMP="$RUNNER_TEMP/qa/kept"
target/debug/h7-qa run protocol/conformance qa/scenarios/smoke --json --keep \\
  | tee "$RUNNER_TEMP/qa/results.jsonl\""""

SNAP_COMPARE = """set +e
target/debug/h7-snap check --baseline clients/tui/snap/baselines --current "$RUNNER_TEMP/head" \\
  > "$RUNNER_TEMP/check.txt"
code=$?
set -e
cat "$RUNNER_TEMP/check.txt"
echo "code=$code" >> "$GITHUB_OUTPUT"
{
  echo "### Snapshots ($RUNNER_OS)"
  echo
  if [ "$code" -eq 0 ]; then
    echo "Every scene matches its baseline."
  else
    echo "The screens differ from \\`clients/tui/snap/baselines\\`. If the change is meant, run"
    echo "\\`npm run snap -- --update\\` in \\`clients/tui\\` (H7_SERVER set) and commit the baselines."
  fi
  echo
  echo '```'
  head -c 60000 "$RUNNER_TEMP/check.txt"
  echo '```'
} >> "$GITHUB_STEP_SUMMARY\""""

ACTIONLINT_INSTALL = """set -euo pipefail
url="https://raw.githubusercontent.com/rhysd/actionlint/v${ACTIONLINT_VERSION}/scripts/download-actionlint.bash"
bash <(curl -fsSL "$url") "$ACTIONLINT_VERSION\""""

INDEX_MANIFEST = """cargo build --locked -p h7-manifest
echo "H7_MANIFEST=$PWD/target/debug/h7-manifest" >> "$GITHUB_ENV\""""

SERVER = "$GITHUB_WORKSPACE/target/debug/h7-server"

DESKTOP_SMOKE = """mkdir -p "$H7_HOME" "$CLAUDE_CONFIG_DIR"
# A TOML literal string: a Windows path has backslashes.
echo "claude = '$FAKE_CLAUDE'" > "$H7_HOME/config.toml"
# The folder it may write its one message in.
(cd clients/desktop && node_modules/.bin/bun scripts/smoke_chat.ts)
app=clients/desktop/src-tauri/target/debug/h7-desktop
if [ "$RUNNER_OS" = Linux ]; then
  xvfb-run -a "$app" --smoke
else
  "$app" --smoke
fi"""
# The slot's one target dir (CARGO_TARGET_DIR) holds both workspaces' builds.
DESKTOP_SMOKE_LOCAL = """mkdir -p "$H7_HOME" "$CLAUDE_CONFIG_DIR"
echo "claude = '$FAKE_CLAUDE'" > "$H7_HOME/config.toml"
(cd clients/desktop && node_modules/.bin/bun scripts/smoke_chat.ts)
xvfb-run -a "${CARGO_TARGET_DIR:-clients/desktop/src-tauri/target}/debug/h7-desktop" --smoke"""
# tauri.conf.json builds the page with npm; the same build, with bun.
DESKTOP_BUILD_LOCAL = (
    "bun run build --debug --config '{\"build\":{\"beforeBuildCommand\":\"bun run build:page\"}}'"
)
# The box has them from PR #944 on. Until then the page's steps still run.
TAURI_LIBS = "pkg-config --exists webkit2gtk-4.1"

# The slot's target dir is outside the checkout (CARGO_TARGET_DIR).
MANIFEST_LOCAL = """cargo build --locked -p h7-manifest
echo "H7_MANIFEST=${CARGO_TARGET_DIR:-$PWD/target}/debug/h7-manifest" >> "$GITHUB_ENV\""""
TARGET_WHY = "the slot's target dir is outside the checkout, and a target/ link would trip test_devbox_bench"
# CI's python job checks out one commit, so tests that need history or
# the h7-manifest binary skip there. The slot has full history; build
# the binary so those tests pass instead of failing.
PYTHON_SETUP = MANIFEST_LOCAL

# ci.yml's luau steps, word for word (check_drift compares them).
LUAU_APIS = 'set -euo pipefail\npython3 .github/scripts/apis_bundle.py check\nzip="$RUNNER_TEMP/luau-lsp.zip"\ncurl -fsSL -o "$zip" \\\n  "https://github.com/JohnnyMorganz/luau-lsp/releases/download/${LUAU_LSP_VERSION}/luau-lsp-linux-x86_64.zip"\necho "$LUAU_LSP_SHA256  $zip" | sha256sum -c -\nunzip -q -o "$zip" -d "$RUNNER_TEMP/luau-lsp"\nlsp="$RUNNER_TEMP/luau-lsp/luau-lsp"\nchmod +x "$lsp"\npython3 .github/scripts/apis_bundle.py analyze "$lsp" "$RUNNER_TEMP/apis"'
LUAU_FIXTURES = 'set -euo pipefail\nread -r url sha < <(python3 -c \'import tomllib; b = tomllib.load(open("tools/plugin-toolchain.toml", "rb"))["luau-lsp"]["builds"]["linux-x86_64"]; print(b["url"], b["sha256"])\')\ncurl -fsSL -o "$RUNNER_TEMP/luau-lsp.zip" "$url"\necho "$sha  $RUNNER_TEMP/luau-lsp.zip" | sha256sum -c -\nunzip -q -o "$RUNNER_TEMP/luau-lsp.zip" -d "$RUNNER_TEMP/luau-lsp"\nlsp="$RUNNER_TEMP/luau-lsp/luau-lsp"\nchmod +x "$lsp"\ntypes=server/h7-manifest/tests/fixtures/types\nfor expected in "$types"/*/expected; do\n  case_dir="${expected%/expected}"\n  defs=(--definitions="$types/core.d.luau")\n  for file in "$expected"/*.d.luau; do\n    defs+=(--definitions="$file")\n  done\n  echo "::group::$case_dir"\n  "$lsp" analyze "${defs[@]}" "$case_dir/uses.luau"\n  echo "::endgroup::"\ndone'
LUAU_TOOLCHAIN = 'set -euo pipefail\ncargo test --locked -p h7-server --test registry --no-run\ntarget/debug/h7-server plugin tools\ncargo test --locked -p h7-server --test plugin_cmd'
LUAU_SPECS = 'set -euo pipefail\nplugins=()\nfor dir in plugins/*/; do\n  if compgen -G "${dir}tests/*.spec.luau" > /dev/null; then\n    plugins+=("${dir%/}")\n  fi\ndone\nif [ "${#plugins[@]}" -eq 0 ]; then\n  echo "No plugin has specs."\n  exit 0\nfi\ncargo test --locked -p h7-server --test registry --no-run\nfor dir in "${plugins[@]}"; do\n  echo "::group::$dir"\n  target/debug/h7-server plugin-test "$dir"\n  echo "::endgroup::"\ndone'

# ci.yml's client-parity steps, word for word (check_drift compares them).
CLIENT_PARITY = """set -o pipefail
{
  echo '### Client parity'
  echo '```'
} >> "$GITHUB_STEP_SUMMARY"
status=0
python tools/client_parity.py check 2>&1 | tee -a "$GITHUB_STEP_SUMMARY" || status=$?
echo '```' >> "$GITHUB_STEP_SUMMARY"
exit "$status\""""
CHOICE_LINT = """set -o pipefail
{
  echo '### Choice lists'
  echo '```'
} >> "$GITHUB_STEP_SUMMARY"
status=0
python tools/choice_lint.py check 2>&1 | tee -a "$GITHUB_STEP_SUMMARY" || status=$?
echo '```' >> "$GITHUB_STEP_SUMMARY"
exit "$status\""""

JOBS = [
    # The `changes` job's dependency rules: every pull request runs them.
    Job("deps", None, "changes", [
        Step("Dependency rules", "python3 scripts/check-deps.py"),
        Step("Workflow lint", "python3 .github/scripts/changes.py check-workflow .github/workflows/ci.yml"),
    ]),
    # The layer-1 testing rules: every pull request runs them.
    Job("test-rules", None, "test-rules", [
        Step("test-rules", "python3 devtools/test-rules/check.py"),
    ]),
    # The client parity ledger and the choice-list lint: every pull request runs them.
    Job("client-parity", None, "client-parity", [
        Step("Every client marks every ledger item", CLIENT_PARITY),
        Step("No hard-coded choice lists in client code", CHOICE_LINT),
    ]),
    Job("rust-lint", "rust", "rust", [
        Step("fmt", "cargo fmt --all -- --check"),
        Step("clippy", CLIPPY, env={"OS": "ubuntu-latest"}),
        Step("clippy without discord", "cargo clippy --locked -p h7-server --no-default-features -- -D warnings"),
    ]),
    Job("rust-test", "rust", "rust", [
        Step("Lock dir backstop", LOCK_DIR_RUST),
        # From the `changes` job: the packages to test.
        Step("Affected Rust packages", AFFECTED, ci_job="changes",
             env={"EVENT": '$([ "$FULL" = true ] && echo workflow_dispatch || echo pull_request)'}),
        Step("Rust packages", RUST_PACKAGES, ci_job="changes",
             env={"AFFECTED": '$(sed -n "s/^packages=//p" "$GITHUB_OUTPUT" | tail -n 1)'},
             then='echo "PACKAGES=$(sed -n "s/^packages=//p" "$GITHUB_OUTPUT" | tail -n 1)" >> "$GITHUB_ENV"\n'
                  'echo "LEGACY=$(sed -n "s/^legacy=//p" "$GITHUB_OUTPUT" | tail -n 1)" >> "$GITHUB_ENV"'),
        Step("Packages", PACKAGES),
        Step("build", "cargo build --locked -p fake-claude -p h7-server",
             when='[ "$PACKAGES" != all ] && [ "$LEGACY" = true ]'),
        # h7-backend-claude's tests/session.rs starts fake-claude.
        Step("build fake-claude", "cargo build --locked -p fake-claude",
             when='[ "$PACKAGES" != all ] && [ "$LEGACY" != true ] && [[ " $PACKAGES " == *" h7-backend-claude "* ]]'),
        Step("Unit tests", UNIT),
        Step("Integration tests", INTEGRATION, run=INTEGRATION_BOX, why=INTEGRATION_WHY, always=True),
    ], setup=NEXTEST_SETUP, env={"CARGO_TERM_COLOR": "always", "CARGO_INCREMENTAL": "0"}),
    Job("tui", "tui", "tui", [
        Step("npm ci", NPM_CI, run=BUN_INSTALL, why=BUN_WHY, cwd="clients/tui"),
        Step("typecheck", "npm run typecheck", run="bun run typecheck", why=BUN_WHY, cwd="clients/tui"),
        Step("Unit tests", '../../.github/scripts/bun-test.sh "$RUNNER_TEMP/junit" tui', cwd="clients/tui",
             env={"JOB": "tui"}),
    ]),
    Job("e2e", "e2e", "e2e", [
        Step("Lock dir backstop", LOCK_DIR),
        Step("build", "cargo build --locked -p h7-server -p fake-claude"),
        Step("npm ci", NPM_CI, run=BUN_INSTALL, why=BUN_WHY, cwd="clients/tui"),
        Step("bun test (e2e)", '../../.github/scripts/bun-test.sh "$RUNNER_TEMP/junit" e2e e2e.test',
             cwd="clients/tui", env={
                 "H7_SERVER": SERVER, "H7_HOME": "$RUNNER_TEMP/h7-home", "JOB": "e2e",
                 "NO_SKIPS": "1", "SNAP_OUT": "$RUNNER_TEMP/snap",
             }),
    ], env={"CARGO_TERM_COLOR": "always", "CARGO_INCREMENTAL": "0"}, link_target=True),
    Job("desktop", "desktop", "desktop", [
        Step("Lock dir backstop", LOCK_DIR),
        Step("npm ci", NPM_CI, run=BUN_INSTALL, why=BUN_WHY, cwd="clients/desktop"),
        Step("typecheck", "npm run typecheck", run="bun run typecheck", why=BUN_WHY, cwd="clients/desktop"),
        Step("build the server", "cargo build --locked -p h7-server -p fake-claude"),
        Step("bun test", '../../.github/scripts/bun-test.sh "$RUNNER_TEMP/junit" desktop', cwd="clients/desktop",
             env={"H7_SERVER": SERVER, "H7_HOME": "$RUNNER_TEMP/h7-home", "JOB": "desktop", "NO_SKIPS": "1"}),
        Step("Page build", "npm run build:page", run="bun run build:page", why=BUN_WHY, cwd="clients/desktop"),
        Step("fmt", "cargo fmt -- --check", cwd="clients/desktop/src-tauri"),
        Step("clippy", "cargo clippy --locked --all-targets -- -D warnings", cwd="clients/desktop/src-tauri",
             when=TAURI_LIBS),
        Step("cargo test", "cargo test --locked", cwd="clients/desktop/src-tauri", when=TAURI_LIBS,
             env={"H7_SERVER": SERVER, "H7_HOME": "$RUNNER_TEMP/h7-home"}),
        Step("Build the app", "npm run build -- --debug", run=DESKTOP_BUILD_LOCAL, why=BUN_WHY,
             cwd="clients/desktop", when=TAURI_LIBS),
        Step("Smoke test", DESKTOP_SMOKE, run=DESKTOP_SMOKE_LOCAL,
             why="the slot's target dir is outside the checkout",
             when=TAURI_LIBS + " && command -v xvfb-run", env={
                 "H7_SERVER": SERVER, "FAKE_CLAUDE": "$GITHUB_WORKSPACE/target/debug/fake-claude",
                 "H7_HOME": "$RUNNER_TEMP/h7-smoke/home", "CLAUDE_CONFIG_DIR": "$RUNNER_TEMP/h7-smoke/claude",
             }),
    ], env={"CARGO_TERM_COLOR": "always", "CARGO_INCREMENTAL": "0"}, link_target=True),
    Job("qa", "qa", "qa", [
        Step("build", QA_BUILD,
             run="cargo build --locked -p h7-server -p fake-claude -p h7-qa --features h7-server/testkit",
             why="the box's slot has 6 cargo jobs; -j 2 is for CI's small runners"),
        Step("Scenarios", QA_SCENARIOS, env={"H7_HOME": "$RUNNER_TEMP/h7-home"}),
        Step("Goldens", 'target/debug/h7-qa golden qa/golden --check --repeat 2 --out "$RUNNER_TEMP/qa/golden-v1"',
             env={"H7_HOME": "$RUNNER_TEMP/h7-home"}, always=True),
    ], env={"CARGO_TERM_COLOR": "always", "CARGO_INCREMENTAL": "0"}, link_target=True),
    Job("snap", "snap", "snap", [
        Step("build", "cargo build --locked -p h7-server -p fake-claude -p h7-snap --features h7-server/testkit"),
        Step("npm ci", NPM_CI, run=BUN_INSTALL, why=BUN_WHY, cwd="clients/tui"),
        Step("Draw the scenes", 'node_modules/.bin/bun snap/run.ts --out "$RUNNER_TEMP/head" --repeat 2',
             cwd="clients/tui", env={"H7_SERVER": SERVER, "H7_HOME": "$RUNNER_TEMP/h7-home"}),
        Step("Compare with the baselines", SNAP_COMPARE),
        Step("The scenes match their baselines", 'test "$CODE" = 0',
             env={"CODE": '$(sed -n "s/^code=//p" "$GITHUB_OUTPUT" | tail -n 1)'}),
        Step("Goldens", 'node_modules/.bin/bun snap/golden.ts --repeat 2 --out "$RUNNER_TEMP/golden-snap"',
             cwd="clients/tui", env={"H7_SERVER": SERVER, "H7_HOME": "$RUNNER_TEMP/h7-home"}, always=True),
    ], env={"CARGO_TERM_COLOR": "always", "CARGO_INCREMENTAL": "0"}, link_target=True),
    # CI runs the first five on the oldest Python (3.10 on Linux, 3.9 on
    # Windows); the box has 3.12, so those versions stay CI's to check.
    Job("python", "python", "python", [
        Step("h7up", "python -m unittest discover -s tools/h7up -t tools -v"),
        Step("drift", 'python -m unittest discover -s devtools/drift -p "test_*.py" -v'),
        Step("test-rules", 'python -m unittest discover -s devtools/test-rules -p "test_*.py" -v'),
        Step("The docs generator on the oldest Python", "python -m unittest discover -s devtools/docs -t devtools/docs -v"),
        Step("The plugin handler on the oldest Python, without tomllib",
             'python -m unittest discover -s tools/h7pkg -t tools -p "test_oldest.py" -v'),
        Step("tools", "python -m unittest discover -s tools -v"),
        Step("apigen (the generator over apis/; Python 3.11+)",
             "python -m unittest discover -s devtools/apigen/tests -t devtools/apigen -v"),
        Step("devtools (the snapshot comment's checks)",
             'python -m unittest discover -s devtools/h7-snap -p "test_*.py" -v'),
    ], setup=PYTHON_SETUP, env={"PYTHONDONTWRITEBYTECODE": "1"}),
    Job("actionlint", "actionlint", "actionlint", [
        Step("Install actionlint", ACTIONLINT_INSTALL),
        Step("Run actionlint", "./actionlint -color"),
    ], setup=SHELLCHECK_SETUP, env={"ACTIONLINT_VERSION": "1.7.12"}),
    Job("index", "index", "index", [
        Step("The manifest checker", INDEX_MANIFEST, run=MANIFEST_LOCAL, why=TARGET_WHY),
        Step("Registry index, names and dependencies", "python scripts/registry.py check --verify-history"),
        Step("registry.toml and plugins/index.json", "python devtools/registry/build_index.py check"),
        Step("Install handler and dispatch bot tests", "python -m unittest discover -s tools -v"),
    ], env={"PYTHONDONTWRITEBYTECODE": "1", "CARGO_TERM_COLOR": "always", "CARGO_INCREMENTAL": "0"}),
    Job("luau", "luau", "luau", [
        Step("The apis/ type bundle", LUAU_APIS),
        Step("The generated type fixtures", LUAU_FIXTURES, always=True),
        Step("The registry's seeded plugins", "cargo test --locked -p h7-server --test registry", always=True),
        Step("Every plugin's specs", LUAU_SPECS, always=True),
        Step("Plugin check with the real tools", LUAU_TOOLCHAIN, always=True,
             env={"H7_HOME": "$RUNNER_TEMP/h7-tools-home", "H7_TEST_TOOLS": "$RUNNER_TEMP/h7-tools-home/tools"}),
        Step("Every plugin passes h7 plugin check", "target/debug/h7-server plugin-check plugins/*/", always=True,
             env={"H7_HOME": "$RUNNER_TEMP/h7-tools-home"}),
    ], env={"CARGO_TERM_COLOR": "always", "CARGO_INCREMENTAL": "0",
            "LUAU_LSP_VERSION": "1.71.0",
            "LUAU_LSP_SHA256": "8da6ed202c577bca5907ba40d43eb8f50c8807f427a866622c8831fdc11418c2"},
        link_target=True),
    Job("apis", "apis", "apis", [
        Step("Generated files are up to date", "python devtools/apigen/gen.py --check"),
    ], env={"PYTHONDONTWRITEBYTECODE": "1"}),
]

JOB_NAMES = [job.name for job in JOBS]
BY_NAME = {job.name: job for job in JOBS}

KILL_SERVERS = """if [ "$RUNNER_OS" = Windows ]; then
  taskkill //F //IM h7-server.exe //T 2>/dev/null || true
  taskkill //F //IM fake-claude.exe //T 2>/dev/null || true
else
  pkill -9 -x h7-server || true
  pkill -9 -x fake-claude || true
fi"""
KILL_WHY = "it kills by name, which on the shared box would stop other slots' servers; the tests stop their own"
INSTALLERS_WHY = "the box's glibc is newer than the users', and its programs name NixOS's own loader: no installer for them"

# ci.yml steps of the jobs above that `devbox ci` does not run, matched by
# their first line, and why.
SKIPPED = {
    "changes": [
        ("set -euo pipefail\n# A rename counts for both paths.", "devbox ci lists the changed files with git"),
        ("set -euo pipefail\n: > \"$RUNNER_TEMP/labels\"", "a push's files from GitHub; devbox ci lists them with git"),
        ("set -euo pipefail\ntouch \"$RUNNER_TEMP/files\" \"$RUNNER_TEMP/labels\"", "devbox ci plans with changes.py itself"),
    ],
    "rust": [
        ("cargo build --locked -p h7-server -p fake-claude\ncargo build --locked -p h7-server -p fake-claude -p h7-qa",
         "it fills GitHub's Rust cache on staging pushes; the box has its own"),
        ("mkdir -p junit", "flaky and timing reports for GitHub"),
        ("if python3 -c \"\" > /dev/null 2>&1; then py=python3; else py=python; fi\n\"$py\" .github/scripts/ci_summary.py",
         "a failure summary for GitHub; the failing output is in the job log"),
    ],
    # The Windows leg's tools/ step without h7up (it ran on the oldest
    # Python); the box runs the Linux leg's whole tools/ step.
    "python": [("modules=(tools/test_*.py)", "the Windows leg's split of tools/; the box is Linux")],
    "e2e": [(KILL_SERVERS, KILL_WHY)],
    "desktop": [
        ("sudo apt-get update", "the box's NixOS configuration has the packages (infra/devbox/nixos)"),
        ('if [ "$WANT" != true ]', INSTALLERS_WHY),
        ('npm run package -- --out "$RUNNER_TEMP/installers"\n', INSTALLERS_WHY),
        ('npm run package:check -- --folder "$RUNNER_TEMP/installers"\n', INSTALLERS_WHY),
        (KILL_SERVERS, KILL_WHY),
    ],
    "qa": [
        ("if python3 -c \"\" > /dev/null 2>&1; then py=python3; else py=python; fi\n\"$py\" - \"$RUNNER_TEMP/qa/results.jsonl\"",
         "a failure summary for GitHub; the scenario output is in the job log"),
        (KILL_SERVERS, KILL_WHY),
    ],
    "snap": [
        ('base="$RUNNER_TEMP/base"', "pictures for the pull request comment (snap-comment.yml)"),
        (KILL_SERVERS, KILL_WHY),
    ],
    "apis": [
        ("python devtools/apigen/gen.py semver --base HEAD^1",
         "it compares with HEAD^1, the base only in CI's merge commit of a pull request"),
    ],
}

# What only GitHub CI checks: say so, so nobody takes a local pass for all of CI.
NOT_RUN = [
    ("rust, qa, snap (windows, macos)", "the box is Linux"),
    ("tui, e2e, python (windows)", "the box is Linux"),
    ("desktop (windows, macos)", "the box is Linux"),
    ("desktop's clippy, cargo test and app build", "skipped while the box lacks Tauri's libraries (webkit2gtk-4.1)"),
    ("desktop's smoke test", "skipped while the box lacks those or xvfb-run"),
    ("desktop's installers", "they are built and tried on the systems they are for"),
    ("python on its oldest versions", "CI's first five python steps use 3.10 (3.9 on Windows); the box has 3.12"),
    ("build", "release archives for every target (build.yml)"),
    ("coverage", "staging pushes only"),
    ("report, ci", "GitHub bookkeeping: the flaky-test comment and the gate"),
    ("plugins", "plugins.yml's publish gates read the pull request's files and reviews"),
    ("apis semver", "it needs CI's merge commit, whose first parent is the base"),
    ("sdk", "GitHub ci gates sdk/ts (scripts/check.sh); the devbox is manual-only"),
]
# ci.yml jobs with no counterpart in JOBS, on purpose.
NOT_RUN_JOBS = {"build", "coverage", "report", "ci", "plugins", "sdk"}


# ---------------------------------------------------------------- ci.yml

_JOB = re.compile(r"^  ([A-Za-z0-9_-]+):\s*$")
_RUN = re.compile(r"^(\s*)(- )?run:\s*(.*?)\s*$")


def run_steps(text):
    """{job: [run text, ...]} from a workflow file: each `run:` value in
    order, block scalars dedented and without the trailing newline. It
    reads the plain layout ci.yml uses (two-space indents, `run: |` blocks),
    not all of YAML."""
    jobs = {}
    current = None
    in_jobs = False
    lines = text.splitlines()
    i = 0
    while i < len(lines):
        line = lines[i]
        i += 1
        if line.startswith("jobs:"):
            in_jobs = True
            continue
        if not in_jobs:
            continue
        if line and not line.startswith(" ") and not line.startswith("#"):
            in_jobs = False
            current = None
            continue
        found = _JOB.match(line)
        if found:
            current = found.group(1)
            jobs[current] = []
            continue
        found = _RUN.match(line)
        if not found or current is None:
            continue
        indent = len(found.group(1)) + (2 if found.group(2) else 0)
        value = found.group(3)
        if not value:
            continue  # a mapping (`defaults: run: shell: bash`), not a step
        if value[:1] in ("|", ">"):
            block = []
            while i < len(lines):
                nxt = lines[i]
                if nxt.strip() and len(nxt) - len(nxt.lstrip(" ")) <= indent:
                    break
                block.append(nxt)
                i += 1
            while block and not block[-1].strip():
                block.pop()
            depth = min((len(b) - len(b.lstrip(" ")) for b in block if b.strip()), default=0)
            jobs[current].append("\n".join(b[depth:] for b in block))
        else:
            if len(value) >= 2 and value[0] == value[-1] and value[0] in "'\"":
                value = value[1:-1]
            jobs[current].append(value)
    return jobs


def check_drift(ci_text):
    """What differs between JOBS/SKIPPED and ci.yml: empty when they agree."""
    steps = run_steps(ci_text)
    problems = []
    used = {}
    for job in JOBS:
        for step in job.steps:
            ci_job = step.ci_job or job.ci_job
            known = steps.get(ci_job)
            if known is None:
                problems.append("ci.yml has no job %r (devbox ci job %s)" % (ci_job, job.name))
                continue
            if step.ci not in known:
                problems.append("%s: step %r is not in ci.yml's %s job any more" % (job.name, step.name, ci_job))
            used.setdefault(ci_job, set()).add(step.ci)
    for ci_job, texts in sorted(steps.items()):
        if ci_job in NOT_RUN_JOBS:
            continue
        if ci_job not in used:
            problems.append("ci.yml job %r is unknown to devbox ci (add it to JOBS, or to NOT_RUN_JOBS)" % ci_job)
            continue
        skipped = SKIPPED.get(ci_job, [])
        for text in texts:
            if text in used[ci_job] or any(text.startswith(prefix) for prefix, _ in skipped):
                continue
            first = text.splitlines()[0] if text else ""
            problems.append("ci.yml %s step %r is neither run nor skipped by devbox ci" % (ci_job, first))
    for ci_job, skipped in sorted(SKIPPED.items()):
        for prefix, _ in skipped:
            if not any(t.startswith(prefix) for t in steps.get(ci_job, [])):
                problems.append("%s: skipped step %r is not in ci.yml any more" % (ci_job, prefix.splitlines()[0]))
    return problems


# ---------------------------------------------------------------- planning

def load_changes(root):
    """The tree's own .github/scripts/changes.py, so the plan follows the
    rules of the code being tested."""
    path = Path(root) / ".github" / "scripts" / "changes.py"
    if not path.is_file():
        raise DevboxError("%s is missing: devbox ci needs the tree's changes.py" % path)
    spec = importlib.util.spec_from_file_location("devbox_ci_changes", str(path))
    module = importlib.util.module_from_spec(spec)
    # No __pycache__ in the tree: it would count as a changed file.
    saved, sys.dont_write_bytecode = sys.dont_write_bytecode, True
    try:
        spec.loader.exec_module(module)
    finally:
        sys.dont_write_bytecode = saved
    return module


def _lines(result):
    return [line.strip() for line in result.stdout.decode("utf-8", "replace").splitlines() if line.strip()]


def pick_base(root, base=None):
    """(name, merge-base sha). With no --base: the nearest of origin/staging,
    origin/master and origin/v<N> (fewest commits from the merge base to
    HEAD), so a branch of v2 is compared with v2."""
    if base:
        candidates = [base]
    else:
        refs = _lines(ship.git(root, ["for-each-ref", "--format=%(refname:short)", "refs/remotes/origin"]))
        candidates = [r for r in refs if r in ("origin/staging", "origin/master") or re.match(r"^origin/v\d+$", r)]
        candidates.sort(key=lambda r: (r != "origin/staging", r))
        if not candidates:
            raise DevboxError("no origin/staging or origin/master to compare with: pass --base REF (or --all)")
    best = None
    for ref in candidates:
        found = ship.git(root, ["merge-base", "HEAD", ref], check=False)
        if found.returncode != 0:
            if base:
                raise DevboxError("cannot find a merge base of HEAD and %s" % ref)
            continue
        sha = _lines(found)[0]
        distance = int(_lines(ship.git(root, ["rev-list", "--count", sha + "..HEAD"]))[0])
        if best is None or distance < best[2]:
            best = (ref, sha, distance)
    if best is None:
        raise DevboxError("HEAD shares no history with %s: pass --base REF (or --all)" % ", ".join(candidates))
    return best[0], best[1]


def changed_files(root, merge_base):
    """Paths changed since `merge_base`: commits, uncommitted changes and
    untracked files (.gitignore respected). A rename counts for both paths."""
    files = _lines(ship.git(root, ["diff", "--name-only", "--no-renames", merge_base]))
    files += _lines(ship.git(root, ["ls-files", "--others", "--exclude-standard"]))
    return sorted(set(files))


def plan(changes, files, run_all=False, only=None):
    """(jobs to run, changes.py's plan). `only` (job names) wins over the plan."""
    result = changes.plan("workflow_dispatch" if run_all else "pull_request", files, [])
    if only:
        return [BY_NAME[name] for name in JOB_NAMES if name in only], result
    return [job for job in JOBS if job.group is None or result.get(job.group)], result


# ---------------------------------------------------------------- the box side

def _export(name, value):
    return "export %s=\"%s\"" % (name, value)


def job_script(job, files=None, full=False, rust=False):
    """The bash script one job runs on the box, from the checkout's root."""
    out = [
        "# devbox ci job: %s" % job.name,
        "set -u",
        'export GITHUB_WORKSPACE="$PWD" CI=true RUNNER_OS=Linux PYTHONUNBUFFERED=1',
        'export RUNNER_TEMP="$(mktemp -d "${TMPDIR:-/tmp}/devbox-ci.XXXXXX")"',
        "trap 'rm -rf \"$RUNNER_TEMP\"' EXIT",
        'export GITHUB_ENV="$RUNNER_TEMP/env" GITHUB_OUTPUT="$RUNNER_TEMP/output" GITHUB_STEP_SUMMARY="$RUNNER_TEMP/summary"',
        ': > "$GITHUB_ENV"; : > "$GITHUB_OUTPUT"; : > "$GITHUB_STEP_SUMMARY"',
        'export DEVBOX_CI_BIN="$HOME/.cache/h7-devbox-ci/bin"',
        # setup-python's 3.12 is `python` and `python3`.
        'mkdir -p "$RUNNER_TEMP/bin"',
        'if command -v python3.12 > /dev/null; then',
        '  ln -s "$(command -v python3.12)" "$RUNNER_TEMP/bin/python"',
        '  ln -s "$(command -v python3.12)" "$RUNNER_TEMP/bin/python3"',
        'fi',
        'export PATH="$RUNNER_TEMP/bin:$DEVBOX_CI_BIN:$PATH"',
        _export("FULL", "true" if full else "false"),
        _export("RUST", "true" if rust else "false"),
    ]
    if job.link_target:
        # CI's steps say target/debug/...; the slot's target dir is elsewhere.
        out.append('if [ -n "${CARGO_TARGET_DIR:-}" ] && [ ! -e target ]; then ln -s "$CARGO_TARGET_DIR" target; fi')
    for name, value in sorted(job.env.items()):
        out.append(_export(name, value))
    out.append(": > \"$RUNNER_TEMP/files\"")
    if files:
        out.append("cat > \"$RUNNER_TEMP/files\" <<'DEVBOX_CI_FILES'")
        out.extend(files)
        out.append("DEVBOX_CI_FILES")
    out.append("""
devbox_ci_env() {
  while IFS= read -r line; do
    case "$line" in *=*) export "$line" ;; esac
  done < "$GITHUB_ENV"
  : > "$GITHUB_ENV"
}
failed=0
devbox_ci_step() {
  local index="$1" name="$2" cwd="$3" when="$4" always="$5" cmd="$6"
  if [ "$failed" != 0 ] && [ "$always" != 1 ]; then
    echo "%(step)s $index skip $name"
    return 0
  fi
  if [ -n "$when" ] && ! bash -c "$when"; then
    echo "%(step)s $index skip $name"
    return 0
  fi
  echo "%(step)s $index run $name"
  (cd "$cwd" && bash --noprofile --norc -eo pipefail -c "$cmd")
  local code=$?
  devbox_ci_env
  if [ "$code" != 0 ]; then
    echo "%(fail)s $index $code $name"
    failed=$code
  fi
}""" % {"step": STEP_MARK, "fail": FAIL_MARK})
    if job.setup:
        out.append('echo "%s 0 run setup"' % STEP_MARK)
        out.append("if ! (set -eo pipefail\n%s\n); then echo \"%s 0 1 setup\"; exit 1; fi" % (job.setup, FAIL_MARK))
        out.append("devbox_ci_env")
    total = len(job.steps)
    for index, step in enumerate(job.steps, 1):
        body = []
        for name, value in sorted(step.env.items()):
            body.append(_export(name, value))
        body.append(step.command())
        if step.then:
            body.append(step.then)
        out.append("devbox_ci_step %s %s %s %s %s %s" % (
            shlex.quote("%d/%d" % (index, total)), shlex.quote(step.name), shlex.quote(step.cwd),
            shlex.quote(step.when or ""), "1" if step.always else "0", shlex.quote("\n".join(body)),
        ))
    out.append('exit "$failed"')
    return "\n".join(out) + "\n"


# ---------------------------------------------------------------- running

class JobState:
    def __init__(self, job, log_path):
        self.job = job
        self.log_path = log_path
        self.step = "queued"
        self.failed_steps = []
        self.code = None
        self.started = None
        self.running = None  # when the box started its first step
        self.ended = None
        self.devbox_id = None


class Sink:
    """The job's `deps.out` and `deps.err`: writes everything to its log
    and turns the markers and the `devbox: job` line into events."""

    def __init__(self, state, events):
        self.state = state
        self.events = events
        self.log = open(str(state.log_path), "wb")
        self._partial = b""
        self.lock = threading.Lock()

    def write(self, data):
        if isinstance(data, str):
            data = data.encode("utf-8", "replace")
        with self.lock:
            self.log.write(data)
            data = self._partial + data
            lines = data.split(b"\n")
            self._partial = lines.pop()
            for line in lines:
                self._line(line.decode("utf-8", "replace").rstrip("\r"))

    def _line(self, text):
        if text.startswith("devbox: job ") and self.state.devbox_id is None:
            self.state.devbox_id = text[len("devbox: job "):].strip()
            self.events.put(("started", self.state, self.state.devbox_id))
        elif text.startswith("devbox: queued") and self.state.step.startswith("queued"):
            self.state.step = text[len("devbox: "):].strip()
        elif text.startswith(STEP_MARK):
            parts = text[len(STEP_MARK):].strip().split(" ", 2)
            if len(parts) == 3:
                index, what, name = parts
                if what == "run":
                    self.state.step = "%s %s" % (index, name)
                self.events.put(("step", self.state, (index, what, name)))
        elif text.startswith(FAIL_MARK):
            parts = text[len(FAIL_MARK):].strip().split(" ", 2)
            if len(parts) == 3:
                self.state.failed_steps.append("%s (exit %s)" % (parts[2], parts[1]))
                self.events.put(("failed-step", self.state, parts))

    def flush(self):
        with self.lock:
            self.log.flush()

    def close(self):
        with self.lock:
            if self._partial:
                self._line(self._partial.decode("utf-8", "replace"))
                self._partial = b""
            self.log.close()


class JobDeps:
    """The slice of Deps a Remote uses, with the job's log as its output."""

    def __init__(self, deps, sink):
        self.ssh = deps.ssh
        self.out = sink
        self.err = sink


def _fmt_time(seconds):
    seconds = int(seconds)
    return "%dm%02ds" % (seconds // 60, seconds % 60) if seconds >= 60 else "%ds" % seconds


# Lines worth showing from a failed job's log, whatever scrolled past.
KEY_LINE = re.compile(
    r"^(FAIL|ERROR)[: ]|^error(\[E\d+\])?:|panicked at|^test .* \.\.\. FAILED|^\s+FAIL \[|"
    r"^\(fail\)|^AssertionError|^::error|^Diff in |^FAILED"
)
MAX_KEY_LINES = 25


def tail(path, count=TAIL_LINES):
    """(key lines, last lines) of a job log, without the step markers."""
    try:
        text = Path(path).read_bytes().decode("utf-8", "replace")
    except OSError:
        return [], []
    lines = [line for line in text.splitlines() if not line.startswith((STEP_MARK, FAIL_MARK))]
    key = [line for line in lines if KEY_LINE.search(line)]
    return key[:MAX_KEY_LINES], lines[-count:]


def run_jobs(box, shipment, jobs, scripts, args, deps, log_dir):
    """Run every job as its own devbox job, in parallel; returns the states."""
    events = queue.Queue()
    states = []
    threads = []

    def say(text):
        deps.err.write("devbox ci: %s\n" % text)
        deps.err.flush()

    for job in jobs:
        state = JobState(job, log_dir / ("%s.log" % job.name))
        states.append(state)
        sink = Sink(state, events)
        remote = type(box)(box.target, JobDeps(deps, sink))

        def work(state=state, sink=sink, remote=remote, job=job):
            state.started = deps.clock()
            try:
                state.code = remote.run_job(shipment, ["bash", "-c", scripts[job.name]], timeout=args.timeout)
            except DevboxError as error:
                sink.write("devbox: %s\n" % error)
                state.code = DEVBOX_ERROR
            except Exception as error:  # noqa: BLE001 - one job's crash must not hang the rest
                sink.write("devbox ci: %r\n" % error)
                state.code = DEVBOX_ERROR
            finally:
                state.ended = deps.clock()
                sink.close()
                events.put(("done", state, state.code))

        thread = threading.Thread(target=work, daemon=True)
        threads.append(thread)
        thread.start()

    pending = len(states)
    last_beat = deps.clock()
    while pending:
        try:
            kind, state, info = events.get(timeout=1.0)
        except queue.Empty:
            if deps.clock() - last_beat >= HEARTBEAT:
                last_beat = deps.clock()
                running = ["%s (%s, %s)" % (s.job.name, s.step, _fmt_time(deps.clock() - s.started))
                           for s in states if s.ended is None and s.started is not None]
                if running:
                    say("still running: " + "; ".join(running))
            continue
        name = state.job.name
        if kind in ("step", "failed-step") and state.running is None:
            state.running = deps.clock()
        if kind == "started":
            say("%-10s started on the box, job %s" % (name, info))
        elif kind == "step" and info[1] == "run":
            say("%-10s %s %s" % (name, info[0], info[2]))
        elif kind == "failed-step":
            say("%-10s FAILED step %s (exit %s)" % (name, info[2], info[1]))
        elif kind == "done":
            pending -= 1
            verdict = "passed" if info == 0 else ("TIMED OUT" if info == TIMEOUT_EXIT else "FAILED (exit %s)" % info)
            ran, queued = durations(state)
            say("%-10s %s in %s (queued %s)" % (name, verdict, ran, queued))
    for thread in threads:
        thread.join()
    return states


def durations(state):
    """(time running, time queued) as text."""
    if state.ended is None or state.started is None:
        return "-", "-"
    running = state.running if state.running is not None else state.ended
    return _fmt_time(state.ended - running), _fmt_time(running - state.started)


def table(states):
    rows = [("job", "result", "ran", "queued", "failed steps")]
    for state in states:
        if state.code == 0:
            result = "pass"
        elif state.code == TIMEOUT_EXIT:
            result = "TIMEOUT"
        elif state.code == DEVBOX_ERROR:
            result = "DEVBOX ERROR"
        else:
            result = "FAIL"
        ran, queued = durations(state)
        rows.append((state.job.name, result, ran, queued, ", ".join(state.failed_steps) or "-"))
    widths = [max(len(row[i]) for row in rows) for i in range(4)]
    lines = []
    for row in rows:
        lines.append("  ".join(row[i].ljust(widths[i]) for i in range(4)) + "  " + row[4])
    return "\n".join(lines)


def cmd_ci(args, deps, bring_up, config, remote_mod):
    def say(text):
        deps.err.write("devbox ci: %s\n" % text)
        deps.err.flush()

    found = ship.git(deps.cwd, ["rev-parse", "--show-toplevel"], check=False)
    if found.returncode != 0:
        say("%s is not in a git repository" % deps.cwd)
        return DEVBOX_ERROR
    root = Path(_lines(found)[0])
    unknown = [name for name in (args.job or []) if name not in BY_NAME]
    if unknown:
        say("unknown job %s; the jobs are: %s" % (", ".join(unknown), ", ".join(JOB_NAMES)))
        return 2

    ci_yml = root / ".github" / "workflows" / "ci.yml"
    if ci_yml.is_file():
        for problem in check_drift(ci_yml.read_text(encoding="utf-8")):
            say("warning: %s" % problem)

    changes = load_changes(root)
    if args.all:
        files = []
        say("--all: every Linux job")
    else:
        base_name, merge_base = pick_base(root, args.base)
        files = changed_files(root, merge_base)
        say("%d changed file(s) since %s (merge base %s)" % (len(files), base_name, merge_base[:10]))
    jobs, result = plan(changes, files, run_all=args.all, only=args.job)
    full = bool(result.get("full")) or len(files) > MAX_FILES_SENT
    if args.job:
        say("jobs (--job): %s" % ", ".join(job.name for job in jobs))
    else:
        say("jobs: %s" % ", ".join(job.name for job in jobs))
        skipped = [job.name for job in JOBS if job not in jobs]
        if skipped:
            say("not needed by this change: %s" % ", ".join(skipped))
    say("not run here, GitHub CI still covers them:")
    for what, why in NOT_RUN:
        say("  %s: %s" % (what, why))
    if args.plan:
        return 0

    scripts = {job.name: job_script(job, files=None if full else files, full=full,
                                    rust=bool(result.get("rust"))) for job in jobs}
    shipment = ship.prepare(root)
    for job in jobs:
        # A patch too big for the command line fails here, before the box wakes.
        remote_mod.job_argv(shipment, ["bash", "-c", scripts[job.name]], timeout=args.timeout)
    try:
        cfg = config.load(deps)
        box = remote_mod.Remote(cfg.get("tailscale_host"), deps)
        if not box.reachable():
            box = bring_up(cfg, deps)
    except DevboxError as error:
        say(str(error))
        return DEVBOX_ERROR

    log_dir = Path(tempfile.mkdtemp(prefix="devbox-ci-"))
    say("%d job(s) in parallel; logs in %s" % (len(jobs), log_dir))
    states = run_jobs(box, shipment, jobs, scripts, args, deps, log_dir)

    failed = [s for s in states if s.code != 0]
    for state in failed:
        key, last = tail(state.log_path)
        if key:
            say("--- %s: failures found in %s" % (state.job.name, state.log_path))
            for line in key:
                deps.err.write("  %s\n" % line)
        say("--- %s: last lines of %s" % (state.job.name, state.log_path))
        for line in last:
            deps.err.write("  %s\n" % line)
    deps.err.flush()
    report = "\n" + table(states) + "\n"
    if failed:
        report += "\n%d of %d job(s) failed. Logs: %s\n" % (len(failed), len(states), log_dir)
    else:
        report += "\nevery job passed (%d). GitHub CI still runs Windows, macOS and the release build.\n" % len(states)
    deps.out.write(report.encode("utf-8"))
    deps.out.flush()
    if not failed:
        return 0
    if all(s.code == DEVBOX_ERROR for s in failed):
        return DEVBOX_ERROR
    return 1


def add_parser(sub, func):
    ci = sub.add_parser(
        "ci",
        help="run the Linux CI jobs this change needs on the box (before you push)",
        description="Run the Linux jobs of ci.yml that the change needs, each in its own devbox slot.",
    )
    ci.add_argument("--all", action="store_true", help="run every Linux job, whatever changed")
    ci.add_argument("--job", action="append", metavar="NAME",
                    help="run only this job (repeatable): " + ", ".join(JOB_NAMES))
    ci.add_argument("--base", metavar="REF",
                    help="compare with this ref (default: the nearest of origin/staging, origin/master, origin/vN)")
    ci.add_argument("--plan", action="store_true", help="print the plan and stop")
    ci.add_argument("--timeout", type=int, default=2400, help="kill each job after this many seconds (default 2400)")
    ci.set_defaults(func=func)
    return ci


if __name__ == "__main__":  # pragma: no cover
    sys.exit("run it as: python -m devbox ci")
