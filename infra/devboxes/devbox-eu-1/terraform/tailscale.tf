# Auth keys for the two nodes on the box. The tags, and who may reach them,
# are in infra/devbox/terraform/tailscale.tf, which owns the whole tailnet
# policy. Reusable so an OS rebuild can rejoin; the nodes stay joined after
# a key expires. Renew with devbox-eu-1-deploy replace=<key>.
resource "tailscale_tailnet_key" "box" {
  reusable      = true
  ephemeral     = false
  preauthorized = true
  expiry        = var.tailscale_key_expiry_days * 86400
  tags          = ["tag:devbox-eu-1"]
  description   = "h7 devbox-eu-1"
}

resource "tailscale_tailnet_key" "idp" {
  reusable      = true
  ephemeral     = false
  preauthorized = true
  expiry        = var.tailscale_key_expiry_days * 86400
  tags          = ["tag:idp"]
  description   = "h7 devbox-eu-1 tsidp"
}
