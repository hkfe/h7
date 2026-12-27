provider "azurerm" {
  features {}
  subscription_id = var.subscription_id
  # The deploy identity only has roles on the devbox-eu-1 resource group, so
  # it cannot register resource providers. They are registered already
  # (h7-devbox uses the same ones).
  resource_provider_registrations = "none"
  # The storage account allows no shared keys; containers and blobs go
  # through Entra ID.
  storage_use_azuread = true
}

# The same OAuth client as infra/devbox (tag:devbox, scopes policy_file and
# auth_keys). infra/devbox/terraform/tailscale.tf makes tag:devbox the owner
# of tag:devbox-eu-1 and tag:idp, so this client can make their keys. This
# Terraform never touches the tailnet policy.
provider "tailscale" {
  oauth_client_id     = var.tailscale_oauth_client_id
  oauth_client_secret = var.tailscale_oauth_client_secret
  tailnet             = var.tailscale_tailnet
}
