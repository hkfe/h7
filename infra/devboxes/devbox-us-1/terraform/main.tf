data "azurerm_client_config" "current" {}

data "azuread_client_config" "current" {}

locals {
  tags = merge({ project = "h7", component = "devbox", managed_by = "terraform" }, var.tags)
}

# bootstrap.ps1 creates the resource group, because the GitHub identity that
# runs Terraform only has roles on it, not on the subscription. The first
# full apply adopts it here; after that the import is a no-op.
import {
  to = azurerm_resource_group.devbox
  id = "/subscriptions/${var.subscription_id}/resourceGroups/${var.resource_group_name}"
}

resource "azurerm_resource_group" "devbox" {
  name     = var.resource_group_name
  location = var.location
  tags     = local.tags
}
