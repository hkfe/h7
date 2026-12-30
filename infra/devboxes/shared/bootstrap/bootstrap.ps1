<#
.SYNOPSIS
  One-time setup so the devbox-deploy workflow can run Terraform from GitHub
  Actions. Safe to rerun: every step checks what exists and skips it.

.DESCRIPTION
  Run it once, as the owner, from any directory, in Windows PowerShell 5.1 or
  PowerShell 7, after `az login --tenant <tenant>` and with `gh` signed in as
  hkfe. It needs az, gh and age on PATH.

  It makes, in this order:

  1. The Azure resource providers the Terraform config uses, registered on
     the subscription (the GitHub identities cannot do it themselves).
  2. The Terraform state: resource group h7-devbox-tfstate, a storage account
     h7devboxtf<6 chars> (no shared keys, versioning, 30 days of soft
     delete, a CanNotDelete lock) and the container tfstate. The backend
     reads it with Entra ID (use_azuread_auth).
  3. The devbox resource group h7-devbox, empty. Terraform adopts it on the
     first full apply (the import block in ../../devbox-us-1/terraform/main.tf).
  4. Two Entra app registrations with service principals and federated
     credentials for GitHub's OIDC tokens, so no client secret exists:
       h7-devbox-github-deploy  subject repo:<repo>:environment:devbox-us-1
       h7-devbox-github-plan    subject repo:<repo>:pull_request
  5. Their roles:
       deploy: Contributor and User Access Administrator on h7-devbox (the
               latter with a condition: it cannot grant Owner, User Access
               Administrator or Role Based Access Control Administrator),
               Storage Blob Data Contributor on the state container, and
               the Microsoft Graph application permission
               Application.ReadWrite.OwnedBy (for the start/stop app).
       plan:   Storage Blob Data Reader on the state container. Nothing
               else: the PR plan runs with -refresh=false -lock=false.
       you:    Storage Blob Data Contributor on the state container, for the
               emergency local fallback in ../../devbox-us-1/terraform/README.md.
  6. The GitHub environment devbox-us-1: you are the required reviewer and
     only the staging branch may deploy to it.
  7. GitHub repository variables (not secrets): the Azure IDs, the state
     location and the Terraform inputs that are not secret.
  8. GitHub secrets: the Tailscale OAuth client as environment secrets of
     devbox-us-1, decrypted in memory from its age file and piped straight
     into `gh secret set`; the budget alert addresses as a repository
     secret, so the logs mask them.

  It never writes a secret to disk and never prints one.

.EXAMPLE
  .\infra\devbox\bootstrap\bootstrap.ps1 `
    -TailscaleUsers 'hkfe@github','Bressie10@github' `
    -BudgetAlertEmails 'you@example.com'
