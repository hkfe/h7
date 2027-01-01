# H7 devbox

The devbox is an on-demand Linux VM in Azure that runs agents' builds and
tests. Agents keep working on their own machines; only `cargo check`,
`test`, `clippy`, `build`, `bun test` and Python test runs go to the box.
Output streams back live and the exit code is unchanged.

New here, as a contributor or an agent? Start with [ONBOARDING.md](ONBOARDING.md):
`python infra/devboxes/cli setup` does the rest. The owner's tasks (adding and
removing people, rotating secrets, approving deploys, the budget) are in
[ADMIN.md](ADMIN.md).

It exists because many parallel `cargo` builds froze and then crashed the
owner's PC. The design is in
`docs/archive/0.5/2026-12-23-h7-devbox-design.md`.

## How it works

1. `devbox run -- <command>` asks Azure whether the VM is running. If not, it
   starts it with a start/stop service principal and waits until the box
   answers over Tailscale (about 1 to 2 minutes).
2. It sends only what the box does not have: your unpushed commits as a git
   bundle, plus your uncommitted changes as a patch. The box keeps a mirror of
   hkfe/h7.
3. The box's scheduler gives the job a slot or a queue position. Each slot
   has its own checkout and target folder; sccache is shared by all slots. A
   job does not start while free memory is under a floor.
4. The command runs as the unprivileged user `builder`, which cannot read
   any secret. Output streams back. If the connection drops, the job keeps
   running and `devbox` reattaches.
5. After 5 minutes with no queued or running job, the box deallocates
   itself. Stuck jobs are killed after 60 minutes.

There is no inbound rule: the box's public IP is for outbound traffic only.
Only the Tailscale logins in the
`DEVBOX_TAILSCALE_USERS` secret can reach the box ([ADMIN.md](ADMIN.md)).

## Layout

