# devbox Terraform

Creates the Azure and Tailscale side of the devbox. The general devbox docs
live in `infra/devbox/README.md`; this file covers the Terraform and how the
VM boots.

## What it makes

- Resource group in East US (`eastus`), where the F-series v6 quota is.
- VNet and subnet with an NSG that denies all inbound traffic. Outbound goes
  through a NAT gateway, which owns the only public IP. The box's NIC has no
  public IP. Access is only over Tailscale.
- The VM (`Standard_F32as_v6` by default: AMD, 32 physical cores with no
  SMT, 128 GB; Generation 2 and NVMe disks only) with a system-assigned
  identity, a disposable OS disk and a persistent Premium SSD data disk on
  LUN 1 (NixOS mounts it at `/srv/devbox`). The data disk has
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
   `nixos-infect` keeps `/etc/nixos` and the SSH host keys and installs
   NixOS. cloud-init then labels the root filesystem `nixos` and the EFI
   system partition `ESP`, and reboots.
   If the download or `nixos-infect` fails, or takes longer than
   `first_switch_deadline_minutes`, the box deallocates itself. It also
   deallocates itself on any later boot into Ubuntu, since that means an
   earlier run did not finish. This stage does not retry: rebuild the OS (see
   below).
2. On the first NixOS boot, the `devbox-first-switch` service (from
   `templates/devbox-bootstrap.nix.tftpl`) runs
   `nixos-rebuild boot --flake <nixos_flake>` and reboots into the flake's
   system. It retries on failure, and a timer deallocates the box if the
   switch has not finished in time. The bootstrap config turns on the
   Hyper-V guest modules, without which the first NixOS boot cannot find
   its disks on Azure, and mounts root by its `nixos` label.

The same host key also goes in as the VM's user data. The NixOS side reads
it from there on every boot and keeps it on the data disk
(`nixos/modules/identity.nix`), so the box's sops recipient is the one
Terraform printed.

What the flake must match:

- The VM is Generation 2 (UEFI), as v6 sizes require, with NVMe disks
  (`disk_controller_type = "NVMe"`). The Ubuntu image is 22.04 Gen2
  because 24.04 images have a separate `/boot` partition that
  `nixos-infect` would leave unmounted. `nixos-infect` leaves the kernels in
  `/boot` on the root filesystem (label `nixos`) and the EFI system
  partition on `/boot/efi` (label `ESP`), with GRUB installed as the
  removable EFI loader. `nixos/configuration.nix` uses the same layout.
- The data disk is LUN 1, which NixOS finds at `/dev/disk/by-lun/1`.
- The configuration name defaults to `devbox` (`nixos_flake`).
- The hostname should equal `tailscale_hostname` (default `h7-devbox`), which
  is also the `tailscale_host` output.

### Rebuilding the OS

To rebuild the OS from scratch (the data disk stays):

1. In the Tailscale admin console, remove the old `h7-devbox` machine. The
   rebuilt box has a new OS disk, so it joins as a new node. If the old node
   is still there it keeps the name, the new one becomes `h7-devbox-1`, and
   the `tailscale_host` output (which `devbox up` and `devbox ssh` use) points
   at the offline old node.
2. Run `terraform apply -replace=azurerm_linux_virtual_machine.box`.

If something goes wrong on first boot, read the serial log in the portal
(boot diagnostics are on) or `/var/log/nixos-infect.log` and
`journalctl -u devbox-first-switch`.

## First apply

This is the exact order for the owner's first apply, on Windows, in one
PowerShell window. It runs in two phases: first only the box's host key and
its Tailscale auth key, so they can go into the flake as sops secrets, and
only then the VM. The box reads its secrets from the flake on its very first
boot and has no other way in.

Before you start:

- The devbox pull requests are merged into `staging`, and you have an
  up-to-date checkout of `staging`. The box builds itself from
  `github:hkfe/h7?dir=infra/devbox/nixos#devbox`, which is `staging`.
- The quota for `StandardFasv6Family` (40) and for regional cores (40) is
  approved in East US.
- In Tailscale, `tag:devbox` exists and so does the OAuth client for
  Terraform (scopes `policy_file` and `auth_keys`, tag `tag:devbox`), with
  its secret age-encrypted in
  `%USERPROFILE%\.config\h7-devbox\tailscale-oauth.json.age`.
- Bressie10 is a user in your tailnet (the Users page lists them).

Nothing below writes a secret to the repo in plain text. The commands that
handle secrets keep them in PowerShell variables or pipe them straight into
sops.

### 1. Tools

Terraform, sops, age, Azure CLI, Python 3, git and the GitHub CLI, plus
`ssh-to-age`, which has no winget package:

