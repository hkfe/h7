# Devbox admin guide

For the owner. Contributors follow [ONBOARDING.md](ONBOARDING.md); the
design is in [README.md](README.md) and the Terraform details in
[terraform/README.md](devbox-us-1/terraform/README.md).

The commands are for PowerShell on the owner's Windows machine, from the
root of an up-to-date `staging` checkout, with `gh` signed in as `hkfe`.

## Who has access, and where it lives

A contributor needs two things. Each lives in one place:

| Access | Where | Applied by |
| --- | --- | --- |
| Reaching the box over Tailscale | the repository secret `DEVBOX_TAILSCALE_USERS`, a JSON list of Tailscale logins | a `devbox-deploy` run (it rewrites the tailnet policy) |
| SSH as `admin` (sudo), the owner only | Terraform's `tailscale_admin_login` (`hkfe@github` by default, in `infra/devboxes/devbox-us-1/terraform/variables.tf`); not in the secret | a `devbox-deploy` run |
| Starting and stopping the VM | `infra/devboxes/devbox-us-1/secrets/client.yaml`, sops-encrypted to each age public key that `infra/devboxes/devbox-us-1/secrets/.sops.yaml` lists for it | merging the pull request (the CLI reads the file from the checkout) |

A GitHub secret cannot be read back, so keep the list of logins in a file
on your machine, outside the repo:
`%USERPROFILE%\.config\h7-devbox\tailscale-users.json`. It is the source
of truth for the secret. If you lose it, rebuild it from the Users page of
the Tailscale admin console.

```powershell
# Once: create it with the logins that have access today.
notepad "$HOME\.config\h7-devbox\tailscale-users.json"
```

```json
["hkfe@github", "Bressie10@github", "<another login>"]
```

## Adding a contributor

You need their **Tailscale login** and their **age public key** (a file,
about 2000 characters starting `age1pq1`). ONBOARDING.md tells them how to
make both.

**1. Invite them to the tailnet,** if they are not in it yet: Tailscale
admin console > Users > Invite users. Wait until they have accepted: the
Users page then shows their exact login. Use that exact text below.

**2. Add their age key** on a branch:

```powershell
git switch staging; git pull
git switch -c devbox/add-<handle>
notepad infra\devbox\secrets\.sops.yaml
```

In `.sops.yaml`, add their key under `keys:` as one line, and add them to
the `client.yaml` rule only (not `box.yaml`, which holds the box's
Tailscale auth key):

```yaml
keys:
  - &owner age1pq1...
  - &bressie10 age1pq1...
  - &<handle> age1pq1...their key...
...
  - path_regex: client\.yaml$
    key_groups:
      - age:
          - *owner
          - *bressie10
          - *<handle>
```

Update the comment at the top that names the recipients. Then re-encrypt
`client.yaml` to the new list. Your own key can do it; sops looks for
`.sops.yaml` from the current directory, so run it from the secrets
folder:

```powershell
Push-Location infra\devbox\secrets
sops updatekeys -y client.yaml
(Select-String -Path client.yaml -Pattern 'recipient:').Count   # one per recipient
Pop-Location
git add infra\devbox\secrets
git commit -m "Devbox: give <handle> the client secrets"
git push -u origin devbox/add-<handle>
```

**3. Update the Tailscale secret.** Add their login to
`tailscale-users.json`, then:

```powershell
$users = "$HOME\.config\h7-devbox\tailscale-users.json"
Get-Content -Raw $users | ConvertFrom-Json | Out-Null   # fails if the JSON is broken
Get-Content -Raw $users | gh secret set DEVBOX_TAILSCALE_USERS --repo hkfe/h7
```

Pipe it as shown: Windows PowerShell mangles the quotes in a JSON
`--body` argument.

**4. Open the PR, merge it, approve the deploy.**

```powershell
gh pr create --repo hkfe/h7 --base staging --title "Devbox: give <handle> access" --body "Adds an age recipient for client.yaml." --label type:chore
gh pr merge <number> --repo hkfe/h7 --merge
```

