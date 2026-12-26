# The whole tailnet policy. Only the listed users (the owner and Bressie10)
# may reach the box, and only on SSH. The box is tagged, so it can start no
# connections of its own. Members keep access to their own devices.
#
# The same users may also reach devbox-eu-1, the Outline wiki
# (infra/outline), on HTTPS, and its OIDC provider tsidp (the node idp) on
# HTTPS. devbox-eu-1 may reach idp, for the token and userinfo calls of a
# sign-in. Only tailscale_admin_login may SSH into devbox-eu-1, as `admin`.
# infra/outline's Terraform makes the auth keys for both nodes with this
# Terraform's OAuth client, which is tagged tag:devbox, so tag:devbox owns
# their tags.
#
# Everyone listed may SSH as `builder`. Only tailscale_admin_login may SSH
# as `admin` (passwordless sudo), for emergency maintenance, and only after
# a recent Tailscale re-auth (`check`, default period 12 hours).
locals {
  tailscale_ssh_users = distinct(concat(var.tailscale_users, [var.tailscale_admin_login]))

  tailscale_contributors = [
    for user in var.tailscale_users : user if user != var.tailscale_admin_login
  ]

  tailscale_policy = {
    tagOwners = {
      "tag:devbox"      = ["autogroup:admin"]
      "tag:devbox-eu-1" = ["autogroup:admin", "tag:devbox"]
      "tag:idp"         = ["autogroup:admin", "tag:devbox"]
    }

    acls = [
      {
        action = "accept"
        src    = local.tailscale_ssh_users
        dst    = ["tag:devbox:22"]
      },
      {
        action = "accept"
        src    = local.tailscale_ssh_users
        dst    = ["tag:devbox-eu-1:443", "tag:idp:443"]
      },
      {
        action = "accept"
        src    = [var.tailscale_admin_login]
        dst    = ["tag:devbox-eu-1:22"]
      },
      {
        action = "accept"
        src    = ["tag:devbox-eu-1"]
        dst    = ["tag:idp:443"]
      },
      {
        action = "accept"
        src    = ["autogroup:member"]
        dst    = ["autogroup:self:*"]
      },
    ]

    ssh = [
      {
        action = "accept"
        src    = var.tailscale_users
        dst    = ["tag:devbox"]
        users  = ["builder"]
      },
      {
        action = "check"
        src    = [var.tailscale_admin_login]
        dst    = ["tag:devbox", "tag:devbox-eu-1"]
        users  = ["admin"]
      },
    ]

    tests = concat(
      [
        for user in local.tailscale_ssh_users : {
          src    = user
          accept = ["tag:devbox:22", "tag:devbox-eu-1:443", "tag:idp:443"]
        }
      ],
      [
        {
          src    = "tag:devbox-eu-1"
          accept = ["tag:idp:443"]
          deny   = ["tag:devbox:22"]
        },
      ],
    )

    # Tailscale rejects the policy if these fail: the owner gets admin
    # (after a check), contributors only builder.
    sshTests = concat(
      [
        {
          src   = var.tailscale_admin_login
          dst   = ["tag:devbox"]
          check = ["admin"]
        },
      ],
      [
        for user in local.tailscale_contributors : {
          src    = user
          dst    = ["tag:devbox"]
          accept = ["builder"]
          deny   = ["admin", "root"]
        }
      ],
    )
  }

  tailscale_acl = jsonencode(local.tailscale_policy)

  # The pull request plan (devbox-deploy, job plan) has placeholder Tailscale
  # credentials. The provider checks the policy with the Tailscale API in
  # every plan, even with -refresh=false, unless the policy is unknown. So
  # there the policy is left unknown (timestamp() is unknown in a plan): the
  # ACL always shows as an update, and output tailscale_policy shows whether
  # the policy really changes. The apply job has the real OAuth client and
  # checks the policy as before.
  tailscale_plan_only = var.tailscale_oauth_client_id == "plan-has-no-tailscale-access"
}

resource "tailscale_acl" "tailnet" {
  acl = local.tailscale_plan_only ? "${local.tailscale_acl}${substr(timestamp(), 0, 0)}" : local.tailscale_acl
  # The first apply replaces whatever policy the tailnet had.
  overwrite_existing_content = true
}

# The box joins the tailnet with this key (stored in sops for sops-nix).
# Reusable so an OS rebuild can rejoin; renew it before it expires by
# running devbox-deploy with replace=tailscale_tailnet_key.box.
resource "tailscale_tailnet_key" "box" {
  reusable      = true
  ephemeral     = false
  preauthorized = true
  expiry        = var.tailscale_key_expiry_days * 86400
  tags          = ["tag:devbox"]
  description   = "h7 devbox"

  depends_on = [tailscale_acl.tailnet]
}
