# devbox Terraform

Creates the Azure and Tailscale side of the devbox. The general devbox docs
live in `infra/devbox/README.md`; this file covers the Terraform and how the
VM boots.

## What it makes

- Resource group in East US (`eastus`), where the F-series v6 quota is.
- VNet and subnet with an NSG that denies all inbound traffic. The box's NIC
  has a Standard public IP for outbound traffic only: Standard IPs accept no
  inbound traffic unless an NSG rule allows it, and none does. Access is only
  over Tailscale.
- The VM (`Standard_F32as_v6` by default: AMD, 32 physical cores with no
  SMT, 128 GB; Generation 2 and NVMe disks only) with a system-assigned
  identity, a disposable OS disk and a persistent Premium SSD data disk on
  LUN 1 (NixOS mounts it at `/srv/devbox`). The data disk has
  `prevent_destroy`. It is a Spot VM by default (`spot`, "Spot VM" below).
- Two custom roles, both assigned on the VM only:
  - the box's identity may only `deallocate` itself (idle auto-stop);
  - the start/stop service principal (made with `azuread`) may only `start`,
    `deallocate` and `read` the VM, including its instance view (power
    state).
- The whole Tailscale policy: only the listed users reach `tag:devbox`, only
  on SSH (port 22 and Tailscale SSH as `builder`; `tailscale_admin_login`
  alone may also log in as `admin`, after a Tailscale re-auth). Plus a reusable,
  preauthorized auth key tagged `tag:devbox`.
- A monthly budget on the resource group with email alerts (80% actual,
  100% forecast).
- The box's SSH host key, so its age recipient is known before first boot.

Terraform runs only in GitHub Actions: the `devbox-deploy` workflow plans
pull requests and applies to the `devbox-us-1` environment after your
approval ("How Terraform runs", below). The `devbox` workflow runs
`terraform fmt -check` and `terraform validate` and never touches Azure.

## How the VM boots: Ubuntu plus nixos-infect

The plan offered two ways to get NixOS onto the VM:

1. Build an Azure image from the flake with `nixos-generators` in a manual CI
   job, upload it and reference it here.
2. Start from Ubuntu and let cloud-init run `nixos-infect`, then switch to the
   flake.

This config uses option 2, because:

- It needs no image pipeline: no image build job, no storage account or
  image gallery for VHDs, no image version to bump. The first apply is
  enough.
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
   Hyper-V guest modules and loads `pci_hyperv` in the initrd (the NVMe
   controller is a Hyper-V virtual PCI device), without which the first
   NixOS boot cannot find its disks on Azure. It also mounts root by its
   `nixos` label as ext4, replacing nixos-infect's entry, which names the
   device and gets the type wrong (`devtmpfs`). cloud-init checks that
   before it reboots.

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
2. Run devbox-deploy with `replace` set to
   `azurerm_linux_virtual_machine.box` and approve it
   (`gh workflow run devbox-deploy.yml --repo hkfe/h7 --ref staging -f replace=azurerm_linux_virtual_machine.box`).

If something goes wrong on first boot, read the serial log in the portal
(boot diagnostics are on) or `/var/log/nixos-infect.log` and
`journalctl -u devbox-first-switch`.

## Spot VM

The VM is an Azure Spot VM (`spot = true`, the default): about 0.42 EUR an
hour instead of 1.99 for `Standard_F32as_v6` in East US (Azure retail
prices, Linux, December 2026). Azure lists this size's eviction rate in
East US in its lowest band (0 to 5%).

- Azure may take the VM back when it needs the capacity. It gives about 30
  seconds' notice, then deallocates it (`eviction_policy = "Deallocate"`),
  as the idle stop does: the disks, the public IP and everything else stay,
  and the next `devbox run` starts it again.
- `max_bid_price = -1` means up to the regular price, so the price alone
  never evicts it; only capacity does.
- On the box, `nixos/modules/spot.nix` watches Scheduled Events for the
  notice. The scheduler then takes no new jobs and ends the running and
  queued ones with exit code 75, and `devbox run` waits for the VM to stop,
  starts it again and re-submits the job, up to 3 times in a row. A
  connection that drops while the VM deallocates is handled the same way.
- When Azure has no capacity for the VM, starting it fails
  (`OverconstrainedAllocationRequest`, `SkuNotAvailable`,
  `ZonalAllocationFailed`, `AllocationFailed`). `devbox` says so and tries
  again with backoff for up to 15 minutes.
