# State lives in the storage account made by ./bootstrap. The values come
# from backend.hcl (gitignored; copy backend.hcl.example):
#   terraform init -backend-config=backend.hcl
terraform {
  backend "azurerm" {}
}
