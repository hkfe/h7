# devbox-eu-1: the Outline wiki

H7's self-hosted [Outline](https://www.getoutline.com/) for the owner and
Bressie10, at **https://docs.intra.adam.lol**, reachable only over
Tailscale. The old name, https://devbox-eu-1.tail9d2e7c.ts.net, redirects
there. Despite the name it runs in Azure **westus3**: the cheapest
region with quota for its size.

| | |
|---|---|
| VM | `devbox-eu-1`, Standard_B2pls_v2 (2 Arm vCPUs, 4 GiB, burstable), regular priority (never Spot) |
| Disk | 32 GB Standard SSD (E4), the only disk |
| Cost | about EUR 22/month for the VM, 2.5 for the disk, 3.6 for the IP; budget alert at EUR 40 |
| OS | NixOS 26.11 from `nixos/`, with `services.outline` 1.13 |
| Data | Postgres and Redis on the box; attachments in `/var/lib/outline/data` |
| Sign-in | OIDC through [tsidp](https://github.com/tailscale/tsidp), its own tailnet node `idp` |
| Network | no inbound rules at all (NSG deny-all); nginx on 443, open on `tailscale0` only (see [docs.intra.adam.lol](#docsintraadamlol)) |
| Backups | nightly at 03:00 UTC (and 30 min after boot): pg_dump, attachments and tsidp state to the private blob container `h7devboxeu1/backups`, kept 30 days |
| Secrets | `secrets/box.yaml` (sops): auth keys, SECRET_KEY, UTILS_SECRET, the OIDC client secret, the Vercel DNS token. The Terraform state is the second copy |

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

## docs.intra.adam.lol

`nixos/modules/docs.nix`. The A record `docs.intra.adam.lol` on Vercel DNS
(team heliosssssssssss-projects, which owns adam.lol) points at the box's
Tailscale IPv4 (`tailscale ip -4 devbox-eu-1`). Anyone can resolve the
name; only the tailnet can connect: nginx listens on 443, the firewall opens
443 on `tailscale0` only, and the NSG lets nothing in.

The certificate is Let's Encrypt by a DNS-01 challenge on Vercel DNS (lego's
`vercel` provider), with a Vercel access token in `box.yaml` as
`vercel_dns_token`. The ts.net name answers with a 301 to the new one, with
a certificate from `tailscale cert`; `tailscale serve` is off.

docs.nix turns itself on only when `box.yaml` holds `vercel_dns_token`.
Before that the box serves Outline on the ts.net name as it did, so a
config on staging never asks sops-nix for a key it lacks. To turn it on, or
to put in a new token:

1. Make a Vercel access token: vercel.com > Account Settings > Tokens,
   scope **heliosssssssssss-projects**, name `h7-devbox-eu-1-acme`, with an
   expiry (note it; the certificate stops renewing after it).
2. `gh secret set VERCEL_DNS_TOKEN --env devbox-eu-1 --repo hkfe/h7` and
   paste it.
3. Run devbox-eu-1-deploy (phase `full`) and approve it. Terraform keeps the
   token in the state, and the run pushes `devbox-eu-1/box-secrets-<run>`
   with `box.yaml` encrypted again from the state. Merge its PR.
4. The box switches at its next 05:00 UTC update, or now:
   `tailscale ssh admin@devbox-eu-1` then
   `sudo nixos-rebuild switch --refresh --flake 'github:hkfe/h7/staging?dir=infra/devboxes/devbox-eu-1/nixos#devbox-eu-1'`.

A new token later: steps 1 to 3 update the GitHub secret and the state, but
`box.yaml` already has the key, so no branch is pushed. Put it in as the
owner with `sops set secrets/box.yaml '["vercel_dns_token"]'` (CI cannot
decrypt) and merge that.

After an OS rebuild the node, and so its tailnet address, is new: change
the A record (`vercel dns ls adam.lol --scope heliosssssssssss-projects`).

## First login (the owner)

1. Open https://docs.intra.adam.lol on a device on the tailnet (until
   docs.nix is on, https://devbox-eu-1.tail9d2e7c.ts.net).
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