- An eviction during a first boot (Ubuntu and `nixos-infect`) leaves the OS
  half installed; the box then deallocates itself on its next boot and the
  fix is "Rebuilding the OS". The odds are small.

### Switching to Spot, or back

Changing `spot` changes the VM's `priority`, which Azure cannot change in
place, so the apply replaces the VM. What it does:

- Deletes the VM and its OS disk and makes a new VM with a new OS disk,
  which boots from Ubuntu as on the first apply (15 to 30 minutes, "How the
  VM boots").
- The new VM has a new system-assigned identity, so both role assignments
  (the box's self-deallocate and the client's start/stop, both scoped to
  the VM) are replaced too.
- Detaches the data disk and attaches it to the new VM (the attachment is
  replaced; the disk is not touched and has `prevent_destroy`). Its
  contents stay: the SSH host key, the post-quantum age key, Tailscale's
  node state, the mirror, sccache and the slots. The host key also comes
  back in the user data (the same Terraform key), so `box.yaml` still
  decrypts, `known_hosts` still matches and the box rejoins Tailscale as
  the same `h7-devbox` node.
- Keeps the NIC, the public IP, the NSG, the VNet, the role definitions,
  the start/stop service principal and its secret (`client.yaml` stays
  valid), the Tailscale policy and auth key, and the budget.

Steps for the owner:

1. Check the Spot quota first. Spot VMs count against the region's Spot
   quota, "Total Regional Low-priority vCPUs", not the F-series family
   quota, and it must be 32 or more in East US: Azure portal > Quotas >
   Compute, region East US, search "Low-priority"; or
   `az vm list-usage --location eastus -o table` and read that row. Ask for
   more there if it is lower. Terraform deletes the old VM before it makes
   the new one, so an apply that fails on quota leaves no VM until the
   quota is raised and the deploy runs again.
2. Check that nothing runs (`devbox status`): the apply deletes the VM.
3. Merge the PR into `staging`. The push starts `devbox-deploy`. In the
   plan in the run summary, `azurerm_linux_virtual_machine.box`,
   `azurerm_virtual_machine_data_disk_attachment.data` and the two
   `azurerm_role_assignment`s are replaced and nothing else is destroyed.
   Approve it.
4. Leave the `h7-devbox` machine in the Tailscale admin console (unlike
   "Rebuilding the OS"): its node state is on the data disk. Wait for the
   first boot (`tailscale ping h7-devbox`). If a new `h7-devbox-1` shows up
   instead, remove the old offline `h7-devbox` and rename the new one to
   `h7-devbox`.
5. Check the box: `devbox run -- cargo check -p h7-core`.

To go back to a regular VM, set the `spot` default to `false` in
`variables.tf` in a PR. That replaces the VM the same way (steps 2 to 5).

## How Terraform runs: GitHub Actions only

Every `terraform apply`, the first one too, runs in the `devbox-deploy`
workflow (`.github/workflows/devbox-deploy.yml`) as a deployment to the
GitHub environment `devbox-us-1`, so each one is on the repo's Deployments
page with its plan in the run summary. Nobody applies from a laptop; the
local path at the end of this file is for emergencies only.

- **apply** runs when you start it (Actions, devbox-deploy, Run workflow,
  branch `staging`) and on every push to `staging` that touches this folder
  (not its docs or tests) or `infra/devbox/secrets/`. It waits for your
  approval in `devbox-us-1`, which only accepts `staging`. It plans, saves
  the plan, shows it in the run summary and applies exactly that plan. Two
  applies never run at once. Inputs: `phase` (`1`, `2` or `full`; `2` and
  `full` are the same) and `replace` (renew the Tailscale auth key, or
  rebuild the VM).
- **plan** runs on pull requests from this repo that touch this folder and
  posts the plan as a new PR comment. It is read-only and is not a
  deployment (below).

There are no client secrets anywhere: GitHub's OIDC token is exchanged for
an Entra ID token through federated credentials on two app registrations
that `bootstrap.ps1` makes.

| Identity | Federated subject | Roles |
|---|---|---|
| `h7-devbox-github-deploy` (`vars.AZURE_CLIENT_ID`) | `repo:hkfe/h7:environment:devbox-us-1` | Contributor on `h7-devbox`; User Access Administrator on `h7-devbox`, with a condition that it cannot grant Owner, User Access Administrator or Role Based Access Control Administrator; Storage Blob Data Contributor on the state container; Microsoft Graph `Application.ReadWrite.OwnedBy` |
| `h7-devbox-github-plan` (`vars.AZURE_PLAN_CLIENT_ID`) | `repo:hkfe/h7:pull_request` | Storage Blob Data Reader on the state container |

Why these:

- The roles are on the `h7-devbox` resource group, not the subscription.
  `bootstrap.ps1` creates the group and `main.tf` imports it on the first
  full apply, so Terraform never needs the subscription.
- Contributor covers the network, VM, disks and budget. Contributor cannot
  write role definitions or assignments, and `roles.tf` creates two custom
  roles and assigns them on the VM, so the deploy identity also needs User
  Access Administrator there. The condition keeps it from handing out the
  three roles that would let anyone take over the group's access.
- `identity.tf` creates the start/stop app registration. `OwnedBy` lets the
  deploy identity create app registrations and manage only those it owns.
- Storage Blob Data Contributor lets the backend read, write and lease the
  state blob with Entra ID (`use_azuread_auth`); the account has no shared
  keys.
- Neither identity can register resource providers, so `bootstrap.ps1`
  registers them and `providers.tf` sets
  `resource_provider_registrations = "none"`.
- The plan identity can only read the state blob. The plan runs with
  `-refresh=false` (it compares the change with the last applied state and
  reads nothing in Azure, Entra ID or Tailscale, so it gets placeholder
  Tailscale credentials) and `-lock=false` (a reader cannot take the blob
  lease). The Tailscale provider checks the tailnet policy with the
  Tailscale API in every plan, so with the placeholders `tailscale.tf`
  leaves the policy unknown: the plan always shows `tailscale_acl.tailnet`
  as an update, and the sensitive output `tailscale_policy` shows whether
  the policy really changes. The plan also shows the start/stop app's
  `owners` changing to the plan identity: `identity.tf` makes the identity
  that runs Terraform the owner, and the apply job runs as the deploy
  identity, which already is. Any workflow run on a pull request in this repo can get this
  token, so it gets nothing that can change anything. It can read the state,
  which holds the box's host key, its Tailscale auth key and the start/stop
  secret: the same secrets the owner and Bressie10 can already decrypt from
  `secrets/`. Only people who can push to this repo can open such a pull
  request; fork PRs get no token.

Where the secrets are:

- The Tailscale OAuth client is two environment secrets of `devbox-us-1`
  (`TAILSCALE_OAUTH_CLIENT_ID`, `TAILSCALE_OAUTH_CLIENT_SECRET`), so only the
  approved apply job sees them. `bootstrap.ps1` decrypts the age file in
  memory and pipes them into `gh secret set`.
- The budget alert addresses are a repository secret
  (`DEVBOX_BUDGET_ALERT_EMAILS`) and a sensitive Terraform variable, so the
  public logs and PR comments mask them. Everything else Terraform needs is a
  repository variable.
- The jobs never print a sensitive output. Run logs and plan comments on
  this repo are public, and Terraform shows sensitive values as
  `(sensitive value)`.
- CI writes `secrets/box.yaml` and `secrets/client.yaml` but holds no age
  identity, so it can never decrypt them. sops only needs the recipients'
  public keys to encrypt.

## First apply

Before you start:

- The devbox pull requests are merged into `staging`. The workflow has to be
  on `staging` (the default branch) before you can start it, and the box
  builds itself from `github:hkfe/h7?dir=infra/devbox/nixos#devbox`, which
  is `staging`.
- The quota for `StandardFasv6Family` (40) and for regional cores (40) is
  approved in East US.
- In Tailscale, `tag:devbox` exists and so does the OAuth client for
  Terraform (scopes `policy_file` and `auth_keys`, tag `tag:devbox`), with
  its secret age-encrypted in
  `%USERPROFILE%\.config\h7-devbox\tailscale-oauth.json.age`.
- Bressie10 is a user in your tailnet (the Users page lists them).
- On your Windows machine: Azure CLI, the GitHub CLI signed in as `hkfe`,
  and age. You are Owner of the subscription and a Global Administrator of
  the tenant (the bootstrap grants a Microsoft Graph permission, which needs
  admin consent).

### 1. Save the current tailnet policy

Phase 1 replaces the whole tailnet policy file with the one in
`tailscale.tf`. In the Tailscale admin console, open Access controls and
copy the current policy into a file outside the repo, in case you need
something from it later. While you are there, note the exact logins of you
and Bressie10 on the Users page (for GitHub sign-ins they look like
`name@github`).

### 2. Run the bootstrap, once

From the root of an up-to-date `staging` checkout, in PowerShell:

```powershell
az login --tenant 7e870fe3-3d59-4d2d-9e9d-9d23e72627b3
gh auth switch --user hkfe
.\infra\devbox\bootstrap\bootstrap.ps1 -TailscaleUsers '<your login>','<Bressie10 login>' -BudgetAlertEmails '<your email>'
```

The tenant, subscription (`e2b6c47f-d732-4765-9a4d-a67a8df613c9`), region
(`eastus`) and tailnet (`hkfe.github`) are defaults; pass `-TenantId`,
`-SubscriptionId`, `-Location` or `-TailscaleTailnet` to change them. The
admin SSH key is `%USERPROFILE%\.ssh\devbox.pub` or `id_ed25519.pub`
(`-AdminSshPublicKeyPath` to change it). If PowerShell refuses to run the
script, run `Set-ExecutionPolicy -Scope Process Bypass` first.

It makes the state storage (`h7-devbox-tfstate`, with a delete lock), the
empty `h7-devbox` resource group, the two GitHub identities and their roles
(above), the `devbox-us-1` environment (you as required reviewer, `staging`
only), the repository variables and the secrets. It prints each step and
skips what exists, so you can run it again at any time, for example after a
failure. `-RotateTailscaleSecrets` sets the Tailscale secrets again after you
rotate the OAuth client.

### 3. Phase 1: the host key and the Tailscale auth key

Start the workflow, then approve it:

```powershell
gh workflow run devbox-deploy.yml --repo hkfe/h7 --ref staging -f phase=1
```

(Or Actions, devbox-deploy, Run workflow, branch `staging`, phase `1`.)
Open the run, choose Review deployments, tick `devbox-us-1` and approve.
It applies only the box's SSH host key, the tailnet policy and the Tailscale
auth key; no VM exists yet. Then it puts the box's age recipient (from the
host key, with `ssh-to-age`) in `secrets/.sops.yaml`, pipes the auth key
straight from the state into `sops encrypt --filename-override box.yaml`,
and pushes both on a branch `devbox/box-secrets-<run id>`. The run summary
has the plan, the outputs and the next command.

