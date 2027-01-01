provider "azurerm" {
  features {
    # Growing the data disk (data_disk_size_gb) takes the no-downtime path
    # only after the provider lists the region's VM SKUs, a subscription-
    # scope read the deploy identity (Contributor on the resource group) may
    # not have. Off, the provider instead deallocates the VM if it runs,
    # grows the disk and starts it again; a deallocated box (the usual
    # state) is just resized. Either way the disk is updated in place.
    managed_disk {
      expand_without_downtime = false
    }
  }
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
