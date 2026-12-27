locals {
  nix_cache_url = "${azurerm_storage_account.box.primary_blob_endpoint}${azurerm_storage_container.nix_cache.name}"

  bootstrap_nix = templatefile("${path.module}/templates/bootstrap.nix.tftpl", {
    nixos_flake   = var.nixos_flake
    nix_cache_url = local.nix_cache_url
    nix_cache_key = var.nix_cache_public_key
  })

  cloud_init = templatefile("${path.module}/templates/cloud-init.yaml.tftpl", {
    host_private_key = trimspace(tls_private_key.host.private_key_openssh)
    host_public_key  = trimspace(tls_private_key.host.public_key_openssh)
    bootstrap_nix    = local.bootstrap_nix
    nixos_infect_rev = var.nixos_infect_rev
    nixos_channel    = var.nixos_channel
  })
}

# Regular priority, not Spot: a wiki must not be evicted.
resource "azurerm_linux_virtual_machine" "box" {
  name                            = var.name
  computer_name                   = var.name
  location                        = azurerm_resource_group.box.location
  resource_group_name             = azurerm_resource_group.box.name
  size                            = var.vm_size
  admin_username                  = "bootstrap"
  disable_password_authentication = true
  network_interface_ids           = [azurerm_network_interface.box.id]
  allow_extension_operations      = false
  custom_data                     = base64encode(local.cloud_init)
  # Read on every boot by nixos/modules/identity.nix: the host key, which
  # decrypts box.yaml.
  user_data = base64encode(tls_private_key.host.private_key_openssh)
  tags      = local.tags

  admin_ssh_key {
    username   = "bootstrap"
    public_key = var.admin_ssh_public_key
  }

  os_disk {
    name                 = "${var.name}-os"
    caching              = "ReadWrite"
    storage_account_type = "StandardSSD_LRS"
    disk_size_gb         = var.os_disk_size_gb
  }

  source_image_reference {
    publisher = var.ubuntu_image.publisher
    offer     = var.ubuntu_image.offer
    sku       = var.ubuntu_image.sku
    version   = var.ubuntu_image.version
  }

  identity {
    type = "SystemAssigned"
  }

  boot_diagnostics {}

  lifecycle {
    # custom_data only matters on first boot; NixOS manages the box after
    # that. Rebuild on purpose with replace=azurerm_linux_virtual_machine.box.
    ignore_changes = [custom_data, source_image_reference]
  }
}

# The box writes its nightly backups, and nothing else.
resource "azurerm_role_assignment" "box_backups" {
  scope                = azurerm_storage_container.backups.id
  role_definition_name = "Storage Blob Data Contributor"
  principal_id         = azurerm_linux_virtual_machine.box.identity[0].principal_id
  principal_type       = "ServicePrincipal"
}
