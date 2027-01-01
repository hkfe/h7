# H7 devbox: remote builds for agents

Date: 2026-12-23
Status: design, approved by the owner in chat

## Why

Agents working on H7 run many `cargo` builds and tests at once. On the owner's Windows PC (32 cores, 64 GB RAM) up to 17 parallel builds froze and then crashed the machine. The devbox moves that work to a Linux VM in Azure. Agents keep working on their own machines; only builds and test runs go to the box.

## Goals

- Every local build or test an agent runs (`cargo check`, `test`, `clippy`, `build`, `bun test`, Python tests) can run on the devbox instead, with output streamed back and the exit code unchanged.
- Many agents can send work at once without overloading the box.
- The box is off when idle. Agents can start, stop and inspect it.
- All infrastructure is code in the monorepo: Terraform for Azure and Tailscale, NixOS for the box.
- The owner and Bressie10 can both use it. Bressie10 needs no Azure account.

## Non-goals

- Not a GitHub Actions runner. CI stays on GitHub-hosted runners.
- Not a remote dev environment. Agents, editors and H7 itself stay on each person's machine.
- No Windows testing. The box is Linux; Windows coverage stays in CI.
- No unattended `terraform apply`. Every apply runs in GitHub Actions as a `devbox-us-1` deployment that waits for the owner's approval; nobody applies from a laptop.

## Pieces

All new files live under `infra/devbox/`, except the CLI, which lives in `tools/devbox/`.

| Path | Purpose |
|---|---|
| `infra/devbox/terraform/` | Azure: resource group, VM, VNet with an outbound-only public IP, persistent data disk, start/stop service principal, the box's managed identity, budget alert. Tailscale: tailnet ACL and the box's auth key. State in a small Azure storage account. |
| `infra/devbox/nixos/` | A Nix flake with the box's whole OS: Tailscale, pinned toolchains (Rust from `rust-toolchain.toml`, bun, Python), sccache, the build scheduler, idle auto-stop, disk cleanup. |
| `infra/devbox/secrets/` | sops files encrypted to the owner's and Bressie10's age keys (and the box's host key where it needs them): start/stop credentials, Tailscale auth key. |
| `tools/devbox/` | Python CLI: `devbox up`, `status`, `down`, `run <cmd>`, `logs <job>`. Works from Git Bash on Windows and on macOS. |
| Agent build wrappers (outside the repo, such as the lead's `cargo-slot.sh`) | Call `devbox run` instead of building locally. `devbox run --fallback-local` runs one small local slot when the devbox is not configured or cannot start. |

## The box

- Region: Azure East US (`eastus`), where the quota is approved. VM: `Standard_F32as_v6`, 32 AMD cores with no SMT and 128 GB RAM (Generation 2, NVMe disks only), Linux, NixOS.
- OS disk is disposable and rebuilt from the flake. A persistent Premium SSD data disk holds the repo mirror, per-slot checkouts and target folders, and the sccache cache.
- No inbound rules: the box's Standard public IP is for outbound traffic only. Reachable only over Tailscale, and only by devices the ACL allows (the owner's and Bressie10's).
- NixOS applies its own configuration from the repo (`nixos-rebuild` against the flake). Nobody needs Nix on Windows.

## How a build travels

1. **Wake.** `devbox run` asks Azure whether the VM is running. If not, it starts it with the start/stop service principal and waits for it to appear on Tailscale (about 1 to 2 minutes).
2. **Send the code.** The box keeps a mirror of hkfe/h7. The client sends only its unpushed commits as a git bundle plus a patch of uncommitted changes.
3. **Queue.** The scheduler assigns a slot or replies with the queue position. Each slot has its own checkout and target folder, so builds never see another worktree's files.
4. **Run.** The command runs as an unprivileged user with sccache shared across slots. The scheduler checks free memory continuously and holds new jobs back when it is low.
5. **Stream.** Output streams to the client live; the exit code is returned unchanged.
6. **Idle.** After 30 minutes with no queued or running job, the box deallocates itself through its managed identity.

## Concurrency

- A fixed number of slots, sized to the VM, set in the NixOS config.
- Memory is checked while jobs run, not only at start. A job does not start while free memory is under a set floor.
- sccache is shared by all slots, so the same crate is compiled once across agents building near-identical branches.

## Build backend

The scheduler's build command is pluggable. The default is stock cargo (the toolchain pinned in `rust-toolchain.toml`) with sccache. [justrust](https://github.com/1jehuang/justrust) is an option that can be switched on in the NixOS config. Once the box exists, a benchmark script compares both on warm `cargo test -p h7-server`, ten agents building the same stack, and a cold clone. justrust becomes the default only if it is at least 1.5x faster and gives the same results as CI.

## Access and secrets

- Tailscale for all access. Terraform manages the ACL and the box's auth key through a Tailscale OAuth client.
- A start/stop service principal with a custom role limited to start, deallocate and read on this one VM. Its credentials are stored in sops, readable by the owner's and Bressie10's age keys.
- The box's managed identity may only deallocate itself.
- Code sent by agents runs as an unprivileged user with no access to secrets.

## Failures

- **The box does not start** (capacity, quota, credentials): `devbox` gives up after a timeout and says why; `devbox run --fallback-local` falls back to one local slot (2 jobs, live memory check) or tells the agent to push and let CI build. It never falls back to unlimited local builds.
- **The connection drops:** the job keeps running; the client reattaches to the same job and reads the rest of the output.
- **Stuck jobs:** killed after a hard limit (60 minutes by default) and reported, so they cannot keep the box awake.
- **Disk pressure:** under a floor, idle slots' target folders are removed, least recently used first, until free disk is back at a higher target; sccache is trimmed to a set size. The scheduler also checks every minute, caps each idle target folder's size, sweeps old `/tmp` entries, and in an emergency removes every idle target folder. Running jobs are never touched (see "Disk and cleanup" in `infra/devbox/README.md`).

## Cost guards

- Azure budget alert defined in Terraform.
- A daily check that the box is not running with no jobs.
- Rough cost: about 10 to 30 USD a month while off (disks, storage), plus about 1.2 to 1.6 USD per running hour.

## Testing

- Terraform: `terraform fmt -check` and `validate` in CI on PRs that touch `infra/`.
- NixOS: the flake builds in CI, and a NixOS VM test checks the scheduler, queueing, memory holdback, idle shutdown (with a fake deallocate) and cleanup.
- `devbox` CLI: Python unit tests with a fake Azure and a fake box.
- Benchmark script for the cargo versus justrust comparison, run on the real box.

## Owner setup

1. Azure pay-as-you-go subscription; quota for `StandardFasv6Family` and regional cores (32 or more) in East US.
2. Budget alert (also in Terraform).
3. Tailscale account; invite Bressie10; create an OAuth client for Terraform.
4. Install Tailscale, Azure CLI (`az login`), Terraform, sops and age.
5. Generate an age key and share the public key. Bressie10 does the same and installs Tailscale. Post-quantum age keys (`age1pq1...`) work.
6. Run `infra/devbox/bootstrap/bootstrap.ps1` once, then the `devbox-deploy` workflow (phase 1, box secrets, phase 2).

## Rollout

1. Land the code.
2. Owner runs the bootstrap and approves the first `devbox-us-1` deployments.
3. One agent tests it.
4. Agent build wrappers route to the devbox for everyone.
5. Run the justrust benchmark.