### 4. Merge the box secrets

Run the `gh pr create` command from the run summary (a pull request opened by
the workflow itself would not run CI). Optionally check it first, on the
branch: `sops decrypt infra/devbox/secrets/box.yaml` should work for you,
and the `&box` line in `.sops.yaml` should equal the "box age recipient" in
the run summary. Merge it into `staging` once CI is green.

### 5. Phase 2: the VM

Merging the box-secrets PR pushes to `staging`, which starts devbox-deploy
again. Approve it. (Or start it yourself with `-f phase=2`.) The job
refuses to create the VM while `box.yaml` in that commit is not encrypted
to the box: a VM created before `box.yaml` is in `staging` never joins the
tailnet (the fix is "Rebuilding the OS" above).

The first boot takes about 15 to 30 minutes: Ubuntu, then `nixos-infect`,
then the switch to the flake. It is done when `h7-devbox` shows up in the
Tailscale admin console with the tag `tag:devbox`, or when this answers:

```powershell
tailscale ping h7-devbox
```

To follow the boot: `az vm boot-diagnostics get-boot-log -g h7-devbox -n h7-devbox`.

### 6. The devbox CLI's secrets and config

The phase 2 run also encrypted the start/stop service principal into
`secrets/client.yaml` (for you and Bressie10 only) and pushed it on a branch
`devbox/client-secrets-<run id>`. Open and merge its PR with the command in
the run summary. Then write your devbox config from the outputs in the run
summary; none of them is secret:

