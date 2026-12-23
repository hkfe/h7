# Applied once, by hand, with local state, before the main config. Makes the
# storage account that holds the devbox Terraform state.
#
#   cd infra/devbox/terraform/bootstrap
#   terraform init
#   terraform apply -var subscription_id=...
#
# Then copy ../backend.hcl.example to ../backend.hcl and fill in the
# outputs. Keep the local state file here safe (it is gitignored).

terraform {
  required_version = ">= 1.6"

  required_providers {
    azurerm = {
      source  = "hashicorp/azurerm"
      version = "~> 4.0"
    }
    random = {
      source  = "hashicorp/random"
      version = "~> 3.0"
    }
  }
}

provider "azurerm" {
  features {}
  subscription_id     = var.subscription_id
  storage_use_azuread = true
}

variable "subscription_id" {
  description = "Azure subscription that holds the devbox."
  type        = string
}

variable "location" {
  description = "Azure region."
  type        = string
  default     = "northeurope"
}

variable "resource_group_name" {
  description = "Resource group for the state storage account."
  type        = string
  default     = "h7-devbox-tfstate"
}

data "azurerm_client_config" "current" {}

resource "random_string" "suffix" {
  length  = 6
  upper   = false
  special = false
}

resource "azurerm_resource_group" "state" {
  name     = var.resource_group_name
  location = var.location
  tags     = { project = "h7", component = "devbox", managed_by = "terraform" }
}

resource "azurerm_storage_account" "state" {
  name                            = "h7devboxtf${random_string.suffix.result}"
  resource_group_name             = azurerm_resource_group.state.name
  location                        = azurerm_resource_group.state.location
  account_tier                    = "Standard"
  account_replication_type        = "LRS"
  min_tls_version                 = "TLS1_2"
  allow_nested_items_to_be_public = false
  shared_access_key_enabled       = false
  tags                            = azurerm_resource_group.state.tags

  blob_properties {
    versioning_enabled = true

    delete_retention_policy {
      days = 30
    }
  }

  lifecycle {
    prevent_destroy = true
  }
}

resource "azurerm_storage_container" "state" {
  name                  = "tfstate"
  storage_account_id    = azurerm_storage_account.state.id
  container_access_type = "private"
}

# Whoever runs the bootstrap can read and write state with Entra ID auth.
resource "azurerm_role_assignment" "state" {
  scope                = azurerm_storage_account.state.id
  role_definition_name = "Storage Blob Data Contributor"
  principal_id         = data.azurerm_client_config.current.object_id
}

output "resource_group_name" {
  value = azurerm_resource_group.state.name
}

output "storage_account_name" {
  value = azurerm_storage_account.state.name
}

output "container_name" {
  value = azurerm_storage_container.state.name
}
