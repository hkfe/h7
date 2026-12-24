# The whole tailnet policy. Only the listed users (the owner and Bressie10)
# may reach the box, and only on SSH. The box is tagged, so it can start no
# connections of its own. Members keep access to their own devices.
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
      "tag:devbox" = ["autogroup:admin"]
    }

    acls = [
      {
        action = "accept"
        src    = local.tailscale_ssh_users
        dst    = ["tag:devbox:22"]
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
        dst    = ["tag:devbox"]
        users  = ["admin"]
      },
    ]

    tests = [
      for user in local.tailscale_ssh_users : {
        src    = user
        accept = ["tag:devbox:22"]
      }
    ]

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
}

resource "tailscale_acl" "tailnet" {
  acl = jsonencode(local.tailscale_policy)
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
