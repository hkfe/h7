data "azurerm_client_config" "current" {}

data "azuread_client_config" "current" {}

locals {
  tags = merge({ project = "h7", component = "devbox", managed_by = "terraform" }, var.tags)
}

resource "azurerm_resource_group" "devbox" {
  name     = var.resource_group_name
  location = var.location
  tags     = local.tags
}
