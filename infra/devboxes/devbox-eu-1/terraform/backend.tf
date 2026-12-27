# Its own state: container tfstate-devbox-eu-1 in the devbox state account,
# so applying devbox-eu-1 never reads or writes h7-devbox's state.
# devbox-eu-1-deploy passes the values with -backend-config.
terraform {
  backend "azurerm" {}
}