The merge pushes `infra/devboxes/devbox-us-1/secrets/**` to `staging`, which starts
`devbox-deploy`. Approve it (see "Approving deploys"). It rewrites the
tailnet policy with the new list. If nothing changed in the repo (for
example a Tailscale login only), start the deploy yourself:

```powershell
gh workflow run devbox-deploy.yml --repo hkfe/h7 --ref staging
```

**5. Send them the onboarding link** and tell them the deploy is done:
`https://github.com/hkfe/h7/blob/staging/infra/devboxes/ONBOARDING.md`.
They run `devbox setup`; if a check fails, `devbox doctor` says which side
is missing.

## Removing a contributor

**1. Take them out of both places.** Remove their login from
`tailscale-users.json` and set the secret again (step 3 above). On a
branch, delete their `&<handle>` key line and their `*<handle>` entries
from `.sops.yaml`, then:

```powershell
Push-Location infra\devbox\secrets
sops updatekeys -y client.yaml
# Only if they were also a box.yaml recipient (Bressie10 is):
sops updatekeys -y box.yaml
Pop-Location
```

Commit, open the PR, merge it and approve the deploy. The deploy cuts
their Tailscale access.

**2. Rotate the start/stop client secret.** They had it decrypted, and
`updatekeys` keeps the same secret, so it must change. Terraform owns it:
it is `azuread_application_password.startstop` on the Entra app
`h7-devbox-startstop`, and the workflow writes it into `client.yaml`. Do
this after step 1 is merged, because the new `client.yaml` is encrypted
to the recipients in the `.sops.yaml` on `staging`:

```powershell
gh workflow run devbox-deploy.yml --repo hkfe/h7 --ref staging -f phase=full -f replace=azuread_application_password.startstop
```

Or in the GitHub UI: Actions > devbox-deploy > Run workflow, branch
`staging`, replace `azuread_application_password.startstop`. Approve it.
It replaces the Entra app's password (the old one stops working at once)
and pushes the branch `devbox/client-secrets-<run id>` with a new
`client.yaml`. The run's summary prints the `gh pr create` command for it;
open that PR and merge it soon, because `devbox up`, `down` and `status`
fail for everyone until the new `client.yaml` is on `staging` and pulled.
The merge starts another deploy with nothing to change; approve it or
reject it.

