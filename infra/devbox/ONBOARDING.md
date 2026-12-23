# Devbox onboarding

How to build and test H7 on the devbox instead of your own machine. This
guide is for contributors and for coding agents. The full design is in
[README.md](README.md).

The devbox is an Azure VM, `h7-devbox`: 32 cores, 128 GB of memory, NixOS.
You reach it over the `hkfe.github` Tailscale tailnet. You send it a build
with one command, and it runs on the box with the output streaming back:

```sh
devbox run -- cargo test -p h7-server
```

## Rules for agents

- **Run `devbox ci` before you push.** It runs the Linux CI jobs your
  change needs on the box, in parallel, and exits non-zero if one fails.
  Push only when it passes; GitHub CI then confirms and adds Windows and
  macOS. See [Local CI](#local-ci-devbox-ci).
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
  The box stops itself after 30 minutes idle.

## One-time setup

You need:

1. **Tailscale**, logged in to the `hkfe.github` tailnet with a login the
   tailnet policy allows. Ask the owner if `ssh builder@h7-devbox` is
   refused.
2. **Your age private key**, if your public key is listed in
   `infra/devbox/secrets/.sops.yaml`. Put it where sops looks:
   - Windows: `%APPDATA%\sops\age\keys.txt`
   - macOS and Linux: `~/.config/sops/age/keys.txt`
3. **Tools:** `git`, `python` 3, `sops` 3.13 or newer, and an
   `ssh` client. On Windows: `winget install SecretsOPerationS.SOPS`.
4. **A checkout of `hkfe/h7`** on `staging` or a branch from it.
5. **The config file** `~/.config/h7-devbox/config.json`. It holds no
   secrets (on Windows, `~` is `%USERPROFILE%`):

   ```json
   {
     "subscription_id": "e2b6c47f-d732-4765-9a4d-a67a8df613c9",
     "resource_group": "h7-devbox",
     "vm_name": "h7-devbox",
     "tailscale_host": "h7-devbox"
   }
   ```

6. **The box's ssh host key.** Run `devbox up` so the box is running, then
   run `ssh builder@h7-devbox` once, answer `yes`, and type `exit`.
   Port 22 is Tailscale SSH, so the key is Tailscale's, not the one in
   Terraform's outputs.

### A `devbox` command

`devbox` is the Python module in `tools/`. Run it with `tools` on
`PYTHONPATH`. From the root of your checkout:

```sh
# macOS and Linux
PYTHONPATH="$PWD/tools" python -m devbox status
```

```powershell
# Windows PowerShell
$env:PYTHONPATH = "$PWD\tools"; python -m devbox status
```

To get a plain `devbox` command on Windows, save this as `devbox.cmd` in a
folder on `PATH`, for example `%LOCALAPPDATA%\Microsoft\WindowsApps`, and
change the path to your checkout:

```bat
@echo off
setlocal
set "PYTHONPATH=C:\path\to\h7\tools"
python -m devbox %*
```

On macOS and Linux, add this to `~/.bashrc` or `~/.zshrc`:

```sh
alias devbox='PYTHONPATH=/path/to/h7/tools python -m devbox'
```

### Check it works

```sh
devbox status
devbox run -- cargo check -p h7-core
```

`status` prints the slots, queue, free memory, free disk and idle time.
The `cargo check` should finish in seconds.

| What you see | What it means |
| --- | --- |
| `sops is not installed` | Install sops, then open a new terminal. |
| `failed to get the data key` or `no identity matched` | Your age key isn't in `keys.txt`, or `client.yaml` isn't encrypted to your key. Ask the owner. |
| `Host key verification failed` | Do step 6. |
| `Permission denied` or the tailnet refuses ssh | Your Tailscale login isn't allowed in the tailnet policy. Ask the owner. |
| `VM ... did not start` | Azure is out of capacity or a deploy is running. Try again in a few minutes, or use `--fallback-local`. |

## Everyday use

```sh
devbox up        # start the VM and wait until it answers on Tailscale
devbox status    # power state; when running: slots, queue, memory, disk, idle time
devbox run -- cargo test -p h7-server
devbox run --timeout 1200 -- cargo clippy --workspace --all-targets
devbox run --fallback-local -- cargo check
devbox logs <job_id>   # a job's log from the start, following it until it ends
devbox ci        # the Linux CI jobs this change needs, in parallel on the box
devbox down      # deallocate now (only when nobody else is building)
devbox dashboard # live page at http://127.0.0.1:7878: VM, slots, jobs and logs, GitHub runs
```

What `devbox run` does:

1. It asks Azure whether the VM is running and starts it if not. A cold
   start takes about 2 minutes.
2. It packs what you have locally:
   - the commit;
   - a git bundle of commits that aren't on `origin`;
   - a patch of your uncommitted changes, untracked files included and
     `.gitignore` respected.

   It never touches your git index.
3. It sends that over Tailscale SSH to `builder@h7-devbox`.
4. The box's scheduler queues the job. There are 8 slots, each with its
   own checkout and `target/` dir and 6 cargo jobs, and all slots share one
   sccache. No job starts while free memory is under 16 GB.
5. The output streams back. The first line is `devbox: job <id>`. If the
   connection drops, `devbox` reattaches and the job keeps running.

The command runs at the root of the checkout, so give paths relative to
the repo root. Commands other than cargo work too (`bun test`,
`python -m unittest ...`).

## Local CI: `devbox ci`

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

The commands are CI's own. `tools/devbox/ci.py` lists, for each job, the
exact `run:` text of each `ci.yml` step it runs. Where the box needs a
different command it says why: `bun install` for `npm ci` (the box has no
node), and the slot's target dir for `target/`. Steps that only report to
GitHub are skipped with a reason. `tools/test_devbox.py` fails when
`ci.yml` and that list part, and `devbox ci` warns about it too, so a new
CI step cannot be missed silently.

What it cannot run, so GitHub CI still covers it: the Windows and macOS
legs, the python job on its oldest versions (the box has 3.12), the
release build (`build`), `coverage` (staging pushes only) and GitHub's own
bookkeeping (`report`, `ci`). It says so on every run.

Big uncommitted changes do not fit in the command line: commit them first
(no need to push; the commits travel in the git bundle).

## Wrappers for agents

Point an agent's build wrapper at `devbox run` rather than local cargo.

```sh
#!/bin/sh
# cargo-remote.sh: cargo on the devbox, or one small local slot.
PYTHONPATH="/path/to/h7/tools${PYTHONPATH:+:$PYTHONPATH}" \
  exec python -m devbox run --fallback-local -- cargo "$@"
```

```powershell
# cargo-remote.ps1
$env:PYTHONPATH = 'C:\path\to\h7\tools'
python -m devbox run --fallback-local -- cargo @args
exit $LASTEXITCODE
```

Many agents can call the wrapper at once: the box queues them.

## Cost and shutdown

- About 1.99 EUR per hour while the VM runs. About 39 EUR a month while
  it's off: two 128 GB disks and the public IP.
- The box deallocates itself after 30 minutes with nothing queued or
  running, and after 12 hours up at most.
- Deallocated means no compute bill. Run `devbox down` when you're sure
  nobody else is building.

## Changing the box

Infrastructure changes go through pull requests. Terraform lives in
`infra/devbox/terraform/` and the NixOS config in `infra/devbox/nixos/`.
After merge, the `devbox-deploy` workflow applies them as the `devbox-us-1`
GitHub deployment, which the owner approves. Never run `terraform apply`
locally; see the README's emergency section for the one exception.
