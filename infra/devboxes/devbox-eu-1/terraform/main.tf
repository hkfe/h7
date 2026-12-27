data "azurerm_client_config" "current" {}

locals {
  tags = merge({ project = "h7", component = "devbox-eu-1", purpose = "outline", managed_by = "terraform" }, var.tags)
}

# The bootstrap (README.md) makes the resource group, because the deploy
# identity only has roles on it. The first apply adopts it.
import {
  to = azurerm_resource_group.box
  id = "/subscriptions/${var.subscription_id}/resourceGroups/${var.resource_group_name}"
}

resource "azurerm_resource_group" "box" {
  name     = var.resource_group_name
  location = var.location
  tags     = local.tags
}

locals {
  budget_start_date = "${formatdate("YYYY-MM", timestamp())}-01T00:00:00Z"
}

resource "azurerm_consumption_budget_resource_group" "box" {
  name              = "${var.name}-monthly"
  resource_group_id = azurerm_resource_group.box.id
  amount            = var.budget_amount
  time_grain        = "Monthly"

  time_period {
    start_date = local.budget_start_date
  }

  notification {
    enabled        = true
    threshold      = 80
    operator       = "GreaterThan"
    threshold_type = "Actual"
    contact_emails = var.budget_alert_emails
  }

  notification {
    enabled        = true
    threshold      = 100
    operator       = "GreaterThan"
    threshold_type = "Forecasted"
    contact_emails = var.budget_alert_emails
  }

  lifecycle {
    ignore_changes = [time_period]
  }
}
