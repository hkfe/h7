output "resource_group" {
  value = azurerm_resource_group.box.name
}

output "vm_name" {
  value = var.name
}

output "url" {
  value = "https://${var.name}.${var.tailnet_dns_suffix}"
}

output "nix_cache_url" {
  value = local.nix_cache_url
}

output "storage_account" {
  value = azurerm_storage_account.box.name
}

output "box_ssh_host_public_key" {
  description = "`ssh-to-age` turns it into the box's age recipient for ../secrets/.sops.yaml."
  value       = trimspace(tls_private_key.host.public_key_openssh)
}

# Secrets for ../secrets/box.yaml. Never print them.
output "box_secrets" {
  description = "Encrypted into ../secrets/box.yaml by devbox-eu-1-deploy: phase 1, a renewed auth key, or a key box.yaml lacks."
  sensitive   = true
  value = merge(
    {
      tailscale_auth_key         = tailscale_tailnet_key.box.key
      tsidp_auth_key             = tailscale_tailnet_key.idp.key
      outline_secret_key         = random_id.outline_secret_key.hex
      outline_utils_secret       = random_id.outline_utils_secret.hex
      outline_oidc_client_secret = random_password.outline_oidc_client_secret.result
    },
    # Its presence in box.yaml turns on docs.intra.adam.lol (nixos/modules/docs.nix).
    var.vercel_dns_token == "" ? {} : { vercel_dns_token = var.vercel_dns_token },
  )
}
