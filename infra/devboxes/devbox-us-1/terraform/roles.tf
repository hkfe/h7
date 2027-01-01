# Custom roles. Azure only lets custom roles be assignable at resource group
# scope or above, so each is defined on the resource group and assigned on
# the VM alone.

# The box's own identity may only deallocate itself (idle auto-stop) and
# read its own tags (the hold, devbox-hold-until, that the idle check
# honours; infra/devboxes/shared/nixos/modules/idle-stop.nix).
resource "azurerm_role_definition" "self_deallocate" {
  name        = "${var.name_prefix}-self-deallocate"
  scope       = azurerm_resource_group.devbox.id
  description = "Deallocate the devbox VM and read its tags. Assigned to the box's own identity."

  permissions {
    actions = [
      "Microsoft.Compute/virtualMachines/deallocate/action",
      "Microsoft.Resources/tags/read",
    ]
  }

  assignable_scopes = [azurerm_resource_group.devbox.id]
}

resource "azurerm_role_assignment" "box_self_deallocate" {
  scope              = azurerm_linux_virtual_machine.box.id
  role_definition_id = azurerm_role_definition.self_deallocate.role_definition_resource_id
  principal_id       = azurerm_linux_virtual_machine.box.identity[0].principal_id
  principal_type     = "ServicePrincipal"
}

# The start/stop service principal may start, deallocate and read this VM.
# Power state is only in the instance view, which needs instanceView/read.
# It also reads and writes the VM's tags through the Tags API, for the hold
# (`devbox hold`, tag devbox-hold-until): tags/write changes tags only, not
# the VM, and the assignment below scopes it to this VM.
resource "azurerm_role_definition" "startstop" {
  name        = "${var.name_prefix}-startstop"
  scope       = azurerm_resource_group.devbox.id
  description = "Start, deallocate and read the devbox VM, and set its tags. Assigned to the devbox client."

  permissions {
    actions = [
      "Microsoft.Compute/virtualMachines/start/action",
      "Microsoft.Compute/virtualMachines/deallocate/action",
      "Microsoft.Compute/virtualMachines/read",
      "Microsoft.Compute/virtualMachines/instanceView/read",
      "Microsoft.Resources/tags/read",
      "Microsoft.Resources/tags/write",
    ]
  }

  assignable_scopes = [azurerm_resource_group.devbox.id]
}

resource "azurerm_role_assignment" "startstop" {
  scope              = azurerm_linux_virtual_machine.box.id
  role_definition_id = azurerm_role_definition.startstop.role_definition_resource_id
  principal_id       = azuread_service_principal.startstop.object_id
  principal_type     = "ServicePrincipal"
}
