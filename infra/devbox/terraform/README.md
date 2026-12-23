# devbox Terraform

Creates the Azure and Tailscale side of the devbox. The general devbox docs
live in `infra/devbox/README.md`; this file covers the Terraform and how the
VM boots.

## What it makes

- Resource group in North Europe (`northeurope`).
- VNet and subnet with an NSG that denies all inbound traffic. Outbound goes
  through a NAT gateway, which owns the only public IP. The box's NIC has no
  public IP. Access is only over Tailscale.
- The VM (`Standard_D32as_v5` by default: AMD, 32 vCPUs, 128 GB) with a
  system-assigned identity, a disposable OS disk and a persistent Premium SSD
  data disk on LUN 0 (NixOS mounts it at `/srv/devbox`). The data disk has
  `prevent_destroy`.
- Two custom roles, both assigned on the VM only:
  - the box's identity may only `deallocate` itself (idle auto-stop);
  - the start/stop service principal (made with `azuread`) may only `start`,
    `deallocate` and `read` the VM, including its instance view (power
    state).
- The whole Tailscale policy: only the listed users reach `tag:devbox`, only
  on SSH (port 22 and Tailscale SSH as `builder`). Plus a reusable,
  preauthorized auth key tagged `tag:devbox`.
- A monthly budget on the resource group with email alerts (80% actual,
  100% forecast).
- The box's SSH host key, so its age recipient is known before first boot.

No CI job runs `terraform apply`. CI only runs `terraform fmt -check` and
`terraform validate`.

## How the VM boots: Ubuntu plus nixos-infect

The plan offered two ways to get NixOS onto the VM:

1. Build an Azure image from the flake with `nixos-generators` in a manual CI
   job, upload it and reference it here.
2. Start from Ubuntu and let cloud-init run `nixos-infect`, then switch to the
   flake.

This config uses option 2, because:

- It needs no image pipeline: no CI job with Azure credentials, no storage
  account or image gallery for VHDs, no image version to bump. The first
  `terraform apply` is enough.
- The OS disk is disposable anyway. All lasting state is on the data disk and
  in the flake, so a slow first boot (about 10 to 15 minutes) costs little and
  happens rarely.
- The box keeps itself current from the flake with `nixos-rebuild`, so an
  image would only matter for that first boot.

What happens on first boot:

1. cloud-init (from `templates/cloud-init.yaml.tftpl`) installs the SSH host
   key Terraform made, writes `/etc/nixos/devbox-bootstrap.nix`, downloads
   `nixos-infect` at a pinned commit (`nixos_infect_rev`) and runs it.
   `nixos-infect` keeps `/etc/nixos` and the SSH host keys, installs NixOS
   and reboots.
2. On the first NixOS boot, the `devbox-first-switch` service (from
   `templates/devbox-bootstrap.nix.tftpl`) runs
   `nixos-rebuild boot --flake <nixos_flake>`, relabels the root filesystem to
   `nixos` and reboots into the flake's system. It retries on failure, and a
   timer deallocates the box if the switch has not finished in time.

What the flake must match:

- The VM is Generation 1 (BIOS), so GRUB goes on `/dev/sda`, and the root
  filesystem is labelled `nixos`. These are the defaults of nixpkgs' Azure
  module (`virtualisation.azure`, `vmGeneration = "v1"`).
- The configuration name defaults to `devbox` (`nixos_flake`).
- The hostname should equal `tailscale_hostname` (default `h7-devbox`), which
  is also the `tailscale_host` output.

To rebuild the OS from scratch (the data disk stays):
`terraform apply -replace=azurerm_linux_virtual_machine.box`.

If something goes wrong on first boot, read the serial log in the portal
(boot diagnostics are on) or `/var/log/nixos-infect.log` and
`journalctl -u devbox-first-switch`.

## First apply

Needs Azure CLI (`az login`), Terraform, sops, age and `ssh-to-age`.

1. State storage, once:

   ```sh
   cd infra/devbox/terraform/bootstrap
   terraform init
   terraform apply -var subscription_id=<id>
   ```

   Copy `../backend.hcl.example` to `../backend.hcl` (gitignored) and fill in
   the outputs.

2. Tailscale: create an OAuth client with the `policy_file` and `auth_keys`
   scopes and the `tag:devbox` tag. The first apply replaces the tailnet's
   policy file.

3. Copy `terraform.tfvars.example` to `terraform.tfvars` (gitignored) and fill
   it in.

4. Apply the secrets first, without the VM. The box reads `box.yaml` from
   the flake on its very first switch and has no other way in, so the
   Tailscale key must be in the flake before the VM exists:

   ```sh
   cd infra/devbox/terraform
   terraform init -backend-config=backend.hcl
   terraform apply -target=tls_private_key.host -target=tailscale_tailnet_key.box
   ```

5. Box secrets into sops (never commit them in plain text):
   - `ssh-to-age` on `terraform output -raw box_ssh_host_public_key` gives the
     box's age recipient for `infra/devbox/secrets/.sops.yaml`.
   - `terraform output -raw tailscale_auth_key` goes into
     `infra/devbox/secrets/box.yaml`.

   Commit both and merge them into the branch `nixos_flake` points at (the
   default branch, unless you changed it).

6. Full apply, which creates the VM:

   ```sh
   terraform apply
   ```

7. Client secrets: `tenant_id`, `startstop_client_id` and
   `terraform output -raw startstop_client_secret` go into
   `infra/devbox/secrets/client.yaml`.

If the VM was created before `box.yaml` was in the flake, the box never
joins the tailnet and nothing can reach it. Commit the secrets, then rebuild
it with `terraform apply -replace=azurerm_linux_virtual_machine.box`.

The first switch retries every minute. If it has not finished
`first_switch_deadline_minutes` (default 90) after boot, the box deallocates
itself so it stops billing; `devbox up` boots it and the switch retries.

The Tailscale auth key lasts 90 days at most. It is only needed to join, so an
expired key matters only for an OS rebuild; renew it with
`terraform apply -replace=tailscale_tailnet_key.box` and update `box.yaml`.

## Outputs

`resource_group`, `vm_name`, `subscription_id`, `tailscale_host`,
`startstop_client_id` and `tenant_id` feed the `devbox` CLI config.
`startstop_client_secret` and `tailscale_auth_key` are sensitive.
`box_ssh_host_public_key` is the box's public host key.

## Tests

```sh
python -m unittest discover -s infra/devbox/terraform/tests
```

Static checks always run. `terraform fmt -check`, and `init -backend=false`
plus `validate` for this folder and `bootstrap/`, run when `terraform` is on
`PATH` or named by `$TERRAFORM`.
