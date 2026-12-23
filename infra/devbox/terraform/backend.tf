# State lives in the storage account made by ../bootstrap/bootstrap.ps1.
# devbox-deploy passes the values with -backend-config; locally they come
# from backend.hcl (gitignored; copy backend.hcl.example).
terraform {
  backend "azurerm" {}
}