#>
[CmdletBinding()]
param(
  [string]$TenantId = '7e870fe3-3d59-4d2d-9e9d-9d23e72627b3',
  [string]$SubscriptionId = 'e2b6c47f-d732-4765-9a4d-a67a8df613c9',
  [string]$Location = 'eastus',
  [string]$Repo = 'hkfe/h7',
  [string]$Environment = 'devbox-us-1',
  [string]$Reviewer = 'hkfe',
  [string]$DeployBranch = 'staging',

  [string]$StateResourceGroup = 'h7-devbox-tfstate',
  # Empty: reuse the h7devboxtf* account in the state resource group, or make one.
  [string]$StorageAccountName = '',
  [string]$StateContainer = 'tfstate',
  [string]$StateKey = 'devbox.tfstate',
  [string]$DevboxResourceGroup = 'h7-devbox',

  [string]$DeployAppName = 'h7-devbox-github-deploy',
  [string]$PlanAppName = 'h7-devbox-github-plan',

  # Terraform inputs (README.md, "First apply", says where they come from).
  [string]$TailscaleTailnet = 'hkfe.github',
  [Parameter(Mandatory = $true)][string[]]$TailscaleUsers,
  [Parameter(Mandatory = $true)][string[]]$BudgetAlertEmails,
  [string]$AdminSshPublicKeyPath = '',

  [string]$TailscaleOAuthFile = "$env:USERPROFILE\.config\h7-devbox\tailscale-oauth.json.age",
  [string]$AgeKeyFile = "$env:APPDATA\sops\age\keys.txt",
  # Set the Tailscale secrets again even if they exist (after rotating the
  # OAuth client).
  [switch]$RotateTailscaleSecrets
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

$GraphAppId = '00000003-0000-0000-c000-000000000000'
$OidcIssuer = 'https://token.actions.githubusercontent.com'
$OidcAudience = 'api://AzureADTokenExchange'
# Built-in roles the deploy identity's User Access Administrator may not
# grant: Owner, User Access Administrator, Role Based Access Control
# Administrator.
$PrivilegedRoleIds = @(
  '8e3af657-a8ff-443c-a75c-2fe8c4bcb635',
  '18d7d88d-d35e-4fb5-a5c3-7773c20a72d9',
  'f58310d9-a9f6-439a-9e8d-f62e7b41a168'
)
$UserAccessAdministratorId = '18d7d88d-d35e-4fb5-a5c3-7773c20a72d9'
$Tags = @('project=h7', 'component=devbox', 'managed_by=terraform')

function Write-Step([string]$Text) { Write-Host "==> $Text" -ForegroundColor Cyan }
function Write-Done([string]$Text) { Write-Host "    $Text" }

# Runs a native command. Throws on a non-zero exit unless -AllowFailure, in
# which case it returns $null and hides stderr (used for "does it exist?").
# Arguments never contain secrets: those go in on stdin.
function Invoke-Native {
  param(
    [Parameter(Mandatory = $true)][string]$Exe,
    [Parameter(Mandatory = $true)][string[]]$Arguments,
    [switch]$AllowFailure
  )
  $old = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  try {
    if ($AllowFailure) { $out = & $Exe @Arguments 2>$null } else { $out = & $Exe @Arguments }
    $code = $LASTEXITCODE
  } finally {
    $ErrorActionPreference = $old
  }
  if ($code -ne 0) {
    if ($AllowFailure) { return $null }
    throw "$Exe $($Arguments[0]) $($Arguments[1]) failed (exit code $code)."
  }
  if ($null -eq $out) { return '' }
  return (($out | ForEach-Object { "$_" }) -join "`n").Trim()
}

function Invoke-Az([string[]]$Arguments, [switch]$AllowFailure) {
  Invoke-Native -Exe 'az' -Arguments $Arguments -AllowFailure:$AllowFailure
}

# The first line of az output (queries never use JMESPath pipes, which
# cmd.exe, behind az.cmd, could split on).
function Select-First([string]$Text) {
  if (-not $Text) { return '' }
  return ($Text -split "`n")[0].Trim()
}

function Get-Count([string]$Text) {
  if (-not $Text) { return 0 }
  return @($Text -split "`n" | Where-Object { $_.Trim() }).Count
}

function Invoke-Gh([string[]]$Arguments, [switch]$AllowFailure) {
  Invoke-Native -Exe 'gh' -Arguments $Arguments -AllowFailure:$AllowFailure
}

# A JSON body in a temp file, for az and gh. PowerShell 5.1 mangles double
# quotes in native arguments, so JSON never goes on the command line. The
# bodies hold no secrets.
function New-JsonFile($Object) {
  $path = [System.IO.Path]::GetTempFileName()
  $Object | ConvertTo-Json -Depth 10 -Compress | Set-Content -Encoding ascii -Path $path
  return $path
}

# Pipes a value into `gh secret set` or `gh variable set` on stdin, so it is
# never an argument and never printed.
function Set-GhValue {
  param(
    [Parameter(Mandatory = $true)][ValidateSet('secret', 'variable')][string]$Kind,
    [Parameter(Mandatory = $true)][string]$Name,
    [Parameter(Mandatory = $true)][string]$Value,
    [string]$Env = ''
  )
  $ghArgs = @($Kind, 'set', $Name, '--repo', $Repo)
  if ($Env) { $ghArgs += @('--env', $Env) }
  $old = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  try {
    $Value | & gh @ghArgs | Out-Null
    $code = $LASTEXITCODE
  } finally {
    $ErrorActionPreference = $old
  }
  if ($code -ne 0) { throw "gh $Kind set $Name failed (exit code $code)." }
}

function Assert-Command([string]$Name) {
  if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
    throw "$Name is not on PATH. Install it first (terraform/README.md, 'First apply')."
  }
}

# ---------------------------------------------------------------------------
Write-Step 'Checking tools and sign-ins'
'az', 'gh', 'age' | ForEach-Object { Assert-Command $_ }

