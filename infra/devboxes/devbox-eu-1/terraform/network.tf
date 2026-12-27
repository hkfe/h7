resource "azurerm_virtual_network" "box" {
  name                = "${var.name}-vnet"
  location            = azurerm_resource_group.box.location
  resource_group_name = azurerm_resource_group.box.name
  address_space       = ["10.43.0.0/16"]
  tags                = local.tags
}

resource "azurerm_subnet" "box" {
  name                            = "box"
  resource_group_name             = azurerm_resource_group.box.name
  virtual_network_name            = azurerm_virtual_network.box.name
  address_prefixes                = ["10.43.1.0/24"]
  default_outbound_access_enabled = false
}

# No inbound traffic at all, as on h7-devbox. Tailscale only needs outbound
# connections; the wiki is served by `tailscale serve` on the tailnet.
resource "azurerm_network_security_group" "box" {
  name                = "${var.name}-nsg"
  location            = azurerm_resource_group.box.location
  resource_group_name = azurerm_resource_group.box.name
  tags                = local.tags

  security_rule {
    name                       = "deny-all-inbound"
    priority                   = 4096
    direction                  = "Inbound"
    access                     = "Deny"
    protocol                   = "*"
    source_port_range          = "*"
    destination_port_range     = "*"
    source_address_prefix      = "*"
    destination_address_prefix = "*"
  }
}

resource "azurerm_subnet_network_security_group_association" "box" {
  subnet_id                 = azurerm_subnet.box.id
  network_security_group_id = azurerm_network_security_group.box.id
}

# Outbound only (the subnet has no default outbound access). A Standard
# public IP takes no inbound traffic the NSG does not allow, and it lets
# Tailscale connect peers directly.
resource "azurerm_public_ip" "box" {
  name                = "${var.name}-ip"
  location            = azurerm_resource_group.box.location
  resource_group_name = azurerm_resource_group.box.name
  allocation_method   = "Static"
  sku                 = "Standard"
  tags                = local.tags
}

resource "azurerm_network_interface" "box" {
  name                = "${var.name}-nic"
  location            = azurerm_resource_group.box.location
  resource_group_name = azurerm_resource_group.box.name
  tags                = local.tags

  ip_configuration {
    name                          = "internal"
    subnet_id                     = azurerm_subnet.box.id
    private_ip_address_allocation = "Dynamic"
    public_ip_address_id          = azurerm_public_ip.box.id
  }
}
