# Devbox onboarding

> **Manual testing only (26 December 2026).** The devbox is for the
> owner's manual testing. Agents and CI never submit jobs to it. The test
> gate is GitHub `ci`; see
> [docs/contributing/testing.md](../../docs/contributing/testing.md).

The devbox is `h7-devbox`, an Azure VM (32 cores, 128 GB, NixOS) that
builds and tests H7 for you. You send it a command over Tailscale and
the output streams back:

```sh
devbox run -- cargo test -p h7-server
```

Three steps: **get access** (once, about 5 minutes, then wait for the
owner), **set up** (about 5 minutes), **use it**. This guide is for
contributors and coding agents. The owner's side is in
[ADMIN.md](ADMIN.md); the design is in [README.md](README.md).

## 1. Get access (one time)

You need two things from the owner: your Tailscale login allowed to reach
the box, and the box's start/stop secret encrypted to your age key. Send
the owner **your Tailscale login** and **your age public key**.

**a. Tailscale.** Install it, sign in, and accept the owner's invite to
the `hkfe.github` tailnet.

| Windows (PowerShell) | macOS | Linux |
| --- | --- | --- |
| `winget install Tailscale.Tailscale` | `brew install --cask tailscale` | `curl -fsSL https://tailscale.com/install.sh \| sh` |
| sign in from the tray icon | sign in from the menu bar | `sudo tailscale up` |

Your login is shown in the Tailscale menu, or by `tailscale status`, on
the line for this device. It looks like `name@github` or an email address.

**b. An age key.** You need age 1.3 or newer (`age --version`), for its
post-quantum keys (`age1pq1...`), the kind the owner uses.

Windows (PowerShell):

```powershell
winget install FiloSottile.age
# open a new terminal, then:
New-Item -ItemType Directory -Force "$env:APPDATA\sops\age" | Out-Null
age-keygen -pq -o "$env:APPDATA\sops\age\keys.txt"
age-keygen -y -o "$HOME\age-public-key.txt" "$env:APPDATA\sops\age\keys.txt"
```

macOS:

```sh
brew install age
mkdir -p "$HOME/Library/Application Support/sops/age"
age-keygen -pq -o "$HOME/Library/Application Support/sops/age/keys.txt"
age-keygen -y -o ~/age-public-key.txt "$HOME/Library/Application Support/sops/age/keys.txt"
```

Linux:

```sh
curl -fsSL "https://dl.filippo.io/age/latest?for=linux/amd64" | tar -xz
sudo install age/age age/age-keygen /usr/local/bin/
mkdir -p ~/.config/sops/age
age-keygen -pq -o ~/.config/sops/age/keys.txt
age-keygen -y -o ~/age-public-key.txt ~/.config/sops/age/keys.txt
```

`age-keygen` never overwrites a key file that exists. The public key is
long (about 2000 characters, starting `age1pq1`), so send the file
`age-public-key.txt` rather than pasting it.

**c. Send** the owner your Tailscale login and `age-public-key.txt` in a
direct message, not in an issue or a pull request.

> **Never send, paste or commit `keys.txt`.** It is your private key.
> Keep a backup somewhere safe, such as a password manager: if you lose
> it, you need a new key and the owner has to re-encrypt.

The owner adds you and tells you when the deploy has run (usually the
same day).

## 2. Set up (5 minutes)

Install the tools. You need Python 3.9 or newer, git, an ssh client and
sops 3.13 or newer.

| Windows (PowerShell) | macOS | Linux (Debian, Ubuntu) |
| --- | --- | --- |
| `winget install Python.Python.3.12` | `brew install python git sops` | `sudo apt install python3 git openssh-client` |
| `winget install Git.Git` | ssh comes with macOS | sops: see below |
| `winget install SecretsOPerationS.SOPS` | | |
| ssh comes with Windows 10 and 11 | | |

On Linux, the packaged sops is too old. Install it from its releases
(use `arm64` instead of `amd64` on ARM):

```sh
curl -fsSLo sops https://github.com/getsops/sops/releases/download/v3.13.3/sops-v3.13.3.linux.amd64
sudo install sops /usr/local/bin/sops
```

Open a new terminal so the new tools are on `PATH`, then clone and run
setup:

| Windows (PowerShell) | macOS and Linux |
| --- | --- |
| `git clone https://github.com/hkfe/h7` | `git clone https://github.com/hkfe/h7` |
| `cd h7` | `cd h7` |
| `python infra/devboxes/cli setup --install-shim` | `python3 infra/devboxes/cli setup --install-shim` |

On Windows, if `python` opens the Microsoft Store or says it is not
found, use `py` instead: `py infra/devboxes/cli setup --install-shim`.
A `devbox` command installed before 0.6.1 runs `tools/devbox`, which
forwards here until 0.6.2; run the setup again to point it at the new place.

`devbox setup` is safe to run again at any time. It:

1. writes `~/.config/h7-devbox/config.json` (on Windows `~` is
   `%USERPROFILE%`) with the box's settings, none of them secret. It
   never changes values you set yourself unless you pass `--force`;
2. with `--install-shim`, installs a `devbox` command for this checkout:
   `devbox.cmd` in `%LOCALAPPDATA%\Microsoft\WindowsApps` on Windows, or
   `~/.local/bin/devbox` on macOS and Linux;
3. checks python, git, ssh, sops, Tailscale (logged in, and `h7-devbox`
   visible), your age key, and that sops can decrypt
   `infra/devboxes/devbox-us-1/secrets/client.yaml`. It shows only whether that worked,
   never the values. Each failed check prints its fix;
4. starts the box if it is off (about 2 minutes) and accepts its
   Tailscale SSH host key once;
5. runs `cargo --version` on the box to prove the whole path works. If
   the box is busy, the job waits its turn in the queue.

It ends with `devbox: setup done`. Open a new terminal, and `devbox`
works from anywhere:

```sh
devbox doctor
devbox run -- cargo check -p h7-core
```

`devbox doctor` runs the same checks and changes nothing. Run it whenever
something stops working.

## 3. Daily use

```sh
devbox run -- cargo test -p h7-server
devbox run --timeout 1200 -- cargo clippy --workspace --all-targets
devbox run --fallback-local -- cargo check
devbox status      # power state; when running: slots, queue, memory, disk, idle time
devbox logs <id>   # a job's log from the start, following it until it ends
devbox ci          # the Linux CI jobs this change needs, in parallel on the box
devbox up          # start the VM and wait until it answers
devbox up --hold 2h   # the same, and keep it up 2 hours even when idle (or: forever)
devbox hold 2h     # keep a running box up 2 hours from now; devbox release ends it
devbox down        # deallocate now and clear the hold (only when nobody else is building)
devbox dashboard   # a live page: VM, slots, jobs and logs, GitHub runs
devbox doctor      # check this machine's setup
```

`devbox dashboard` serves on http://127.0.0.1:7878 (`--port` to change
it) and keeps running until you stop it with Ctrl+C.

What `devbox run` does: it starts the VM if needed, packs your commit,
any commits not on `origin` (as a git bundle) and your uncommitted
changes (as a patch, untracked files included, `.gitignore` respected),
and sends them over Tailscale SSH. It never touches your git index. The
box queues the job: 16 slots, each with its own checkout and `target/`,
all sharing one sccache. When disk runs short, idle slots' `target/`
dirs are removed (the next build there starts from sccache), and
anything you leave in the box's `/tmp` goes once it is 6 hours
untouched; clean up big scratch dirs yourself. The first output line is `devbox: job <id>`. If
the connection drops, `devbox` reattaches and the job keeps running.

The command runs at the root of the checkout, so give paths relative to
the repo root. Commands other than cargo work too (`bun test`,
`python -m unittest ...`). A very big uncommitted change does not fit in
the patch: commit it first (no need to push).

### Exit codes

| Code | Meaning |
| --- | --- |
| the command's own | `devbox run` passes your command's exit code through |
| 124 | the job timed out (`--timeout`) |
| 125 | a devbox error: config, the VM did not start, git, ssh. The `devbox:` line says which |
| 1 | `devbox setup` or `devbox doctor`: a check failed. The `[FAIL]` lines say which, with the fix |

### Without the shim

The shim only saves typing. From the root of a checkout, these are the
same as `devbox status`:

```sh
python infra/devboxes/cli status
PYTHONPATH=tools python -m devbox status            # macOS and Linux
$env:PYTHONPATH = "$PWD\tools"; python -m devbox status   # Windows PowerShell
```

### Wrappers for agents

Point an agent's build wrapper at `devbox run` rather than local cargo.
Many agents can call it at once; the box queues them.