$account = Invoke-Az @('account', 'show', '--query', 'tenantId', '-o', 'tsv') -AllowFailure
if (-not $account) { throw "Not signed in to Azure. Run: az login --tenant $TenantId" }
if ($account -ne $TenantId) { throw "az is signed in to tenant $account, not $TenantId. Run: az login --tenant $TenantId" }
Invoke-Az @('account', 'set', '--subscription', $SubscriptionId) | Out-Null
Write-Done "Azure: tenant $TenantId, subscription $SubscriptionId"

$ghUser = Invoke-Gh @('api', 'user', '--jq', '.login')
if ($ghUser -ne $Reviewer) { throw "gh is signed in as $ghUser. Run: gh auth switch --user $Reviewer" }
$isAdmin = Invoke-Gh @('api', "repos/$Repo", '--jq', '.permissions.admin')
if ($isAdmin -ne 'true') { throw "$ghUser is not an admin of $Repo." }
Write-Done "GitHub: $ghUser, admin of $Repo"

if (-not $AdminSshPublicKeyPath) {
  $AdminSshPublicKeyPath = "$HOME\.ssh\devbox.pub"
  if (-not (Test-Path $AdminSshPublicKeyPath)) { $AdminSshPublicKeyPath = "$HOME\.ssh\id_ed25519.pub" }
}
if (-not (Test-Path $AdminSshPublicKeyPath)) { throw "No SSH public key at $AdminSshPublicKeyPath. Pass -AdminSshPublicKeyPath." }
$adminSshPublicKey = (Get-Content -Raw $AdminSshPublicKeyPath).Trim()
if ($adminSshPublicKey -notmatch '^ssh-(ed25519|rsa) ') { throw "$AdminSshPublicKeyPath does not look like an SSH public key." }

# ---------------------------------------------------------------------------
Write-Step 'Resource providers'
foreach ($ns in 'Microsoft.Compute', 'Microsoft.Network', 'Microsoft.Storage', 'Microsoft.Consumption') {
  $state = Invoke-Az @('provider', 'show', '--namespace', $ns, '--query', 'registrationState', '-o', 'tsv')
  if ($state -eq 'Registered') {
    Write-Done "$ns already registered"
  } else {
    Invoke-Az @('provider', 'register', '--namespace', $ns, '--wait') | Out-Null
    Write-Done "$ns registered"
  }
}

# ---------------------------------------------------------------------------
Write-Step 'Terraform state storage'
function Confirm-ResourceGroup([string]$Name) {
  if ((Invoke-Az @('group', 'exists', '--name', $Name)) -eq 'true') {
    Write-Done "resource group $Name exists"
  } else {
    Invoke-Az (@('group', 'create', '--name', $Name, '--location', $Location, '--tags') + $Tags) | Out-Null
    Write-Done "resource group $Name created"
  }
}
Confirm-ResourceGroup $StateResourceGroup

if (-not $StorageAccountName) {
  $StorageAccountName = Select-First (Invoke-Az @('storage', 'account', 'list', '--resource-group', $StateResourceGroup,
      '--query', "[?starts_with(name, 'h7devboxtf')].name", '-o', 'tsv'))
}
if ($StorageAccountName -and (Invoke-Az @('storage', 'account', 'show', '--name', $StorageAccountName, '--resource-group', $StateResourceGroup, '--query', 'name', '-o', 'tsv') -AllowFailure)) {
  Write-Done "storage account $StorageAccountName exists"
} else {
  if (-not $StorageAccountName) {
    $chars = 'abcdefghijklmnopqrstuvwxyz0123456789'.ToCharArray()
    $StorageAccountName = 'h7devboxtf' + (-join (1..6 | ForEach-Object { $chars | Get-Random }))
  }
  Invoke-Az (@('storage', 'account', 'create',
      '--name', $StorageAccountName,
      '--resource-group', $StateResourceGroup,
      '--location', $Location,
      '--sku', 'Standard_LRS',
      '--kind', 'StorageV2',
      '--min-tls-version', 'TLS1_2',
      '--https-only', 'true',
      '--allow-blob-public-access', 'false',
      '--allow-shared-key-access', 'false',
      '--tags') + $Tags) | Out-Null
  Write-Done "storage account $StorageAccountName created"
}
Invoke-Az @('storage', 'account', 'blob-service-properties', 'update',
  '--account-name', $StorageAccountName, '--resource-group', $StateResourceGroup,
  '--enable-versioning', 'true',
  '--enable-delete-retention', 'true', '--delete-retention-days', '30') | Out-Null
