# devbox-eu-1: the Outline wiki

H7's self-hosted [Outline](https://www.getoutline.com/) for the owner and
Bressie10, at **https://devbox-eu-1.tail9d2e7c.ts.net**, reachable only over
Tailscale. Despite the name it runs in Azure **westus3**: the cheapest
region with quota for its size.

| | |
|---|---|
| VM | `devbox-eu-1`, Standard_B2pls_v2 (2 Arm vCPUs, 4 GiB, burstable), regular priority (never Spot) |
| Disk | 32 GB Standard SSD (E4), the only disk |
| Cost | about EUR 22/month for the VM, 2.5 for the disk, 3.6 for the IP; budget alert at EUR 40 |
| OS | NixOS 26.11 from `nixos/`, with `services.outline` 1.13 |
| Data | Postgres and Redis on the box; attachments in `/var/lib/outline/data` |
| Sign-in | OIDC through [tsidp](https://github.com/tailscale/tsidp), its own tailnet node `idp` |
| Network | no inbound rules at all (NSG deny-all); `tailscale serve` gives HTTPS on the ts.net name |
| Backups | nightly at 03:00 UTC (and 30 min after boot): pg_dump, attachments and tsidp state to the private blob container `h7devboxeu1/backups`, kept 30 days |
| Secrets | `secrets/box.yaml` (sops): auth keys, SECRET_KEY, UTILS_SECRET, the OIDC client secret. The Terraform state is the second copy |

## Layout

- `terraform/`: the resource group's contents, in its own state
  (container `tfstate-devbox-eu-1`, key `devbox-eu-1.tfstate`). It never
  reads or writes h7-devbox's state.
- `nixos/`: the box's whole OS (flake `#devbox-eu-1`, aarch64-linux).
- `secrets/`: sops, encrypted to the owner, Bressie10 and the box.
- The tailnet policy (tags `tag:devbox-eu-1` and `tag:idp`, who reaches
  them) is in `infra/devbox/terraform/tailscale.tf`, which owns the whole
  policy.
- `.github/workflows/devbox-eu-1-deploy.yml` applies all of it.

## Why there is a Nix cache

Outline is BSL 1.1, which nixpkgs counts as unfree, so cache.nixos.org has no
build of it, and its front-end build wants far more memory than the box has.
devbox-eu-1-deploy builds the system on a GitHub Arm runner and uploads the
store paths cache.nixos.org lacks, signed, to the public container
`h7devboxeu1/nix-cache`. The box trusts only that key
(`nixos/configuration.nix`). The cache holds no secrets. The box updates
itself from staging every day at 05:00 UTC; merge Nix changes early enough
for the cache job to run first.

## First login (the owner)

1. Open https://devbox-eu-1.tail9d2e7c.ts.net on a device on the tailnet.
2. Choose **Continue with Tailscale**. tsidp signs you in as your tailnet
   login; the first person to sign in creates the workspace and becomes its
   admin.
3. Settings > Members: Bressie10 joins the same way, then make roles as you
   like.
4. Settings > API & Apps: allow API keys, and turn on **MCP** (Outline
   serves it at `/mcp`).

## Deploying

Every apply goes through devbox-eu-1-deploy (environment `devbox-eu-1`,
the owner approves). A push to staging that touches this folder runs it.

First apply:

1. Run devbox-eu-1-deploy with phase `1`. It makes the host key, the auth
   keys, the secrets and the storage, then pushes
   `devbox-eu-1/box-secrets-<run>` with `secrets/box.yaml` encrypted to the
   box. Open and merge its PR.
2. The merge runs the workflow again: `cache` fills the Nix cache, then
   `apply` makes the VM. The first boot runs nixos-infect and the first
   switch, about 20 minutes. Follow it with
   `az vm boot-diagnostics get-boot-log -g h7-devbox-eu-1 -n devbox-eu-1`.

Rebuild the OS: remove the `devbox-eu-1` and `idp` nodes in the Tailscale
admin console, then run with `replace=azurerm_linux_virtual_machine.box`.
The data is on the OS disk, so restore from a backup afterwards.

Renew an auth key (90 days; joined nodes stay joined): run with
`replace=tailscale_tailnet_key.box` or `.idp` and merge the branch it pushes.

## Restore

```
az storage blob download --auth-mode login --account-name h7devboxeu1 -c backups -n devbox-eu-1/<time>.tar.gz -f b.tar.gz
tar -xzf b.tar.gz          # outline.dump, data/, tsidp/
sudo systemctl stop outline
sudo -u postgres pg_restore --clean -d outline outline.dump
sudo rsync -a data/ /var/lib/outline/data/ && sudo chown -R outline:outline /var/lib/outline/data
sudo systemctl start outline
```

## One-time setup (done 2026-12-26)

As the owner, with `az` and `gh`:

- Resource group `h7-devbox-eu-1` (westus3) and state container
  `tfstate-devbox-eu-1` in the devbox state account.
- Entra apps with GitHub OIDC credentials:
  `h7-devbox-eu-1-github-deploy` (environment `devbox-eu-1`; Contributor and
  a conditioned User Access Administrator on the resource group, Storage
  Blob Data Contributor on the state container, plus Storage Blob, Queue
  and File data roles on the resource group, which the azurerm provider
  needs to read a storage account that allows no shared keys) and
  `h7-devbox-eu-1-github-cache` (environment `devbox-eu-1-cache`; Terraform
  gives it Storage Blob Data Contributor on `nix-cache` only).
- GitHub environments `devbox-eu-1` (the owner reviews, staging only) with
  the Tailscale OAuth client as secrets, and `devbox-eu-1-cache` (staging
  only) with `NIX_CACHE_SIGNING_KEY`.
- Repository variables `DEVBOX_EU1_AZURE_CLIENT_ID`,
  `DEVBOX_EU1_CACHE_CLIENT_ID`, `DEVBOX_EU1_CACHE_PRINCIPAL_ID`,
  `DEVBOX_EU1_TFSTATE_CONTAINER`.
- Quota: Standard Bpsv2 Family vCPUs in westus3 raised to 2.
