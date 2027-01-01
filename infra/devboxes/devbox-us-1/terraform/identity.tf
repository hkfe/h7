# The start/stop service principal that `devbox up` and `devbox down` use.
# Its secret goes into infra/devboxes/devbox-us-1/secrets/client.yaml (sops), readable by
# the owner and Bressie10, so Bressie10 needs no Azure account.
#
# The identity that runs Terraform owns it. The apply job runs as the deploy
# identity. The pull request plan runs as the plan identity, so there it keeps
# the owners the last apply set (var.plan_startstop_owners, read from the
# state by the plan job) instead of showing them move to the plan identity.
locals {
  startstop_owners = (
    local.tailscale_plan_only && length(var.plan_startstop_owners) > 0
    ? var.plan_startstop_owners
    : [data.azuread_client_config.current.object_id]
  )
}

resource "azuread_application" "startstop" {
  display_name = "${var.name_prefix}-startstop"
  owners       = local.startstop_owners
}

resource "azuread_service_principal" "startstop" {
  client_id = azuread_application.startstop.client_id
  owners    = local.startstop_owners
}

resource "azuread_application_password" "startstop" {
  application_id = azuread_application.startstop.id
  display_name   = "devbox client"
}