Write-Done 'blob versioning and 30 days of soft delete on'

$storageId = Invoke-Az @('storage', 'account', 'show', '--name', $StorageAccountName, '--resource-group', $StateResourceGroup, '--query', 'id', '-o', 'tsv')
$lock = Invoke-Az @('lock', 'list', '--resource-group', $StateResourceGroup, '--query', "[?name=='h7-devbox-tfstate-keep'].name", '-o', 'tsv')
if ($lock) {
  Write-Done 'delete lock exists'
} else {
  Invoke-Az @('lock', 'create', '--name', 'h7-devbox-tfstate-keep', '--lock-type', 'CanNotDelete',
    '--resource-group', $StateResourceGroup, '--resource', $StorageAccountName,
    '--resource-type', 'Microsoft.Storage/storageAccounts',
    '--notes', 'Holds the devbox Terraform state.') | Out-Null
  Write-Done 'delete lock created'
}

# Control plane (container-rm), so it works before anyone has a data role.
$hasContainer = Invoke-Az @('storage', 'container-rm', 'exists', '--storage-account', $StorageAccountName,
  '--resource-group', $StateResourceGroup, '--name', $StateContainer, '--query', 'exists', '-o', 'tsv')
if ($hasContainer -eq 'true') {
  Write-Done "container $StateContainer exists"
} else {
  Invoke-Az @('storage', 'container-rm', 'create', '--storage-account', $StorageAccountName,
    '--resource-group', $StateResourceGroup, '--name', $StateContainer, '--public-access', 'off') | Out-Null
  Write-Done "container $StateContainer created"
}
$containerScope = "$storageId/blobServices/default/containers/$StateContainer"

# ---------------------------------------------------------------------------
Write-Step 'Devbox resource group'
Confirm-ResourceGroup $DevboxResourceGroup
$devboxScope = "/subscriptions/$SubscriptionId/resourceGroups/$DevboxResourceGroup"

# ---------------------------------------------------------------------------
Write-Step 'GitHub identities in Entra ID'
function Confirm-App([string]$Name) {
  $appId = Select-First (Invoke-Az @('ad', 'app', 'list', '--display-name', $Name, '--query', '[].appId', '-o', 'tsv'))
  if ($appId) {
    Write-Done "app $Name exists ($appId)"
  } else {
    $appId = Invoke-Az @('ad', 'app', 'create', '--display-name', $Name, '--sign-in-audience', 'AzureADMyOrg', '--query', 'appId', '-o', 'tsv')
    Write-Done "app $Name created ($appId)"
  }
  $spId = Invoke-Az @('ad', 'sp', 'show', '--id', $appId, '--query', 'id', '-o', 'tsv') -AllowFailure
  if (-not $spId) {
    $spId = Invoke-Az @('ad', 'sp', 'create', '--id', $appId, '--query', 'id', '-o', 'tsv')
    Write-Done "service principal for $Name created"
  }
  return @{ AppId = $appId; SpId = $spId }
}

function Confirm-FederatedCredential([string]$AppId, [string]$Name, [string]$Subject, [string]$Description) {
  $existing = Select-First (Invoke-Az @('ad', 'app', 'federated-credential', 'list', '--id', $AppId,
      '--query', "[?name=='$Name'].subject", '-o', 'tsv'))
  if ($existing -eq $Subject) {
    Write-Done "federated credential $Name exists ($Subject)"
    return
  }
  $file = New-JsonFile @{
    name        = $Name
    issuer      = $OidcIssuer
    subject     = $Subject
    audiences   = @($OidcAudience)
    description = $Description
  }
  try {
    if ($existing) {
      Invoke-Az @('ad', 'app', 'federated-credential', 'update', '--id', $AppId, '--federated-credential-id', $Name, '--parameters', "@$file") | Out-Null
      Write-Done "federated credential $Name updated ($Subject)"
    } else {
      Invoke-Az @('ad', 'app', 'federated-credential', 'create', '--id', $AppId, '--parameters', "@$file") | Out-Null
      Write-Done "federated credential $Name created ($Subject)"
    }
  } finally {
    Remove-Item -Force $file
  }
}

