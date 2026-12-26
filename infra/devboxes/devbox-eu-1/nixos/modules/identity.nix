# The SSH host key: sshd's host key and the box's sops recipient. Terraform
# makes it (../../terraform/secrets.tf) and passes it as the VM's user
# data, so box.yaml can be encrypted to it before the box first boots. This
# unit installs it from the instance metadata service on every boot, before
# sops-nix decrypts anything.
{ lib, pkgs, ... }:

let
  hostKey = "/etc/ssh/ssh_host_ed25519_key";
  setup = pkgs.writeShellApplication {
    name = "devbox-eu-1-identity";
    runtimeInputs = [
      pkgs.coreutils
      pkgs.curl
      pkgs.diffutils
      pkgs.openssh
      pkgs.ssh-to-age
    ];
    text = ''
      umask 077
      mkdir -p /etc/ssh
      tmp=$(mktemp -d)
      trap 'rm -rf "$tmp"' EXIT
      if curl -sSf --max-time 5 --retry 10 --retry-connrefused -H Metadata:true -o "$tmp/user-data" \
        "http://169.254.169.254/metadata/instance/compute/userData?api-version=2021-01-01&format=text" &&
        base64 -d "$tmp/user-data" > "$tmp/key" 2>/dev/null &&
        ssh-keygen -y -f "$tmp/key" > "$tmp/key.pub" 2>/dev/null; then
        if ! cmp -s "$tmp/key" ${hostKey}; then
          mv -f "$tmp/key.pub" ${hostKey}.pub
          mv -f "$tmp/key" ${hostKey}
          echo "devbox-eu-1: host key installed from the VM's user data"
        fi
      else
        echo "devbox-eu-1: no usable host key in the VM's user data" >&2
      fi
      if [ ! -s ${hostKey} ]; then
        ssh-keygen -q -t ed25519 -N "" -C "root@devbox-eu-1" -f ${hostKey}
      fi
      chmod 0600 ${hostKey}
      chmod 0644 ${hostKey}.pub
      echo "devbox-eu-1: sops recipient for this box: $(ssh-to-age < ${hostKey}.pub)"
    '';
  };
in
{
  systemd.services.devbox-eu-1-identity = {
    description = "Install the devbox-eu-1 SSH host key from the VM's user data";
    wantedBy = [ "multi-user.target" ];
    after = [ "network-online.target" ];
    wants = [ "network-online.target" ];
    serviceConfig = {
      Type = "oneshot";
      RemainAfterExit = true;
      ExecStart = lib.getExe setup;
      StandardOutput = "journal+console";
    };
  };

  services.openssh.hostKeys = [
    {
      type = "ed25519";
      path = hostKey;
    }
  ];
  systemd.services.sshd.after = [ "devbox-eu-1-identity.service" ];

  # Decrypt secrets from a unit that waits for the host key.
  sops.useSystemdActivation = true;
  sops.age.sshKeyPaths = [ hostKey ];
  sops.gnupg.sshKeyPaths = [ ];
  systemd.services.sops-install-secrets = {
    after = [ "devbox-eu-1-identity.service" ];
    requires = [ "devbox-eu-1-identity.service" ];
  };
}
