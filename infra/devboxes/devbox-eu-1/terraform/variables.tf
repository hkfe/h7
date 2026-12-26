variable "subscription_id" {
  description = "Azure subscription."
  type        = string
}

variable "name" {
  description = "Name of the deployment: the VM, its Tailscale hostname and the prefix of every resource."
  type        = string
  default     = "devbox-eu-1"
}

variable "location" {
  description = "Azure region. Named eu-1, but westus3 is where Standard_B2pls_v2 is cheapest and has quota."
  type        = string
  default     = "westus3"
}

variable "resource_group_name" {
  description = "Resource group, made by the bootstrap (README.md)."
  type        = string
  default     = "h7-devbox-eu-1"
}

variable "vm_size" {
  description = "2 Arm vCPUs, 4 GiB, burstable. Outline, Postgres, Redis and tsidp need about 1.5 GiB."
  type        = string
  default     = "Standard_B2pls_v2"
}

variable "os_disk_size_gb" {
  description = "Standard SSD OS disk (E4 at 32 GB). Holds everything: the wiki is a few GB at most."
  type        = number
  default     = 32
}

variable "storage_account_name" {
  description = "Backups and the Nix binary cache. The NixOS config names it too (nixos/configuration.nix)."
  type        = string
  default     = "h7devboxeu1"
}

variable "admin_ssh_public_key" {
  description = "SSH public key for the bootstrap admin user Azure requires. Unreachable: no inbound rules."
  type        = string
}

variable "ubuntu_image" {
  description = "Arm64 Generation 2 Ubuntu that nixos-infect turns into NixOS. 22.04 has no separate /boot partition."
  type = object({
    publisher = string
    offer     = string
    sku       = string
    version   = string
  })
  default = {
    publisher = "Canonical"
    offer     = "0001-com-ubuntu-server-jammy"
    sku       = "22_04-lts-arm64"
    version   = "latest"
  }
}

variable "nixos_infect_rev" {
  description = "Pinned commit of github.com/elitak/nixos-infect."
  type        = string
  default     = "40f62a680bb0e8f2f607d79abfaaecd99d59401c"
}

variable "nixos_channel" {
  description = "Channel nixos-infect installs before the first switch to the flake. Not 26.05 or later: nixos-infect needs the scripted stage 1 to act on /etc/NIXOS_LUSTRATE, which 26.11 removed and 26.05 turns off by default. Same as h7-devbox."
  type        = string
  default     = "nixos-25.11"
}

variable "nixos_flake" {
  description = "Flake the box switches to on first boot."
  type        = string
  default     = "github:hkfe/h7?dir=infra/devboxes/devbox-eu-1/nixos#devbox-eu-1"
}

variable "nix_cache_public_key" {
  description = "Public key of the Nix cache in the storage account (container nix-cache). devbox-eu-1-deploy signs with the private half."
  type        = string
  default     = "h7-devbox-eu-1-1:dr1MW8KgK797IJcZ8K1/JArJFrqX2xD/SHN3HBC2zv4="
}

variable "cache_principal_id" {
  description = "Object ID of the h7-devbox-eu-1-github-cache service principal, which uploads to the Nix cache."
  type        = string
}

variable "tailscale_tailnet" {
  description = "Tailnet name, as shown in the Tailscale admin console."
  type        = string
}

variable "tailscale_oauth_client_id" {
  description = "Tailscale OAuth client ID."
  type        = string
}

variable "tailscale_oauth_client_secret" {
  description = "Tailscale OAuth client secret."
  type        = string
  sensitive   = true
}

variable "vercel_dns_token" {
  description = "Vercel access token for the adam.lol team, for the box's ACME DNS challenge (docs.intra.adam.lol). Empty: the box stays on its ts.net name."
  type        = string
  sensitive   = true
  default     = ""
}

variable "tailscale_key_expiry_days" {
  description = "Lifetime of the auth keys. Tailscale allows at most 90 days; nodes stay joined after it."
  type        = number
  default     = 90
}

variable "budget_amount" {
  description = "Monthly budget for the resource group, in the billing currency."
  type        = number
  default     = 40
}

variable "budget_alert_emails" {
  description = "Who gets budget alerts. Sensitive so the addresses stay out of the public logs."
  type        = list(string)
  sensitive   = true
}

variable "tags" {
  description = "Extra tags for every resource."
  type        = map(string)
  default     = {}
}

variable "tailnet_dns_suffix" {
  description = "The tailnet's MagicDNS suffix. The NixOS config uses the same one."
  type        = string
  default     = "tail9d2e7c.ts.net"
}
