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
  # The NixOS side reads the host key from the instance metadata service's
  # userData on every boot and keeps it on the data disk
  # (infra/devboxes/shared/nixos/modules/identity.nix). custom_data only reaches
  # Ubuntu, so without this the box would make a new key that box.yaml is
  # not encrypted to.
  user_data = base64encode(tls_private_key.host.private_key_openssh)
  # v6 sizes have no SCSI controller: the OS and data disks are NVMe.
  disk_controller_type = "NVMe"
  tags                 = local.tags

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
    # box from the flake. Rebuild on purpose by running devbox-deploy with
    # replace=azurerm_linux_virtual_machine.box.
    # The hold tag belongs to `devbox hold`; an apply must not clear it.
    ignore_changes = [custom_data, source_image_reference, tags["devbox-hold-until"]]
  }
}

# Repo mirror, slot checkouts and targets, sccache. Survives OS rebuilds.
# Attached at LUN 1. On NVMe sizes it is namespace 3 (LUN + 2); the NixOS
# config links it to /dev/disk/by-lun/1, formats it and mounts it at
# /srv/devbox (infra/devboxes/shared/nixos/modules/storage.nix). Raising
# data_disk_size_gb grows the disk in place; NixOS grows the ext4 file
# system to match at the next boot (autoResize in storage.nix).
#
# Standard SSD (E20 at 512 GB): about 35 instead of 67 EUR a month for a
# Premium P20, for less IOPS and throughput on disk-heavy build steps.
# Changing storage_account_type is an in-place update, but Azure only
# changes a disk's type while its VM is deallocated. If the VM is running,
# the provider powers it off, deallocates it, changes the disk and starts
# it again, so the apply kills any running jobs: stop the box first.
# The OS disk stays Premium: it holds /nix/store and the toolchains.
resource "azurerm_managed_disk" "data" {
  name                 = "${var.name_prefix}-data"
  location             = azurerm_resource_group.devbox.location
  resource_group_name  = azurerm_resource_group.devbox.name
  storage_account_type = "StandardSSD_LRS"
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
  lun                = 1
  # Build caches only: everything on the disk can be rebuilt.
  caching = "ReadWrite"
}
