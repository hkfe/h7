resource "azurerm_virtual_network" "devbox" {
  name                = "${var.name_prefix}-vnet"
  location            = azurerm_resource_group.devbox.location
  resource_group_name = azurerm_resource_group.devbox.name
  address_space       = ["10.42.0.0/16"]
  tags                = local.tags
}

resource "azurerm_subnet" "box" {
  name                            = "box"
  resource_group_name             = azurerm_resource_group.devbox.name
  virtual_network_name            = azurerm_virtual_network.devbox.name
  address_prefixes                = ["10.42.1.0/24"]
  default_outbound_access_enabled = false
}

# No inbound traffic at all. The explicit deny sits above Azure's default
# rules (65000+), which would otherwise allow VNet and load balancer traffic.
# Tailscale only needs outbound connections.
resource "azurerm_network_security_group" "box" {
  name                = "${var.name_prefix}-nsg"
  location            = azurerm_resource_group.devbox.location
  resource_group_name = azurerm_resource_group.devbox.name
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

# Outbound only: package downloads, GitHub, Tailscale. The box has its own
# Standard public IP, which replaces a NAT gateway that cost about 30 EUR a
# month. Standard public IPs accept no inbound traffic unless an NSG rule
# allows it, and the NSG above denies all of it, so the box still has no
# open port. It also lets Tailscale connect peers directly.
resource "azurerm_public_ip" "box" {
  name                = "${var.name_prefix}-ip"
  location            = azurerm_resource_group.devbox.location
  resource_group_name = azurerm_resource_group.devbox.name
  allocation_method   = "Static"
  sku                 = "Standard"
  tags                = local.tags
}

resource "azurerm_network_interface" "box" {
  name                           = "${var.name_prefix}-nic"
  location                       = azurerm_resource_group.devbox.location
  resource_group_name            = azurerm_resource_group.devbox.name
  accelerated_networking_enabled = true
  tags                           = local.tags

  ip_configuration {
    name                          = "internal"
    subnet_id                     = azurerm_subnet.box.id
    private_ip_address_allocation = "Dynamic"
    public_ip_address_id          = azurerm_public_ip.box.id
  }
}
