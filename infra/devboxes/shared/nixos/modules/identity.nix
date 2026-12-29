# The box's identity, kept on the data disk so a rebuilt OS disk does not
# change it:
#   - the SSH host key, /srv/devbox/ssh/ssh_host_ed25519_key. It is the
#     box's sops recipient (box.yaml is decrypted with it) and sshd's host
#     key;
#   - a post-quantum age identity (ML-KEM-768 + X25519),
#     /srv/devbox/ssh/age-pq.key. The host key's age recipient (ssh-to-age)
#     is classic X25519. It has to be, since it must exist before first
#     boot, so box.yaml starts out encrypted to it. The box makes this one
#     on first boot and prints its recipient; once that replaces the host
#     key's in .sops.yaml, every recipient of box.yaml is post-quantum;
#   - Tailscale's node state, /srv/devbox/tailscale (see tailscale.nix),
#     so a rejoin keeps the name h7-devbox instead of h7-devbox-1.
#
# First boot: the host key comes from the VM's user data, read from the
# instance metadata service (root only; builder is blocked from it). The
# owner makes the key before the first boot, encrypts box.yaml to it, and
# Terraform passes the private key as the VM's user data; see
# infra/devboxes/devbox-us-1/secrets/.sops.yaml. With no user data the box keeps the key it
# already has, or makes one, and prints its sops recipient to the serial
# console (`az vm boot-diagnostics get-boot-log`), so box.yaml can be
# re-encrypted to it.
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.devbox.identity;

  setup = pkgs.writeShellApplication {
    name = "devbox-identity";
    runtimeInputs = [
      pkgs.age
      pkgs.coreutils
      pkgs.curl
      pkgs.diffutils
      pkgs.openssh
      pkgs.ssh-to-age
    ];
    text = ''
      umask 077
      now=$(date +%s)

      # /srv/devbox is root's with the sticky bit (storage.nix), so builder
      # cannot rename these once root owns them. It can still make them
      # first, for example on a data disk from an older layout where it
      # owned /srv/devbox. Anything that is not a root-owned directory is
      # moved into a fresh root-only dir (so no name builder made can be in
      # the way) and replaced, before a key is written.
      root_dir() {
        local dir=$1 aside
        for _ in 1 2 3; do
          if [ -d "$dir" ] && [ ! -L "$dir" ] && [ "$(stat -c %u "$dir")" = 0 ]; then
            chown root:root "$dir"
            chmod 0700 "$dir"
            return 0
          fi
          if [ -e "$dir" ] || [ -L "$dir" ]; then
            aside=$(mktemp -d "$dir.untrusted.$now.XXXXXX")
            echo "devbox: $dir is not a root-owned directory, moving it to $aside" >&2
            mv -T "$dir" "$aside/$(basename "$dir")"
          fi
          mkdir -m 0700 "$dir" 2>/dev/null && return 0
        done
        echo "devbox: could not make $dir a root-owned directory" >&2
        exit 1
      }
      root_dir ${cfg.sshDir}
      root_dir ${cfg.tailscaleDir}

      key=${cfg.hostKey}
      tmp=$(mktemp -d ${cfg.sshDir}/.new.XXXXXX)
      trap 'rm -rf "$tmp"' EXIT

      # Install `$1` (a private key file in $tmp) as the host key.
      install_key() {
        ssh-keygen -y -f "$1" > "$1.pub"
        mv -f "$1.pub" "$key.pub"
        mv -f "$1" "$key"
      }

      if curl -sSf --max-time 5 --retry 3 -H Metadata:true -o "$tmp/user-data" \
        "${cfg.imdsUrl}/metadata/instance/compute/userData?api-version=2021-01-01&format=text"; then
        if [ ! -s "$tmp/user-data" ]; then
          echo "devbox: the VM has no user data"
        elif base64 -d "$tmp/user-data" > "$tmp/key" 2>/dev/null &&
          pub=$(ssh-keygen -y -f "$tmp/key" 2>/dev/null) &&
          [[ $pub == "ssh-ed25519 "* ]]; then
          if cmp -s "$tmp/key" "$key"; then
            echo "devbox: host key matches the VM's user data"
          else
            install_key "$tmp/key"
            echo "devbox: host key installed from the VM's user data"
          fi
        else
          echo "devbox: the VM's user data is not an ed25519 SSH private key, ignoring it" >&2
        fi
      else
        echo "devbox: no user data from the instance metadata service" >&2
      fi

      if [ ! -s "$key" ]; then
        echo "devbox: no host key yet, making one"
        ssh-keygen -q -t ed25519 -N "" -C "root@h7-devbox" -f "$tmp/new"
        install_key "$tmp/new"
      fi
      chmod 0600 "$key"
      chmod 0644 "$key.pub"

      echo "devbox: sops recipient for this box: $(ssh-to-age < "$key.pub")"

      age_key=${cfg.ageKey}
      if [ ! -s "$age_key" ]; then
        echo "devbox: no post-quantum age identity yet, making one"
        age-keygen -pq -o "$tmp/age" 2>/dev/null
        mv -f "$tmp/age" "$age_key"
      fi
      chmod 0600 "$age_key"
      echo "devbox: post-quantum sops recipient for this box: $(age-keygen -y "$age_key")"
    '';
  };
