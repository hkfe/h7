# The box's secrets, made here so the state is a second copy of them.
# devbox-eu-1-deploy phase 1 encrypts them into ../secrets/box.yaml (sops)
# for the box, the owner and Bressie10. Losing outline_secret_key makes the
# encrypted columns in the database unreadable.

# The box's SSH host key. Its age recipient (ssh-to-age) is known before
# first boot, so box.yaml can be encrypted to it in advance. The box reads
# it from the VM's user data at boot (nixos/modules/identity.nix).
resource "tls_private_key" "host" {
  algorithm = "ED25519"
}

resource "random_id" "outline_secret_key" {
  byte_length = 32
}

resource "random_id" "outline_utils_secret" {
  byte_length = 32
}

# Outline's client secret at tsidp. The box writes the client into tsidp's
# state (nixos/modules/tsidp.nix), so no one registers it by hand.
resource "random_password" "outline_oidc_client_secret" {
  length  = 48
  special = false
}