```powershell
winget install --id Hashicorp.Terraform -e
winget install --id SecretsOPerationS.SOPS -e
winget install --id FiloSottile.age -e
winget install --id Microsoft.AzureCLI -e
New-Item -ItemType Directory -Force "$HOME\bin" | Out-Null
gh release download --repo Mic92/ssh-to-age --pattern ssh-to-age.windows-amd64.exe --dir "$HOME\bin" --clobber
Move-Item -Force "$HOME\bin\ssh-to-age.windows-amd64.exe" "$HOME\bin\ssh-to-age.exe"
$env:Path += ";$HOME\bin"
```

Open a new PowerShell window after installing, then run
`$env:Path += ";$HOME\bin"` again in it. Go to the root of the H7 checkout.

### 2. Sign in to Azure

Use the tenant ID and the subscription ID of "Azure subscription 1" (Azure
portal, Subscriptions). Your account has MFA, so name the tenant:

```powershell
az login --tenant <tenant-id>
az account set --subscription <subscription-id>
az account show --query "{name:name, id:id, tenant:tenantId}"
```

The last command should show "Azure subscription 1".

### 3. State storage (once)

```powershell
cd infra\devbox\terraform\bootstrap
terraform init
terraform apply -var subscription_id=<subscription-id>
cd ..
(Get-Content backend.hcl.example) -replace 'REPLACE_ME', (terraform -chdir=bootstrap output -raw storage_account_name) | Set-Content -Encoding ascii backend.hcl
```

Type `yes` when Terraform asks. `backend.hcl` and
`bootstrap\terraform.tfstate` are gitignored; keep the state file safe, it is
the only record of the storage account.

### 4. Save the current tailnet policy

The first apply replaces the whole tailnet policy file with the one in
`tailscale.tf`. In the Tailscale admin console, open Access controls and
copy the current policy into a file outside the repo, in case you need
something from it later. While you are there, note the exact logins of you
and Bressie10 on the Users page (for GitHub sign-ins they look like
`name@github`).

### 5. Fill in terraform.tfvars

```powershell
Copy-Item terraform.tfvars.example terraform.tfvars
notepad terraform.tfvars
```

Set:

- `subscription_id`: the subscription ID from step 2.
- `admin_ssh_public_key`: the one line in `%USERPROFILE%\.ssh\devbox.pub`
  (or `id_ed25519.pub`).
- `tailscale_tailnet`: `hkfe.github`.
- `tailscale_users`: your login and Bressie10's, from step 4.
- `budget_alert_emails`: where budget alerts go.

Leave the Tailscale OAuth client ID and secret out of the file; the next
step puts them in the shell instead. `terraform.tfvars` is gitignored.

### 6. Tailscale OAuth credentials, for this window only

Decrypt the OAuth client file straight into environment variables, which
Terraform reads as `var.tailscale_oauth_client_id` and
`var.tailscale_oauth_client_secret`. `-i` is your age identity; change the
path if yours is not the one sops uses.

```powershell
$ts = (age -d -i "$env:APPDATA\sops\age\keys.txt" "$HOME\.config\h7-devbox\tailscale-oauth.json.age" | Out-String) | ConvertFrom-Json
$env:TF_VAR_tailscale_oauth_client_id = $ts.tailscale_oauth_client_id
$env:TF_VAR_tailscale_oauth_client_secret = $ts.tailscale_oauth_client_secret
Remove-Variable ts
```

They last until you close the window. In a new window, repeat steps 2 and 6.

### 7. Phase 1: the host key and the Tailscale auth key

```powershell
terraform init -backend-config=backend.hcl
terraform apply -target=tls_private_key.host -target=tailscale_tailnet_key.box
```

If `init` fails with a 403, the storage role from step 3 is still
propagating: wait five minutes and run it again. Terraform warns that
`-target` is for exceptional cases; that is expected here. This also
replaces the tailnet policy. No VM exists yet.

### 8. Put the box's secrets in sops and merge them

The box's age recipient comes from its SSH host key. The Tailscale auth key
goes straight from Terraform into sops:

```powershell
cd ..\secrets
$box = terraform -chdir=..\terraform output -raw box_ssh_host_public_key | ssh-to-age
(Get-Content .sops.yaml) -replace '^  - &box .*', "  - &box $box" | Set-Content -Encoding ascii .sops.yaml
$key = terraform -chdir=..\terraform output -raw tailscale_auth_key
"tailscale_auth_key: $key" | sops encrypt --filename-override box.yaml --output box.yaml
Remove-Variable key
sops decrypt box.yaml | Out-Null; if ($LASTEXITCODE -eq 0) { "box.yaml decrypts" }
```

The last line should print `box.yaml decrypts` (it does not show the key).
Commit both files on a branch and merge them into `staging`:

```powershell
cd ..\..\..
git switch -c devbox/box-secrets
git add infra/devbox/secrets/.sops.yaml infra/devbox/secrets/box.yaml
git commit -m "Devbox: box secrets for the first boot"
git push -u origin devbox/box-secrets
gh pr create --base staging --fill
```

Merge the pull request once CI is green. Do not go on before it is merged:
a VM created before `box.yaml` is in `staging` never joins the tailnet (the
fix is "Rebuilding the OS" above).

### 9. Phase 2: the VM

```powershell
cd infra\devbox\terraform
terraform apply
```

Type `yes`. The first boot takes about 15 to 30 minutes: Ubuntu, then
`nixos-infect`, then the switch to the flake. It is done when `h7-devbox`
shows up in the Tailscale admin console with the tag `tag:devbox`, or when
this answers:

```powershell
tailscale ping h7-devbox
```

To follow the boot: `az vm boot-diagnostics get-boot-log -g h7-devbox -n h7-devbox`.

### 10. The devbox CLI's secrets and config

The start/stop service principal goes into `client.yaml`, again straight
into sops. Your devbox config gets the public outputs:

```powershell
cd ..\secrets
$t = { param($name) terraform -chdir=..\terraform output -raw $name }
$y = "tenant_id: $(& $t tenant_id)`nclient_id: $(& $t startstop_client_id)`nclient_secret: $(& $t startstop_client_secret)"
$y | sops encrypt --filename-override client.yaml --output client.yaml
Remove-Variable y
New-Item -ItemType Directory -Force "$HOME\.config\h7-devbox" | Out-Null
[ordered]@{
  subscription_id = & $t subscription_id
  resource_group  = & $t resource_group
  vm_name         = & $t vm_name
  tailscale_host  = & $t tailscale_host
} | ConvertTo-Json | Set-Content -Encoding ascii "$HOME\.config\h7-devbox\config.json"
cd ..\..\..
```

Commit `infra/devbox/secrets/client.yaml` and merge it into `staging` the
same way as in step 8, so Bressie10 gets it too. Send Bressie10 the four
values in `config.json`; none of them is secret.

### 11. Check the box with one build

From the root of the checkout:

```powershell
$env:PYTHONPATH = "$PWD\tools"
python -m devbox status
python -m devbox run -- cargo check -p h7-core
$LASTEXITCODE
```

`status` prints the power state (and, when running, slots, queue and free
memory). `run` starts the box if it is deallocated, prints
`devbox: job <job_id>`, streams cargo's output and exits with cargo's exit
code, so `$LASTEXITCODE` should be `0`. Then stop the box, or let it stop
itself after 30 idle minutes:

```powershell
python -m devbox down
```

### 12. Optional: a post-quantum box recipient

Your and Bressie10's recipients are post-quantum, but the box's comes from
its SSH host key (`ssh-to-age`) and is classic X25519, because it has to
exist before the first boot. On its first boot the box also made a
post-quantum age identity on its data disk, which sops-nix already reads.
Switch `box.yaml` to it, then renew the auth key, since the copy in git
history is still wrapped for X25519:

```powershell
$log = az vm boot-diagnostics get-boot-log -g h7-devbox -n h7-devbox | Out-String
$pq = ([regex]::Matches($log, 'post-quantum sops recipient for this box: (age1pq1[0-9a-z]+)') | Select-Object -Last 1).Groups[1].Value
cd infra\devbox\secrets
(Get-Content .sops.yaml) -replace '^  - &box .*', "  - &box $pq" | Set-Content -Encoding ascii .sops.yaml
terraform -chdir=..\terraform apply -replace=tailscale_tailnet_key.box
$key = terraform -chdir=..\terraform output -raw tailscale_auth_key
"tailscale_auth_key: $key" | sops encrypt --filename-override box.yaml --output box.yaml
Remove-Variable key
cd ..\..\..
```

Check that `$pq` starts with `age1pq1` before you run the rest. Commit
`.sops.yaml` and `box.yaml` and merge them into `staging` as in step 8. The
box keeps its tailnet membership (its node state is on the data disk); the
old auth key stops working when Terraform replaces it.

### Renewing the Tailscale key

The auth key lasts 90 days at most. It is only needed to join, so an
expired key matters only for an OS rebuild. Renew it with
`terraform apply -replace=tailscale_tailnet_key.box`, then encrypt the new
key into `box.yaml` as in step 8 and merge it.

### If the first boot fails

The first switch retries every minute. If it has not finished
`first_switch_deadline_minutes` (default 90) after boot, the box
deallocates itself so it stops billing; `devbox up` boots it and the switch
retries. A failed `nixos-infect` on Ubuntu does not retry: the box
deallocates itself and needs a rebuild as in "Rebuilding the OS".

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