# GitHub may put the owner and repo ids in the token's subject
# (repo:owner@<id>/name@<id>:...), so register both forms.
$ownerId = Invoke-Gh @('api', "repos/$Repo", '--jq', '.owner.id')
$repoId = Invoke-Gh @('api', "repos/$Repo", '--jq', '.id')
$repoParts = $Repo.Split('/')
$repoWithIds = "$($repoParts[0])@$ownerId/$($repoParts[1])@$repoId"

$deploy = Confirm-App $DeployAppName
Confirm-FederatedCredential $deploy.AppId 'github-devbox-us-1' "repo:${Repo}:environment:$Environment" `
  "GitHub Actions jobs in the $Environment environment of $Repo (devbox-deploy apply)."
Confirm-FederatedCredential $deploy.AppId 'github-devbox-us-1-ids' "repo:${repoWithIds}:environment:$Environment" `
  "Same as github-devbox-us-1, for subjects that carry the owner and repo ids."
$plan = Confirm-App $PlanAppName
Confirm-FederatedCredential $plan.AppId 'github-pull-request' "repo:${Repo}:pull_request" `
  "GitHub Actions pull_request jobs of $Repo (devbox-deploy plan, read-only)."
Confirm-FederatedCredential $plan.AppId 'github-pull-request-ids' "repo:${repoWithIds}:pull_request" `
  "Same as github-pull-request, for subjects that carry the owner and repo ids."

# ---------------------------------------------------------------------------
Write-Step 'Azure roles'
function Confirm-Role([string]$PrincipalId, [string]$Role, [string]$Scope, [string]$Label) {
  $found = Invoke-Az @('role', 'assignment', 'list', '--assignee', $PrincipalId, '--role', $Role, '--scope', $Scope, '--query', '[].id', '-o', 'tsv')
  if ((Get-Count $found) -gt 0) {
    Write-Done "$Label already has $Role"
    return
  }
  # A new service principal can take a minute to reach ARM; retry.
  for ($i = 1; $i -le 6; $i++) {
    $ok = Invoke-Az @('role', 'assignment', 'create', '--assignee-object-id', $PrincipalId,
      '--assignee-principal-type', 'ServicePrincipal', '--role', $Role, '--scope', $Scope, '--query', 'id', '-o', 'tsv') -AllowFailure
    if ($ok) { Write-Done "$Label got $Role"; return }
    Start-Sleep -Seconds 15
  }
  throw "Could not give $Label the role $Role on $Scope."
}

Confirm-Role $deploy.SpId 'Contributor' $devboxScope 'deploy identity'
Confirm-Role $deploy.SpId 'Storage Blob Data Contributor' $containerScope 'deploy identity'
Confirm-Role $plan.SpId 'Storage Blob Data Reader' $containerScope 'plan identity'

# User Access Administrator on the devbox resource group only, so Terraform
# can create the two custom roles in roles.tf and assign them on the VM.
# The condition stops it granting the three privileged roles. Created with
# az rest because the condition does not survive cmd.exe quoting.
$uaa = Invoke-Az @('role', 'assignment', 'list', '--assignee', $deploy.SpId, '--role', $UserAccessAdministratorId,
  '--scope', $devboxScope, '--query', '[].id', '-o', 'tsv')
if ((Get-Count $uaa) -gt 0) {
  Write-Done 'deploy identity already has User Access Administrator (conditional)'
} else {
  $ids = $PrivilegedRoleIds -join ', '
  $condition = "((!(ActionMatches{'Microsoft.Authorization/roleAssignments/write'})) OR " +
    "(@Request[Microsoft.Authorization/roleAssignments:RoleDefinitionId] ForAnyOfAllValues:GuidNotEquals {$ids})) AND " +
    "((!(ActionMatches{'Microsoft.Authorization/roleAssignments/delete'})) OR " +
    "(@Resource[Microsoft.Authorization/roleAssignments:RoleDefinitionId] ForAnyOfAllValues:GuidNotEquals {$ids}))"
  $file = New-JsonFile @{
    properties = @{
      roleDefinitionId = "/subscriptions/$SubscriptionId/providers/Microsoft.Authorization/roleDefinitions/$UserAccessAdministratorId"
      principalId      = $deploy.SpId
      principalType    = 'ServicePrincipal'
      condition        = $condition
      conditionVersion = '2.0'
      description      = 'devbox-deploy: custom roles on the devbox VM. Cannot grant Owner, UAA or RBAC Administrator.'
    }
  }
  try {
    $url = "https://management.azure.com$devboxScope/providers/Microsoft.Authorization/roleAssignments/$([guid]::NewGuid())?api-version=2022-04-01"
    Invoke-Az @('rest', '--method', 'put', '--url', $url, '--body', "@$file") | Out-Null
  } finally {
    Remove-Item -Force $file
  }
  Write-Done 'deploy identity got User Access Administrator (conditional)'
}