**3. If they were a `box.yaml` recipient,** also renew the Tailscale
auth key ([terraform/README.md](devbox-us-1/terraform/README.md), "Renewing the
Tailscale key"): run the workflow with
`replace=tailscale_tailnet_key.box`, approve it and merge the box-secrets
PR it pushes.

**4. Optional:** remove them from the tailnet (admin console > Users >
the user > Remove user), and remove any repo access they have.

## Rotating the Tailscale credentials

- **The OAuth client** that Terraform uses to write the tailnet policy:
  make a new one in the Tailscale admin console (Settings > OAuth clients,
  scopes `policy_file` and `auth_keys`, tag `tag:devbox`), age-encrypt it
  into `%USERPROFILE%\.config\h7-devbox\tailscale-oauth.json.age` as before
  ([terraform/README.md](devbox-us-1/terraform/README.md), "First apply"), then run the
  bootstrap with `-RotateTailscaleSecrets`
  ([terraform/README.md](devbox-us-1/terraform/README.md), "2. Run the bootstrap,
  once"). The bootstrap also sets `DEVBOX_TAILSCALE_USERS` and
  `DEVBOX_BUDGET_ALERT_EMAILS` again, so pass the current lists:

  ```powershell
  $users = Get-Content -Raw "$HOME\.config\h7-devbox\tailscale-users.json" | ConvertFrom-Json
  .\infra\devbox\bootstrap\bootstrap.ps1 -RotateTailscaleSecrets -TailscaleUsers $users -BudgetAlertEmails '<your email>'
  ```

  Then revoke the old OAuth client in the admin console.
- **The box's auth key** (90 days at most; only needed to rejoin after an
  OS rebuild): [terraform/README.md](devbox-us-1/terraform/README.md), "Renewing the
  Tailscale key".

## Approving deploys

Every apply is a `devbox-deploy` run that waits for you in the
`devbox-us-1` environment. GitHub emails you; or open
`https://github.com/hkfe/h7/actions/workflows/devbox-deploy.yml`, click
the waiting run, then **Review deployments**, tick `devbox-us-1` and
**Approve and deploy**.

Before approving, check:

- the run is on `staging` and was started by a merge you expect, or by
  you (`workflow_dispatch`), and the `replace` input is what you meant;
- the PR's plan comment, if it touched `infra/devboxes/devbox-us-1/terraform/`: the
  read-only plan posted on the PR shows what the change does.

After it runs, its summary has the plan it applied and the public
outputs. For a contributor change, the plan should only update
`tailscale_acl.tailnet` in place; the logins show as `(sensitive value)`.
Anything that destroys `azurerm_linux_virtual_machine.box` or
`azurerm_managed_disk.data` you did not ask for is a reason to stop and
look.

To approve from the command line:

```powershell
gh run list --repo hkfe/h7 --workflow devbox-deploy.yml --limit 3
$envId = gh api repos/hkfe/h7/environments/devbox-us-1 --jq .id
gh api -X POST repos/hkfe/h7/actions/runs/<run id>/pending_deployments -F "environment_ids[]=$envId" -f state=approved -f comment="approved"
```

## Costs and budget

- About 1.99 EUR per running hour and about 90 EUR a month while off
  (disks and the public IP). The box stops itself after 5 minutes idle
  and after 12 hours up, unless it is held (`devbox hold`, below): a
  `forever` hold bills about 48 EUR a day until `devbox release` or
  `devbox down`. `devbox status` shows any hold.
- Where to look: Azure portal > Resource groups > `h7-devbox` > Cost
  analysis, and Cost Management > Budgets for the budget. The
  `devbox dashboard` shows whether the VM is up and what it runs.
- The budget is Terraform's `budget_amount` (250 EUR a month by default,
  in `infra/devboxes/devbox-us-1/terraform/variables.tf`). It emails
  `DEVBOX_BUDGET_ALERT_EMAILS` at 80% of actual and 100% of forecast
  spend. A budget only alerts: it never stops the VM.
- To change it, edit `default = 250` under `variable "budget_amount"` in
  `variables.tf`, open a PR, merge it and approve the deploy. To change
  who gets the alerts, rerun the bootstrap with `-BudgetAlertEmails`, then
  start a deploy.

## The hold

`devbox up --hold <duration>|forever` and `devbox hold` keep the box up
past its idle stop and uptime cap; `devbox release` and `devbox down` end
it (README, "The hold"). The hold is the VM tag `devbox-hold-until`. It
needs two Azure permissions, both in
`infra/devboxes/devbox-us-1/terraform/roles.tf` and scoped to the VM:

- the start/stop service principal: `Microsoft.Resources/tags/read` and
  `Microsoft.Resources/tags/write` (the Tags API, which changes tags only,
  not the VM);
- the box's own identity: `Microsoft.Resources/tags/read`, so the idle
  check can read the tag.

They reach Azure when the Terraform is applied: merging a change to
`roles.tf` starts `devbox-deploy` on staging, and you approve it
("Approving deploys"). Until then `devbox hold` stops with an HTTP 403
that points here. The VM's `ignore_changes` keeps an apply from clearing
a hold.

The box reads the tag only once it runs the idle check from this change:
its hourly self-update stages new configs for the next boot, or apply it
now as in "Emergency maintenance". The first time, stop the idle timer
before the rebuild so the box does not deallocate halfway:
`sudo systemctl stop devbox-idle-stop.timer`, the rebuild, then
`sudo systemctl start devbox-idle-stop.timer`. `journalctl -u
devbox-idle-stop` logs each change of hold ("held up until released",
"the hold ended at ...").

