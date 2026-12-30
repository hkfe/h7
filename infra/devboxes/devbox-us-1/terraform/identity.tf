# The start/stop service principal that `devbox up` and `devbox down` use.
# Its secret goes into infra/devboxes/devbox-us-1/secrets/client.yaml (sops), readable by
# the owner and Bressie10, so Bressie10 needs no Azure account.
resource "azuread_application" "startstop" {
  display_name = "${var.name_prefix}-startstop"
  owners       = [data.azuread_client_config.current.object_id]
}

resource "azuread_service_principal" "startstop" {
  client_id = azuread_application.startstop.client_id
  owners    = [data.azuread_client_config.current.object_id]
}

resource "azuread_application_password" "startstop" {
  application_id = azuread_application.startstop.id
  display_name   = "devbox client"
}