```powershell
New-Item -ItemType Directory -Force "$HOME\.config\h7-devbox" | Out-Null
[ordered]@{
  subscription_id = 'e2b6c47f-d732-4765-9a4d-a67a8df613c9'
  resource_group  = 'h7-devbox'
  vm_name         = 'h7-devbox'
  tailscale_host  = 'h7-devbox'
} | ConvertTo-Json | Set-Content -Encoding ascii "$HOME\.config\h7-devbox\config.json"
```

Send Bressie10 the same four values.

### 7. Check the box with one build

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

### 8. Optional: a post-quantum box recipient

Your and Bressie10's recipients are post-quantum, but the box's comes from
its SSH host key (`ssh-to-age`) and is classic X25519, because it has to
exist before the first boot. On its first boot the box also made a
post-quantum age identity on its data disk, which sops-nix already reads.
Switch `box.yaml` to it, then renew the auth key, since the copy in git
history is still wrapped for X25519:

```powershell
$log = az vm boot-diagnostics get-boot-log -g h7-devbox -n h7-devbox | Out-String
$pq = ([regex]::Matches($log, 'post-quantum sops recipient for this box: (age1pq1[0-9a-z]+)') | Select-Object -Last 1).Groups[1].Value
$pq
```

Check that `$pq` starts with `age1pq1`. Then:

