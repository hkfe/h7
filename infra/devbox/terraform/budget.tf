# Monthly budget on the devbox resource group, with email alerts at 80%
# actual spend and 100% forecast spend.
resource "azurerm_consumption_budget_resource_group" "devbox" {
  name              = "${var.name_prefix}-monthly"
  resource_group_id = azurerm_resource_group.devbox.id
  amount            = var.budget_amount
  time_grain        = "Monthly"

  time_period {
    start_date = var.budget_start_date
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