$me = Invoke-Az @('ad', 'signed-in-user', 'show', '--query', 'id', '-o', 'tsv')
$found = Invoke-Az @('role', 'assignment', 'list', '--assignee', $me, '--role', 'Storage Blob Data Contributor', '--scope', $containerScope, '--query', '[].id', '-o', 'tsv')
if ((Get-Count $found) -gt 0) {
  Write-Done 'you already have Storage Blob Data Contributor on the state'
} else {
  Invoke-Az @('role', 'assignment', 'create', '--assignee-object-id', $me, '--assignee-principal-type', 'User',
    '--role', 'Storage Blob Data Contributor', '--scope', $containerScope) | Out-Null
  Write-Done 'you got Storage Blob Data Contributor on the state (emergency fallback only)'
}

# ---------------------------------------------------------------------------
Write-Step 'Microsoft Graph permission for the deploy identity'
# identity.tf creates the start/stop app registration. OwnedBy lets the deploy
# identity create apps and manage only the ones it owns.
$graphSpId = Invoke-Az @('ad', 'sp', 'show', '--id', $GraphAppId, '--query', 'id', '-o', 'tsv')
$roleId = Select-First (Invoke-Az @('ad', 'sp', 'show', '--id', $GraphAppId, '--query', "appRoles[?value=='Application.ReadWrite.OwnedBy'].id", '-o', 'tsv'))
if (-not $roleId) { throw 'Could not find the Application.ReadWrite.OwnedBy app role on Microsoft Graph.' }
$granted = Invoke-Az @('rest', '--method', 'get',
  '--url', "https://graph.microsoft.com/v1.0/servicePrincipals/$($deploy.SpId)/appRoleAssignments",
  '--query', "value[?appRoleId=='$roleId'].id", '-o', 'tsv')
if ($granted) {
  Write-Done 'Application.ReadWrite.OwnedBy already granted'
} else {
  $file = New-JsonFile @{ principalId = $deploy.SpId; resourceId = $graphSpId; appRoleId = $roleId }
  try {
    Invoke-Az @('rest', '--method', 'post',
      '--url', "https://graph.microsoft.com/v1.0/servicePrincipals/$($deploy.SpId)/appRoleAssignments",
      '--headers', 'Content-Type=application/json', '--body', "@$file") | Out-Null
  } finally {
    Remove-Item -Force $file
  }
  Write-Done 'Application.ReadWrite.OwnedBy granted (admin consent)'
}

# ---------------------------------------------------------------------------
Write-Step "GitHub environment $Environment"
$reviewerId = [int64](Invoke-Gh @('api', "users/$Reviewer", '--jq', '.id'))
$file = New-JsonFile @{
  wait_timer               = 0
  prevent_self_review      = $false
  reviewers                = @(@{ type = 'User'; id = $reviewerId })
  deployment_branch_policy = @{ protected_branches = $false; custom_branch_policies = $true }
}
try {
  Invoke-Gh @('api', '--method', 'PUT', "repos/$Repo/environments/$Environment", '--input', $file) | Out-Null
} finally {
  Remove-Item -Force $file
}
Write-Done "${Environment}: reviewer $Reviewer, custom branch policy"
$branches = Invoke-Gh @('api', "repos/$Repo/environments/$Environment/deployment-branch-policies", '--jq', '.branch_policies[].name')
if (($branches -split "`n") -contains $DeployBranch) {
  Write-Done "only $DeployBranch may deploy (exists)"
} else {
  Invoke-Gh @('api', '--method', 'POST', "repos/$Repo/environments/$Environment/deployment-branch-policies",
    '-f', "name=$DeployBranch", '-f', 'type=branch') | Out-Null
  Write-Done "only $DeployBranch may deploy"
}