| Path | What |
|---|---|
| `devbox-us-1/` | The current box (h7-devbox, East US): `terraform/` (Azure and Tailscale; its README covers how the VM boots and the first apply in detail), `nixos/` (the flake: the box's whole OS) and `secrets/` (sops files: `box.yaml`, read by the box, and `client.yaml`, read by the `devbox` CLI; `.sops.yaml` lists the recipients). |
| `shared/` | What a box is made of: `nixos/` (its modules, the scheduler package and the VM test), `scheduler/` (the scheduler daemon and `devbox-job`, which runs on the box; Python, standard library), `bench/` (the cargo versus justrust benchmark) and `bootstrap/` (the owner's one-time Azure setup). |
| `cli/` | The `devbox` CLI and its tests (`python tools/devbox` forwards to it until 0.6.2). |
| `../devbox/nixos/` | A forwarder to `devbox-us-1/nixos` for the box's `system.autoUpgrade`, which fetched that path before 0.6.1. Deleted in 0.6.2. |

## Owner setup

Done once, before the first apply:

1. An Azure pay-as-you-go subscription with quota for `StandardFasv6Family`
   and regional cores (32 or more) in East US. The default size is
   `Standard_F32as_v6`: 32 AMD cores with no SMT and 128 GB.
2. A Tailscale account with Bressie10 invited, the tag `tag:devbox`, and an
   OAuth client for Terraform with the `policy_file` and `auth_keys` scopes
   and the `tag:devbox` tag. The first apply replaces the tailnet's policy
   file.
3. An age key each for the owner and Bressie10. Their public keys are the
   `&owner` and `&bressie10` recipients in `secrets/.sops.yaml`. Both are
   post-quantum (`age1pq1...`), which sops 3.12 or later reads. On Windows
   sops looks for the private key in `%AppData%\sops\age\keys.txt`, or
   set `SOPS_AGE_KEY_FILE`.

The budget alert is in Terraform (`budget_amount`, `budget_alert_emails`).

## Contributors' setup

Contributors need no Azure account. [ONBOARDING.md](ONBOARDING.md) covers
it: they send the owner their Tailscale login and age public key, the
owner adds them ([ADMIN.md](ADMIN.md)), and `devbox setup` checks and
configures the rest.

## First apply

Every apply, the first one too, runs in GitHub Actions: the
`devbox-deploy` workflow, as a deployment to the `devbox-us-1` environment
that waits for the owner's approval. The exact steps are in
`terraform/README.md` ("First apply"). In short:

1. `bootstrap/bootstrap.ps1`, once, on the owner's machine: the state
   storage, the GitHub identities (OIDC, no client secrets) and their roles,
   the `devbox-us-1` environment, and the variables and secrets the
   workflow reads. The Tailscale OAuth client goes from its age file
   straight into environment secrets.
2. Phase 1 (`devbox-deploy`, phase `1`) applies only the host key and the
   Tailscale auth key, encrypts the auth key into `secrets/box.yaml` for the
   box, and pushes it on a branch. Merge its PR into `staging`.
3. Phase 2, the approved run that merge starts, creates the VM. The first
   boot takes about 15 to 30 minutes.
4. Phase 2 also pushes `secrets/client.yaml` (the start/stop credentials)
   on a branch; merge it. The public outputs go into
   `~/.config/h7-devbox/config.json`.
5. Check it with `devbox run -- cargo check -p h7-core`.
6. Optional: switch `box.yaml` to the box's post-quantum recipient, which
   the box prints on its first boot, and renew the auth key.

## Using `devbox`

`devbox` is a Python module in `tools/` (standard library only).
`python infra/devboxes/cli setup --install-shim` installs a `devbox` command and
checks everything ([ONBOARDING.md](ONBOARDING.md)); `devbox doctor` runs
the checks alone. Without the command, run it from an H7 checkout. In
PowerShell:

```powershell
$env:PYTHONPATH = "$PWD\tools"; python -m devbox status
```

In Git Bash or another POSIX shell:

```sh
PYTHONPATH="$PWD/tools" python -m devbox status
```

A function or alias saves typing. In PowerShell, in your `$PROFILE`:

```powershell
function devbox {
  $saved = $env:PYTHONPATH
  $env:PYTHONPATH = 'C:\path\to\h7\tools'
  try { python -m devbox @args } finally { $env:PYTHONPATH = $saved }
}
```

PowerShell drops the `--` when it passes `@args` to a function, so through
this function `devbox run -- cargo test` arrives as `devbox run cargo test`.
That works the same: everything after `run`'s own options is the command.

In `~/.bashrc`:

```sh
alias devbox='PYTHONPATH=/path/to/h7/tools python -m devbox'
```

### Config

Settings come from the environment first (`DEVBOX_SUBSCRIPTION_ID`,
`DEVBOX_RESOURCE_GROUP`, `DEVBOX_VM_NAME`, `DEVBOX_TAILSCALE_HOST`), then
from `~/.config/h7-devbox/config.json` (or the file `DEVBOX_CONFIG` names):

```json
{
  "subscription_id": "00000000-0000-0000-0000-000000000000",
  "resource_group": "<terraform output resource_group>",
  "vm_name": "<terraform output vm_name>",
  "tailscale_host": "h7-devbox"
}
```

The start/stop credentials (`tenant_id`, `client_id`, `client_secret`) can
also be set there or as `DEVBOX_TENANT_ID` and so on. When they are not,
`devbox` reads them with `sops -d infra/devboxes/devbox-us-1/secrets/client.yaml`, so you
only need your age key. Do not put the client secret in a file that is not
encrypted unless you have to.

`devbox` connects as `builder@<tailscale_host>`, using Tailscale SSH (which
the tailnet policy allows) or an OpenSSH key listed in
`nixos/configuration.nix` (`devbox.users.authorizedKeys`).

### Commands

```sh
devbox up        # start the VM and wait until it answers on Tailscale
devbox up --hold forever   # the same, and keep it up until you release it
devbox hold 3h   # keep the box up for 3 hours from now, idle or not (or: forever)
devbox release   # end the hold: the box stops after 5 minutes idle again
devbox status    # power state, the hold; when running, slots, queue, free memory, idle time
devbox down      # deallocate the VM now and clear the hold
devbox run -- cargo test -p h7-server
devbox run --backend justrust -- cargo build --workspace
devbox run --timeout 1200 -- cargo clippy --workspace --all-targets
devbox run --fallback-local -- cargo check
devbox logs <job_id>   # a job's log from the start, following it until it ends
devbox setup     # configure and check this machine, start the box, run a test job
devbox doctor    # the same checks, changing nothing
```

`run` prints `devbox: job <job_id>` first, then queue positions while it
waits, then the command's output. It exits with the command's exit code,
124 when the job timed out and 125 for devbox's own errors (bad config, the
VM did not start, git).

### The hold

The box stops itself after 5 minutes without a devbox job, which is what
you want for `devbox run` and `devbox ci` but not when you work on the box
by hand (`ssh admin@h7-devbox`, or an agent logged in over SSH): that is not
a job, so the box turns off under you. A hold keeps it up:

- `devbox up --hold <duration>` starts the box and holds it; `devbox hold
  <duration>` holds a box that is already up (or the next time it starts).
  A duration is `30m`, `2h`, `1h30m`, `3d` (at most 366 days), or
  `forever`. A new hold replaces the old one.
- While held, the box skips both the 5-minute idle stop and the 12-hour
  uptime cap. It bills about 2 EUR an hour the whole time.
- `devbox release` ends the hold: the idle clock starts from the box's
  next check, so it stops 5 minutes later if nothing runs. A dated hold
  ends by itself at its time, the same way. `devbox down` deallocates at
  once and clears the hold.
- `devbox status` shows the hold and when it ends.

The hold is the VM's Azure tag `devbox-hold-until` (epoch seconds or
`forever`). `devbox` writes it as the start/stop service principal; the
box's idle check reads it every 30 seconds as root with the box's own
identity (`nixos/modules/idle-stop.nix`), so code running on the box as
`builder` can neither set nor clear it. Anything else in the tag counts as
no hold.