```sh
#!/bin/sh
# cargo-remote.sh: cargo on the devbox, or one small local slot.
exec devbox run --fallback-local -- cargo "$@"
```

```powershell
# cargo-remote.ps1
devbox run --fallback-local -- cargo @args
exit $LASTEXITCODE
```

## 4. Local CI: `devbox ci`

```sh
devbox ci                       # the jobs this change needs, since the nearest upstream
devbox ci --plan                # only say which jobs it would run
devbox ci --job python --job deps
devbox ci --base origin/v2      # compare with another branch
devbox ci --all                 # every Linux job, whatever changed
```

What it does:

1. It lists the files changed since the merge base with `--base` (by
   default the nearest of `origin/staging`, `origin/master` and
   `origin/v<N>`), commits, uncommitted edits and untracked files alike.
2. It picks CI's jobs for them with the tree's own
   `.github/scripts/changes.py`, as CI does for a pull request. The
   dependency rules (`deps`) always run. `rust` is split into `rust-lint`
   (fmt, clippy) and `rust-test` (the nextest tiers on the affected
   crates), so they take two slots.
3. It ships the working tree like `devbox run` and starts each job as its
   own devbox job, all at once. The box queues what does not fit in its 8
   slots.
4. It prints a line per step as the jobs go, then a table:

   ```text
   job         result  ran    queued  failed steps
   deps        pass    2s     40s     -
   python      FAIL    1m30s  40s     tools (exit 1)
   ```

   A failed job's failures and last lines follow, and every job's full log
   is kept in a temp folder it names. The exit code is 0 when every job
   passed and 1 when one failed (125 when the box could not be used).

The commands are CI's own. `infra/devboxes/cli/ci.py` lists, for each job, the
exact `run:` text of each `ci.yml` step it runs. Where the box needs a
different command it says why: `bun install` for `npm ci` (the box has no
node), and the slot's target dir for `target/`. Steps that only report to
GitHub are skipped with a reason. `infra/devboxes/cli/tests/test_devbox.py` fails when
`ci.yml` and that list part, and `devbox ci` warns about it too, so a new
CI step cannot be missed silently.

What it cannot run, so GitHub CI still covers it: the Windows and macOS
legs, the python job on its oldest versions (the box has 3.12), the
release build (`build`), `coverage` (staging pushes only) and GitHub's own
bookkeeping (`report`, `ci`). It says so on every run.

Big uncommitted changes do not fit in the command line: commit them first
(no need to push; the commits travel in the git bundle).

## Rules for agents

- **Run `devbox ci` before you push.** It runs the Linux CI jobs your
  change needs on the box, in parallel, and exits non-zero if one fails.
  Push only when it passes; GitHub CI then confirms and adds Windows and
  macOS. See [Local CI](#4-local-ci-devbox-ci).
- **Never run heavy builds on the local machine.** Run `cargo build`,
  `cargo test`, `cargo clippy` and full workspace checks through
  `devbox run`. Parallel local cargo builds have frozen developer machines
  before.
- Use `devbox run --fallback-local -- ...` when a build must not fail just
  because the box is unreachable. The fallback runs one job at a time with
  `CARGO_BUILD_JOBS=2`, and only with 8 GB of memory free.
- Read the exit code. It is the command's own, except **124** (the job
  timed out) and **125** (a devbox error: config, the VM did not start,
  git, ssh). On 125, read the `devbox:` line, which says what failed. Don't
  retry in a loop.
- The box is Linux. Windows-only and macOS-only tests still need CI or a
  local run.
- Never print, copy or commit what `sops` decrypts. Never put the start/stop
  client secret in a plain file.
- Don't call `devbox down` while other people or agents may be building.
  The box stops itself after 5 minutes idle.
- Working on the box by hand over SSH is not a job, so the idle stop turns
  the box off under you after 5 minutes. Hold it (`devbox up --hold 2h`)
  and run `devbox release` or `devbox down` when you are done. The README's
  "The hold" has the details.

## Troubleshooting

Run `devbox doctor` first. Every line it can print as `[FAIL]`:

