# Read by the devbox CLI config (tools/devbox) and the sops secrets.

output "resource_group" {
  value = azurerm_resource_group.devbox.name
}

output "vm_name" {
  value = azurerm_linux_virtual_machine.box.name
}

output "subscription_id" {
  value = var.subscription_id
}

output "tailscale_host" {
  value = var.tailscale_hostname
}

output "startstop_client_id" {
  value = azuread_application.startstop.client_id
}

output "tenant_id" {
  value = data.azurerm_client_config.current.tenant_id
}

# Secrets for infra/devboxes/devbox-us-1/secrets (sops). Read with
# `terraform output -raw <name>`; never commit them in plain text.

output "startstop_client_secret" {
  description = "Goes into secrets/client.yaml as client_secret."
  value       = azuread_application_password.startstop.value
  sensitive   = true
}

output "tailscale_auth_key" {
  description = "Goes into secrets/box.yaml for sops-nix."
  value       = tailscale_tailnet_key.box.key
  sensitive   = true
}

output "box_ssh_host_public_key" {
  description = "The box's SSH host key. `ssh-to-age` turns it into the box's age recipient for secrets/.sops.yaml."
  value       = trimspace(tls_private_key.host.public_key_openssh)
}

# The tailnet policy, so the pull request plan can show whether it changes
# (it cannot plan tailscale_acl, see tailscale.tf). Sensitive: it lists the
# Tailscale logins.
output "tailscale_policy" {
  description = "The tailnet policy that tailscale_acl applies."
  value       = local.tailscale_acl
  sensitive   = true
}