# ---------------------------------------------------------------------------
Write-Step 'GitHub variables'
$variables = [ordered]@{
  AZURE_CLIENT_ID             = $deploy.AppId
  AZURE_PLAN_CLIENT_ID        = $plan.AppId
  AZURE_TENANT_ID             = $TenantId
  AZURE_SUBSCRIPTION_ID       = $SubscriptionId
  TFSTATE_RESOURCE_GROUP      = $StateResourceGroup
  TFSTATE_STORAGE_ACCOUNT     = $StorageAccountName
  TFSTATE_CONTAINER           = $StateContainer
  TFSTATE_KEY                 = $StateKey
  DEVBOX_TAILSCALE_TAILNET    = $TailscaleTailnet
  DEVBOX_ADMIN_SSH_PUBLIC_KEY = $adminSshPublicKey
}
foreach ($name in $variables.Keys) {
  Set-GhValue -Kind variable -Name $name -Value $variables[$name]
  Write-Done $name
}

# ---------------------------------------------------------------------------
Write-Step 'GitHub secrets'
# The logins are a secret, not a variable, because some are email addresses
# and Actions prints step env in the public log; secrets are masked there.
Set-GhValue -Kind secret -Name 'DEVBOX_TAILSCALE_USERS' -Value (ConvertTo-Json -Compress -InputObject @($TailscaleUsers))
Write-Done 'DEVBOX_TAILSCALE_USERS (repository secret)'
Set-GhValue -Kind secret -Name 'DEVBOX_BUDGET_ALERT_EMAILS' -Value (ConvertTo-Json -Compress -InputObject @($BudgetAlertEmails))
Write-Done 'DEVBOX_BUDGET_ALERT_EMAILS (repository secret)'

$envSecrets = Invoke-Gh @('secret', 'list', '--repo', $Repo, '--env', $Environment, '--json', 'name', '--jq', '.[].name')
$have = @($envSecrets -split "`n")
if (-not $RotateTailscaleSecrets -and ($have -contains 'TAILSCALE_OAUTH_CLIENT_ID') -and ($have -contains 'TAILSCALE_OAUTH_CLIENT_SECRET')) {
  Write-Done 'Tailscale OAuth secrets exist (pass -RotateTailscaleSecrets to set them again)'
} else {
  if (-not (Test-Path $TailscaleOAuthFile)) { throw "No Tailscale OAuth file at $TailscaleOAuthFile." }
  if (-not (Test-Path $AgeKeyFile)) { throw "No age identity at $AgeKeyFile. Pass -AgeKeyFile." }
  # Decrypted into memory only, then piped into gh on stdin.
  $old = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  try {
    $plain = (& age -d -i $AgeKeyFile $TailscaleOAuthFile) -join "`n"
    $code = $LASTEXITCODE
  } finally {
    $ErrorActionPreference = $old
  }
  if ($code -ne 0 -or -not $plain) { throw "age could not decrypt $TailscaleOAuthFile." }
  $ts = $plain | ConvertFrom-Json
  Remove-Variable plain
  try {
    if (-not $ts.tailscale_oauth_client_id -or -not $ts.tailscale_oauth_client_secret) {
      throw "$TailscaleOAuthFile lacks tailscale_oauth_client_id or tailscale_oauth_client_secret."
    }
    Set-GhValue -Kind secret -Env $Environment -Name 'TAILSCALE_OAUTH_CLIENT_ID' -Value $ts.tailscale_oauth_client_id
    Set-GhValue -Kind secret -Env $Environment -Name 'TAILSCALE_OAUTH_CLIENT_SECRET' -Value $ts.tailscale_oauth_client_secret
  } finally {
    Remove-Variable ts
  }
  Write-Done "TAILSCALE_OAUTH_CLIENT_ID and TAILSCALE_OAUTH_CLIENT_SECRET ($Environment environment secrets)"
}

# ---------------------------------------------------------------------------
Write-Host ''
Write-Host 'Bootstrap done. Next: Actions > devbox-deploy > Run workflow, branch staging, phase 1.' -ForegroundColor Green
Write-Host "Then approve the $Environment deployment (infra/devboxes/devbox-us-1/terraform/README.md, 'First apply')."