## Emergency maintenance

For fixes that cannot wait for the box's hourly self-update, the owner can
SSH in as `admin`, which has passwordless sudo. Contributors only ever get
`builder`. The tailnet policy allows this for `tailscale_admin_login`
alone, with Tailscale SSH's `check` action: the first connection (and the
first after 12 hours) prints a link to re-authenticate with Tailscale.
No OpenSSH key is needed.

```powershell
python infra/devboxes/cli up      # if the VM is stopped
ssh admin@h7-devbox
```

On the box:

```sh
# Apply the config from the repo's default branch now (the hourly update
# only stages it for the next boot).
sudo nixos-rebuild switch --flake 'github:hkfe/h7?dir=infra/devboxes/devbox-us-1/nixos#devbox'

# Restart the scheduler.
sudo systemctl restart devbox-scheduler
journalctl -u devbox-scheduler -n 50
```

**Restarting the scheduler kills every running job**, and `nixos-rebuild
switch` restarts it too when its config changed. Check `devbox status`
first and pick a moment when no slot is busy, or warn whoever is building.

## Emergency stop

Stop the VM now (any one of these; all deallocate, so compute billing
stops):

```powershell
python infra/devboxes/cli down
az vm deallocate --resource-group h7-devbox --name h7-devbox --no-wait
```

Or the Azure portal: Virtual machines > `h7-devbox` > Stop.

**Pause it fully,** so that nobody's `devbox run` starts it again: disable
the start/stop service principal, then deallocate.

```powershell
$app = az ad app list --display-name h7-devbox-startstop --query "[0].appId" -o tsv
az ad sp update --id $app --set accountEnabled=false
az vm deallocate --resource-group h7-devbox --name h7-devbox
```

To resume: `az ad sp update --id $app --set accountEnabled=true`. A
`devbox-deploy` apply also re-enables it (Terraform owns the service
principal), so do not approve deploys while paused. Paused, the disks and
IP still cost about 56 EUR a month; removing them means destroying the
box, which is a Terraform change.

## Privacy

- **Never put an email address in a repository variable, a commit, a PR
  title or body, or an issue.** The repo and its Actions logs are public,
  and Actions prints every step's environment.
- Tailscale logins go only in the secret `DEVBOX_TAILSCALE_USERS` (masked
  in logs; `tailscale_users` is also `sensitive` in Terraform, so plans
  show `(sensitive value)`). Budget addresses go only in the secret
  `DEVBOX_BUDGET_ALERT_EMAILS`.
- Name contributors in the repo by GitHub handle only, as in the
  `&bressie10` anchor in `.sops.yaml`.
- The other secrets: `TAILSCALE_OAUTH_CLIENT_ID` and
  `TAILSCALE_OAUTH_CLIENT_SECRET` are `devbox-us-1` environment secrets,
  so only an approved deploy can read them. Azure access uses OIDC, so
  there is no Azure secret in GitHub at all. `client.yaml` and `box.yaml`
  are sops files; CI can encrypt them but never decrypt them.
- Age public keys are fine to commit. Private keys (`keys.txt`) never
  leave their owner's machine.

## The move to infra/devboxes (0.6.1)

The box's flake moved from `infra/devbox/nixos` to
`infra/devboxes/devbox-us-1/nixos`. A box last switched before the move
has `system.autoUpgrade` fetching
`github:hkfe/h7?dir=infra/devbox/nixos#devbox` from staging. That folder
keeps a forwarder (`flake.nix` with the same inputs and `flake.lock`) that
evaluates the new flake, so the next hourly upgrade builds the same system,
whose `configuration.nix` points autoUpgrade at the new folder. The
`devbox` workflow checks that the forwarder gives the same system as the
new flake. Nothing on the box needs doing.

`infra/devbox/` is deleted in 0.6.2. Before that, check that the box has
switched: on the box, `systemctl cat nixos-upgrade.service` names
`dir=infra/devboxes/devbox-us-1/nixos`.
