variable "subscription_id" {
  description = "Azure subscription that holds the devbox."
  type        = string
}

variable "location" {
  description = "Azure region. The F-series v6 quota is approved in East US."
  type        = string
  default     = "eastus"
}

variable "resource_group_name" {
  description = "Resource group for the devbox."
  type        = string
  default     = "h7-devbox"
}

variable "name_prefix" {
  description = "Prefix for resource names."
  type        = string
  default     = "h7-devbox"
}

variable "vm_size" {
  description = "VM size. The default is AMD F-series v6: 32 physical cores (no SMT), 128 GB RAM, Generation 2 and NVMe disks only."
  type        = string
  default     = "Standard_F32as_v6"
}

variable "spot" {
  description = "Run the VM as an Azure Spot VM (about 0.42 instead of 1.99 EUR an hour for Standard_F32as_v6 in East US). Azure may evict it, with about 30 seconds' notice, when it needs the capacity; devbox run then starts it again and re-submits the job. Needs Spot vCPU quota (Total Regional Low-priority vCPUs) in the region. Changing it replaces the VM: a new OS disk and first boot, the data disk stays."
  type        = bool
  default     = true
}

variable "os_disk_size_gb" {
  description = "OS disk size. The OS disk is disposable and rebuilt from the flake."
  type        = number
  default     = 128
}

variable "data_disk_size_gb" {
  description = "Persistent Premium SSD data disk, mounted at /srv/devbox. 512 GB (P20): eight busy slots filled 128 GB to 180 GB, and there are 16. Growing it is an in-place update and NixOS grows the file system at the next boot; shrinking means replacing the disk (its contents are lost)."
  type        = number
  default     = 512
}

variable "admin_username" {
  description = "Bootstrap admin user Azure requires. Unreachable: the box has no inbound rules."
  type        = string
  default     = "bootstrap"
}

variable "admin_ssh_public_key" {
  description = "SSH public key for the bootstrap admin user (the owner's)."
  type        = string
}

variable "ubuntu_image" {
  description = "Ubuntu image the VM starts from before nixos-infect turns it into NixOS. Generation 2 (UEFI) with NVMe support, as v6 sizes require. 22.04 has no separate /boot partition, which nixos-infect cannot carry over."
  type = object({
    publisher = string
    offer     = string
    sku       = string
    version   = string
  })
  default = {
    publisher = "Canonical"
    offer     = "0001-com-ubuntu-server-jammy"
    sku       = "22_04-lts-gen2"
    version   = "latest"
  }
}

variable "nixos_infect_rev" {
  description = "Pinned commit of github.com/elitak/nixos-infect."
  type        = string
  default     = "40f62a680bb0e8f2f607d79abfaaecd99d59401c"
}

variable "nixos_channel" {
  description = "Channel nixos-infect installs before the first switch to the flake."
  type        = string
  default     = "nixos-25.11"
}

variable "nixos_flake" {
  description = "Flake the box switches to on first boot."
  type        = string
  default     = "github:hkfe/h7?dir=infra/devbox/nixos#devbox"
}

variable "tailscale_tailnet" {
  description = "Tailnet name, as shown in the Tailscale admin console."
  type        = string
}

variable "tailscale_oauth_client_id" {
  description = "Tailscale OAuth client ID for Terraform."
  type        = string
}

variable "tailscale_oauth_client_secret" {
  description = "Tailscale OAuth client secret for Terraform."
  type        = string
  sensitive   = true
}

variable "first_switch_deadline_minutes" {
  description = "Time limit for each first-boot stage (nixos-infect on Ubuntu, then the first switch to the flake). Past it, the box deallocates itself."
  type        = number
  default     = 90

  validation {
    condition     = var.first_switch_deadline_minutes >= 30
    error_message = "Give the first switch at least 30 minutes."
  }
}

variable "tailscale_users" {
  description = "Tailscale logins allowed to reach the box (some are personal email addresses)."
  type        = list(string)
  # The repo is public and so are its Actions logs: never print these in a plan.
  sensitive = true

  validation {
    condition     = length(var.tailscale_users) > 0
    error_message = "List at least one Tailscale login."
  }
}

variable "tailscale_admin_login" {
  description = "The one Tailscale login that may SSH into the box as `admin` (passwordless sudo) for emergency maintenance. The owner's public GitHub login, so not a secret; contributors in tailscale_users only get `builder`."
  type        = string
  default     = "hkfe@github"
}

variable "tailscale_hostname" {
  description = "The box's Tailscale machine name. The NixOS config must use the same hostname."
  type        = string
  default     = "h7-devbox"
}

variable "tailscale_key_expiry_days" {
  description = "Lifetime of the box's auth key. Tailscale allows at most 90 days."
  type        = number
  default     = 90
}

variable "budget_amount" {
  description = "Monthly budget for the devbox resource group, in the billing currency."
  type        = number
  default     = 250
}

variable "budget_alert_emails" {
  description = "Who gets budget alerts. Sensitive so the addresses stay out of plan output, which is public on this repo."
  type        = list(string)
  sensitive   = true

  validation {
    condition     = length(var.budget_alert_emails) > 0
    error_message = "List at least one email address."
  }
}

variable "budget_start_date" {
  description = "First day of the first budget month, RFC 3339. Leave null for the first day of the month of the first apply (Azure rejects a past month)."
  type        = string
  default     = null
}

variable "tags" {
  description = "Extra tags for every resource."
  type        = map(string)
  default     = {}
}