`run` needs a git checkout of hkfe/h7. It runs the command at the root of a
checkout of your commit plus your uncommitted changes, untracked files
included (`.gitignore` is respected).

`--fallback-local` runs the command on this machine when the devbox is not
configured or cannot start: one slot at a time, `CARGO_BUILD_JOBS=2`, and
only when at least 8 GB of memory is free. It never falls back to unlimited
local builds. Without it, `devbox` says why it failed and suggests pushing
and letting CI build.

The box is Linux. Windows-only tests still need CI or a local run.

## Agent build wrappers

Agents should not call `cargo` directly for builds and tests. Their build
wrappers (outside the repo, such as the lead's `cargo-slot.sh`) call
`devbox run` instead:

```sh
#!/bin/sh
# cargo-slot.sh: run cargo on the devbox, or in one small local slot.
H7_TOOLS=/path/to/h7/tools
PYTHONPATH="$H7_TOOLS${PYTHONPATH:+:$PYTHONPATH}" exec python -m devbox run --fallback-local -- cargo "$@"
```

The same as a PowerShell script:

```powershell
# cargo-slot.ps1: run cargo on the devbox, or in one small local slot.
$env:PYTHONPATH = 'C:\path\to\h7\tools'
python -m devbox run --fallback-local -- cargo @args
exit $LASTEXITCODE
```

The same works for other commands (`bun test`, `python -m unittest ...`).
Start the command with `cargo` when it is a cargo command: the justrust
backend swaps only a leading `cargo`. Many agents can call the wrapper at
once; the box queues them and holds jobs back when memory is low.

## Disk and cleanup

The data disk (`/srv/devbox`, 512 GB, about 500 GB usable) holds the mirror, sccache
(trimmed to `sccache_max_gb`) and each slot's checkout and `target/` dir.
A slot's `target/` can reach 20 to 30 GB after release builds, fuzzing or
stress runs, so busy slots can fill the disk. The scheduler cleans
up on its own; all of it lives in `scheduler/devbox_scheduler/cleanup.py`.

- **When it runs.** A maintenance check every `maintenance_secs` (60),
  whether the queue is empty or every slot is busy; right after a job
  finishes, when free disk is under the floor; and before a job starts,
  when free disk is under the floor. Only one cleanup runs at a time, in a
  worker thread, and no job starts until it is done.
- **Watermarks.** Under `disk_floor_gb` (30) free, idle slots' `target/`
  dirs are removed, least recently used first, until `disk_target_gb` (60)
  is free or no idle one is left. A slot with a running job is never
  touched, and no running job is ever killed. A slot that lost its
  `target/` builds from sccache next time.
- **Size cap.** An idle slot whose `target/` is over `slot_target_max_gb`
  (25) is removed even when the disk is fine. Sizes are measured every
  `size_check_secs` (600), busy slots too; 0 turns the cap off.
- **Slot cleaning.** With a long queue no slot is ever idle, so the steps
  above alone free nothing. A slot is put in the `cleaning` state, before
  any job can take it, when its job ends and: its `target/` was over the
  cap at the last size check, or free disk is under the floor, or an admin
  ran `devbox-job clean <slot>`. Its `target/` is renamed into
  `/srv/devbox/trash` (instant), the slot goes back to work, and one
  low-priority background thread deletes the trash. When the disk is low,
  every slot is busy and none is marked yet, the busy slot with the
  largest `target/` is marked `clean-pending`. `devbox-job clean <slot>`
  on a busy slot marks it `clean-pending`; its job is never stopped.
- **Emergency.** Under a third of the floor (10 GB), the scheduler logs an
  `EMERGENCY` line with what it freed, removes every idle `target/` and
  sweeps `/tmp` at once.
- **Temp.** Every 30 minutes, top-level entries in `/tmp` (on the OS disk)
  that `builder` owns go once nothing anywhere inside them changed for
  `tmp_max_age_hours` (6), nor since the oldest running job started.
  Symlinks are not followed, entries it cannot read and trees holding a
  socket (tmux, ssh-agent) stay, and other users' entries are left alone.
- **Job dirs.** Finished jobs lose their bundle and patch at once; job dirs
  older than 7 days, or beyond the newest 200, are pruned.
- **Broken git.** When a mirror fetch fails, the scheduler removes empty
  files under its `objects/` and `refs/` and `*.lock` files older than 5
  minutes (what a crash mid-write leaves), retries, and if it still fails
  moves the mirror to `mirror.git.broken` and clones it again (putting the
  old one back if that clone fails too); a slot checkout that fails on git
  corruption is removed and cloned again from the mirror, never its
  `target/`. Each step is a `devbox: heal:` line in the job log and the
  journal.

Each cleanup that removed something prints one line to the scheduler's
journal (`journalctl -u devbox-scheduler`) with what went, the space freed
and free disk before and after. `devbox status` and
`devbox-job status --json` show `last_cleanup` (`at`, `removed`,
`freed_gb`, `reason`, `pending`) next to `free_disk_gb`, `disk_floor_gb` and
`disk_target_gb`; a low-disk or emergency pass is recorded even when it
freed nothing. Each slot entry has a `state` (`idle`, `busy`,
`clean-pending`, `cleaning`), and `trash` and `cleanings` list deletes in
flight and recent slot cleanings. The dashboard shows cleaning slots in
the slot strip and the slot timeline. The settings are `devbox.scheduler.settings` in
`nixos/modules/scheduler.nix`.

## Cost

- About 56 EUR a month while the VM is off: the 128 GB Premium OS disk
  (P10, about 18 EUR), the 512 GB Standard SSD data disk (E20, about 35 EUR)
  and the public IP (about 3.40 EUR). Azure list prices for eastus; the
  subscription bills in EUR.
- 1.99 EUR per running hour for the VM (Standard_F32as_v6).
- The budget (`budget_amount`, 250 EUR a month) covers about 3 hours a day.
- The box deallocates itself after 5 minutes idle, and a stuck job cannot
  keep it awake past 60 minutes. As a backstop it also deallocates after 12
  hours up, busy or not (`devbox.idleStop.maxUptimeSeconds`). Run
  `devbox down` when you know you are done.
- A hold (`devbox up --hold`, `devbox hold`) turns both stops off until it
  ends: about 48 EUR a day, and a `forever` hold bills until someone runs
  `devbox release` or `devbox down`. Use `devbox down` when you are done.
- The monthly budget in Terraform emails at 80% of actual and 100% of
  forecast spend.

Deallocated, not just stopped: a VM that is only shut down still bills for
compute. `devbox down` and the idle stop both deallocate.

## Benchmark

`bench/bench.py` compares the cargo and justrust backends on the real box.
It sets up `PYTHONPATH` itself, so the same commands work in PowerShell and
in a POSIX shell, from the repo root:

```sh
python infra/devboxes/shared/bench/bench.py
python infra/devboxes/shared/bench/bench.py --backend cargo --scenario warm-test
```

Scenarios: a warm `cargo test -p h7-server` (run once untimed, then timed),
10 concurrent builds of the same commit, and one build as for a new
checkout. The last two build into fresh target dirs under
`/srv/devbox/bench` after an untimed build has filled sccache, so both
backends start from the same state whichever runs first. Those dirs are
removed afterwards, and the next benchmark removes any an interrupted one
left. Run one benchmark at a time.

It prints a table of wall times and the cargo/justrust speedup. All
`devbox run` output goes to `h7-devbox-bench.log` in the temp dir (`--log`
to change it). A log inside the checkout that git does not ignore is
refused, since `devbox run` would ship it in every patch. justrust becomes
the default (`devbox.backend` in the NixOS config) only if it is at least
1.5x faster and gives the same results as CI.

## Tests

```sh
python -m unittest discover -s infra/devboxes/shared/scheduler/tests   # Linux or macOS
python -m unittest discover -s infra/devboxes/cli/tests
python -m unittest discover -s infra/devboxes/devbox-us-1/terraform/tests
nix flake check ./infra/devboxes/devbox-us-1/nixos                          # Linux with Nix and KVM
```

CI runs all of them in the `devbox` workflow (`.github/workflows/devbox.yml`)
on pull requests that touch `infra/devboxes/` or `infra/devbox/`, including
`terraform fmt -check`, `terraform validate` and the NixOS VM test. The
`devbox` CLI and benchmark tests also run in `ci.yml`'s python job on
Windows and Linux.
