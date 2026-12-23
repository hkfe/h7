provider "azurerm" {
  features {}
  subscription_id = var.subscription_id
  # The GitHub identities that run Terraform have roles on the devbox
  # resource group and the state container only, so they cannot register
  # resource providers on the subscription. bootstrap.ps1 registers the
  # ones this config needs, once, as the owner.
  resource_provider_registrations = "none"
}

provider "azuread" {}

# Terraform talks to Tailscale through an OAuth client the owner creates in
# the admin console with the "policy_file" and "auth_keys" scopes and the
# tag:devbox tag.
provider "tailscale" {
  oauth_client_id     = var.tailscale_oauth_client_id
  oauth_client_secret = var.tailscale_oauth_client_secret
  tailnet             = var.tailscale_tailnet
}