1. On a branch, replace the `&box` line in `infra/devbox/secrets/.sops.yaml`
   with `  - &box <the $pq value>` and merge it into `staging`. The push
   starts devbox-deploy; its plan has no changes, so approve or reject it.
2. Renew the auth key, which re-encrypts `box.yaml` to the recipients in
   `.sops.yaml`, now the post-quantum one:
   `gh workflow run devbox-deploy.yml --repo hkfe/h7 --ref staging -f replace=tailscale_tailnet_key.box`.
   Approve it, then merge the box-secrets PR it pushes, as in step 4.

The box keeps its tailnet membership (its node state is on the data disk);
the old auth key stops working when Terraform replaces it.

### Renewing the Tailscale key

The auth key lasts 90 days at most. It is only needed to join, so an
expired key matters only for an OS rebuild. Run devbox-deploy with
`replace` set to `tailscale_tailnet_key.box`, approve it, and merge the
box-secrets PR it pushes, as in step 4.

### If the first boot fails

The first switch retries every minute. If it has not finished
`first_switch_deadline_minutes` (default 90) after boot, the box
deallocates itself so it stops billing; `devbox up` boots it and the switch
retries. A failed `nixos-infect` on Ubuntu does not retry: the box
deallocates itself and needs a rebuild as in "Rebuilding the OS".

### Emergency only: applying from your machine

Only if GitHub Actions cannot run and the box needs a change now. Use the
same state, so the next workflow run picks up from it. `bootstrap.ps1` gave
you Storage Blob Data Contributor on the state for this. You need Terraform,
and the same values the workflow uses:

```powershell
cd infra\devbox\terraform
(Get-Content backend.hcl.example) -replace 'REPLACE_ME', (gh variable get TFSTATE_STORAGE_ACCOUNT --repo hkfe/h7) | Set-Content -Encoding ascii backend.hcl
Copy-Item terraform.tfvars.example terraform.tfvars
notepad terraform.tfvars
$ts = (age -d -i "$env:APPDATA\sops\age\keys.txt" "$HOME\.config\h7-devbox\tailscale-oauth.json.age" | Out-String) | ConvertFrom-Json
$env:TF_VAR_tailscale_oauth_client_id = $ts.tailscale_oauth_client_id
$env:TF_VAR_tailscale_oauth_client_secret = $ts.tailscale_oauth_client_secret
Remove-Variable ts
terraform init -backend-config=backend.hcl
terraform plan -out tfplan
terraform apply tfplan
```

Fill `terraform.tfvars` with the values of the repository variables
(`gh variable list --repo hkfe/h7`) and your budget email. `backend.hcl`
and `terraform.tfvars` are gitignored, and the Tailscale credentials live
only in that PowerShell window. Do not use it for the first apply: the
workflow's phase checks are what stop a VM from booting without its
secrets.

## Outputs

`resource_group`, `vm_name`, `subscription_id`, `tailscale_host`,
`startstop_client_id` and `tenant_id` feed the `devbox` CLI config.
`startstop_client_secret` and `tailscale_auth_key` are sensitive.
`box_ssh_host_public_key` is the box's public host key.

## Tests

```sh
python -m unittest discover -s infra/devbox/terraform/tests
```

Static checks always run, including the safety rules of
`.github/workflows/devbox-deploy.yml` and `../bootstrap/bootstrap.ps1`.
`terraform fmt -check`, and `init -backend=false` plus `validate`, run when
`terraform` is on `PATH` or named by `$TERRAFORM`.
