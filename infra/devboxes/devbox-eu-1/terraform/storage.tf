# One storage account, two containers:
#   backups    private. The box uploads a nightly archive (pg_dump, the
#              attachments, tsidp's state) with its own identity. Archives
#              older than 30 days are deleted.
#   nix-cache  a signed Nix binary cache, readable by anyone. Outline is
#              unfree (BSL 1.1), so cache.nixos.org has no build of it, and
#              building it needs far more than 4 GiB. devbox-eu-1-deploy
#              builds the system on an Arm runner and uploads the paths
#              cache.nixos.org lacks; the box only trusts paths signed with
#              var.nix_cache_public_key's private half. It holds no secrets:
#              they are in sops and decrypted on the box.
resource "azurerm_storage_account" "box" {
  name                            = var.storage_account_name
  location                        = azurerm_resource_group.box.location
  resource_group_name             = azurerm_resource_group.box.name
  account_tier                    = "Standard"
  account_replication_type        = "LRS"
  account_kind                    = "StorageV2"
  access_tier                     = "Hot"
  min_tls_version                 = "TLS1_2"
  https_traffic_only_enabled      = true
  shared_access_key_enabled       = false
  allow_nested_items_to_be_public = true
  default_to_oauth_authentication = true
  tags                            = local.tags
}

resource "azurerm_storage_container" "backups" {
  name                  = "backups"
  storage_account_id    = azurerm_storage_account.box.id
  container_access_type = "private"
}

resource "azurerm_storage_container" "nix_cache" {
  name                  = "nix-cache"
  storage_account_id    = azurerm_storage_account.box.id
  container_access_type = "blob"
}

resource "azurerm_storage_management_policy" "box" {
  storage_account_id = azurerm_storage_account.box.id

  rule {
    name    = "expire-backups"
    enabled = true
    filters {
      prefix_match = ["backups/"]
      blob_types   = ["blockBlob"]
    }
    actions {
      base_blob {
        delete_after_days_since_creation_greater_than = 30
      }
    }
  }
}

# The cache uploader (GitHub environment devbox-eu-1-cache) may write the
# cache and nothing else.
resource "azurerm_role_assignment" "cache_upload" {
  scope                = azurerm_storage_container.nix_cache.id
  role_definition_name = "Storage Blob Data Contributor"
  principal_id         = var.cache_principal_id
  principal_type       = "ServicePrincipal"
}