in
{
  options.devbox.identity = {
    sshDir = lib.mkOption {
      type = lib.types.str;
      default = "/srv/devbox/ssh";
      readOnly = true;
      description = "Root-only directory on the data disk for the SSH host key.";
    };

    hostKey = lib.mkOption {
      type = lib.types.str;
      default = "${cfg.sshDir}/ssh_host_ed25519_key";
      readOnly = true;
      description = "The SSH host key: sshd's host key and the box's sops recipient.";
    };

    ageKey = lib.mkOption {
      type = lib.types.str;
      default = "${cfg.sshDir}/age-pq.key";
      readOnly = true;
      description = "The box's post-quantum age identity, also a sops identity.";
    };

    tailscaleDir = lib.mkOption {
      type = lib.types.str;
      default = "/srv/devbox/tailscale";
      readOnly = true;
      description = "Root-only directory on the data disk for Tailscale's node state.";
    };

    imdsUrl = lib.mkOption {
      type = lib.types.str;
      default = "http://169.254.169.254";
      readOnly = true;
      description = "The Azure instance metadata service.";
    };
  };

  config = lib.mkMerge [
    {
      systemd.services.devbox-identity = {
        description = "Set up the devbox host key and Tailscale state on the data disk";
        wantedBy = [ "multi-user.target" ];
        requires = [ "devbox-storage.service" ];
        after = [
          "devbox-storage.service"
          "network-online.target"
        ];
        wants = [ "network-online.target" ];
        # Nothing that runs as builder may start before the key is in
        # place (see root_dir in the script).
        before = [
          "devbox-scheduler.service"
          "devbox-rust-toolchain.service"
        ];
        unitConfig.RequiresMountsFor = "/srv/devbox";
        serviceConfig = {
          Type = "oneshot";
          RemainAfterExit = true;
          ExecStart = lib.getExe setup;
          # The recipient line also goes to the serial console.
          StandardOutput = "journal+console";
        };
      };

      services.openssh.hostKeys = [
        {
          type = "ed25519";
          path = cfg.hostKey;
        }
      ];
      systemd.services.sshd-keygen.after = [ "devbox-identity.service" ];
      systemd.services.sshd = {
        after = [ "devbox-identity.service" ];
        wants = [ "devbox-identity.service" ];
      };

      # Install secrets from a systemd unit that waits for the host key,
      # instead of from the activation script, which runs before the data
      # disk is mounted. sops-nix adds RequiresMountsFor for the key.
      sops.useSystemdActivation = true;
      sops.age.sshKeyPaths = [ cfg.hostKey ];
      sops.age.keyFile = cfg.ageKey;
      sops.gnupg.sshKeyPaths = [ ];
    }

    (lib.mkIf (config.sops.secrets != { }) {
      systemd.services.sops-install-secrets = {
        after = [ "devbox-identity.service" ];
        requires = [ "devbox-identity.service" ];
      };
    })
  ];
}
