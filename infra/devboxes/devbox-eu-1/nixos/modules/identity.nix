# The SSH host key: sshd's host key and the box's sops recipient. Terraform
# makes it (../../terraform/secrets.tf) and passes it as the VM's user
# data, so box.yaml can be encrypted to it before the box first boots. This
# unit installs it from the instance metadata service on every boot.
#
# sops-nix decrypts the secrets before sysinit.target, with the key already
# on disk. It cannot wait for this unit, which needs the network and so runs
# after sysinit.target: that ordering cycle makes systemd skip
# sops-install-secrets, and the box boots with no secrets and never joins
# the tailnet. Instead this unit runs sops-install-secrets again when it
# changed the key (a new VM) or when the first run did not succeed, and the
# units that read secrets start after this one.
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
      pkgs.systemd
    ];
    text = ''
      umask 077
      changed=0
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
          changed=1
          echo "devbox-eu-1: host key installed from the VM's user data"
        fi
      else
        echo "devbox-eu-1: no usable host key in the VM's user data" >&2
      fi
      if [ ! -s ${hostKey} ]; then
        ssh-keygen -q -t ed25519 -N "" -C "root@devbox-eu-1" -f ${hostKey}
        changed=1
      fi
      chmod 0600 ${hostKey}
      chmod 0644 ${hostKey}.pub
      echo "devbox-eu-1: sops recipient for this box: $(ssh-to-age < ${hostKey}.pub)"
      if [ "$changed" = 1 ] || ! systemctl is-active --quiet sops-install-secrets.service; then
        if systemctl restart sops-install-secrets.service; then
          echo "devbox-eu-1: secrets decrypted"
        else
          echo "devbox-eu-1: sops-install-secrets failed (journalctl -u sops-install-secrets)" >&2
        fi
      fi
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

  # Decrypt secrets from a unit, which this one can run again (see above).
  # Units that read secrets order themselves after both.
  sops.useSystemdActivation = true;
  sops.age.sshKeyPaths = [ hostKey ];
  sops.gnupg.sshKeyPaths = [ ];
}
