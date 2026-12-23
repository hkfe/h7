# The box's SSH host key. Made here so its age recipient (ssh-to-age) is
# known before the box first boots, and the sops secrets can be encrypted to
# it in advance. It is stored in Terraform state, which is private.
resource "tls_private_key" "host" {
  algorithm = "ED25519"
}

locals {
  bootstrap_nix = templatefile("${path.module}/templates/devbox-bootstrap.nix.tftpl", {
    nixos_flake      = var.nixos_flake
    deadline_minutes = var.first_switch_deadline_minutes
  })

  cloud_init = templatefile("${path.module}/templates/cloud-init.yaml.tftpl", {
    host_private_key = trimspace(tls_private_key.host.private_key_openssh)
    host_public_key  = trimspace(tls_private_key.host.public_key_openssh)
    bootstrap_nix    = local.bootstrap_nix
    nixos_infect_rev = var.nixos_infect_rev
    nixos_channel    = var.nixos_channel
    deadline_minutes = var.first_switch_deadline_minutes
  })
}

resource "azurerm_linux_virtual_machine" "box" {
  name                            = var.name_prefix
  computer_name                   = var.tailscale_hostname
  location                        = azurerm_resource_group.devbox.location
  resource_group_name             = azurerm_resource_group.devbox.name
  size                            = var.vm_size
  admin_username                  = var.admin_username
  disable_password_authentication = true
  network_interface_ids           = [azurerm_network_interface.box.id]
  allow_extension_operations      = false
  custom_data                     = base64encode(local.cloud_init)
  tags                            = local.tags

  admin_ssh_key {
    username   = var.admin_username
    public_key = var.admin_ssh_public_key
  }

  os_disk {
    name                 = "${var.name_prefix}-os"
    caching              = "ReadWrite"
    storage_account_type = "Premium_LRS"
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

  # Serial console and boot logs, for when the first switch goes wrong.
  boot_diagnostics {}

  lifecycle {
    # custom_data only matters on first boot; after that NixOS manages the
    # box from the flake. Rebuild on purpose with
    # `terraform apply -replace=azurerm_linux_virtual_machine.box`.
    ignore_changes = [custom_data, source_image_reference]
  }
}

# Repo mirror, slot checkouts and targets, sccache. Survives OS rebuilds.
# Shows up as LUN 0 (/dev/disk/azure/scsi1/lun0); NixOS formats and mounts it
# at /srv/devbox.
resource "azurerm_managed_disk" "data" {
  name                 = "${var.name_prefix}-data"
  location             = azurerm_resource_group.devbox.location
  resource_group_name  = azurerm_resource_group.devbox.name
  storage_account_type = "Premium_LRS"
  create_option        = "Empty"
  disk_size_gb         = var.data_disk_size_gb
  tags                 = local.tags

  lifecycle {
    prevent_destroy = true
  }
}

resource "azurerm_virtual_machine_data_disk_attachment" "data" {
  managed_disk_id    = azurerm_managed_disk.data.id
  virtual_machine_id = azurerm_linux_virtual_machine.box.id
  lun                = 0
  # Build caches only: everything on the disk can be rebuilt.
  caching = "ReadWrite"
}