| `devbox doctor` says | Fix |
| --- | --- |
| `python X is too old (3.9 or newer)` | Install a newer Python (table in step 2) and run setup with it. |
| `git is not installed or not on PATH` | Install git (step 2), then open a new terminal. |
| `ssh is not installed or not on PATH` | Windows: Settings > System > Optional features > add OpenSSH Client. Linux: `sudo apt install openssh-client`. |
| `sops is not installed or not on PATH` | Install sops (step 2), then open a new terminal. |
| `sops X is too old: 3.13 or newer reads the post-quantum age keys` | `winget upgrade SecretsOPerationS.SOPS`, `brew upgrade sops`, or the Linux download in step 2. |
| `cannot read the version sops printed` | Something else is called `sops` on your `PATH`. Check with `where sops` (Windows) or `which sops`. |
| `tailscale is not installed or not on PATH` | Install Tailscale (step 1a). |
| `Tailscale is not logged in` (or `stopped`, `starting`) | Open Tailscale and sign in with the login you sent the owner. |
| `Tailscale is on the tailnet X, not hkfe.github` | `tailscale switch hkfe.github`, or pick it in the Tailscale menu. |
| `h7-devbox is not visible in tailscale status` | The tailnet policy does not allow your login yet. Check the owner has your exact login and that the deploy has run. If you have several Tailscale accounts, make sure the right one is active. |
| `no age key at <path>` | Make a key (step 1b), or move yours to that path, or set `SOPS_AGE_KEY_FILE` to where it is. On macOS, sops looks in `~/Library/Application Support/sops/age/`, not `~/.config`. |
| `client.yaml is not encrypted to your age key` | The owner has not added your public key yet, or you have not pulled since: `git pull`. If it still fails, your `keys.txt` holds a different key than the one you sent: compare `age-keygen -y <keys.txt>` with what you sent. |
| `sops -d failed (exit N): ...` | Read the message. Usually a damaged key file or a sops older than 3.13. |
| `infra/devboxes/devbox-us-1/secrets/client.yaml is missing` | Run from an up-to-date checkout of `hkfe/h7` on `staging`: `git switch staging; git pull`. |
| `config.json is not valid JSON` or `lacks ...` | `devbox setup` fills it in; `devbox setup --force` rewrites it. |
| `h7-devbox is not in known_hosts yet` | `devbox setup` accepts the key once. Or run `ssh builder@h7-devbox`, answer `yes`, then `exit`. |

And from `devbox setup`, `devbox run` and the other commands:

| You see | Fix |
| --- | --- |
| `<path> exists and points somewhere else` | You have a `devbox` command for another checkout. `devbox setup --install-shim --force` points it at this one. |
| `wrote <path>, but <dir> is not on PATH` | Add the folder to `PATH` as the message says, then open a new terminal. |
| `ssh to builder@h7-devbox was refused: ... REMOTE HOST IDENTIFICATION HAS CHANGED` | The box was rebuilt. `ssh-keygen -R h7-devbox`, then `devbox setup` again. |
| `ssh to builder@h7-devbox was refused: ... Permission denied` | Your login is not in the tailnet policy. Ask the owner. |
| `the VM did not answer over Tailscale within 300 seconds` | Check `tailscale status`. A deploy may be running; try again in a few minutes. |
| `Azure refused to start the VM` or `VM ... did not start` | Azure is out of capacity or a deploy is running. Try again in a few minutes, or use `--fallback-local`. |
| `sops could not decrypt ...; is your age key set up?` | Run `devbox doctor`; it says which part is missing. |
| `the uncommitted changes are too big to send as a patch` | Commit them (no need to push) and run again. |

## Cost and shutdown

- About 1.99 EUR per hour while the VM runs. About 88 EUR a month while
  it's off: a 128 GB OS disk, a 512 GB data disk and the public IP.
- The box deallocates itself after 5 minutes with nothing queued or
  running, and after 12 hours up at most, unless someone holds it up
  (`devbox hold`). A hold bills about 2 EUR an hour until it ends, is
  released (`devbox release`) or the box is stopped (`devbox down`).
- Deallocated means no compute bill. Run `devbox down` when you're sure
  nobody else is building.

## Changing the box

Infrastructure changes go through pull requests. Terraform lives in
`infra/devboxes/devbox-us-1/terraform/` and the NixOS config in `infra/devboxes/devbox-us-1/nixos/`.
After merge, the `devbox-deploy` workflow applies them as the `devbox-us-1`
GitHub deployment, which the owner approves. Never run `terraform apply`
locally; see the README's emergency section for the one exception.
