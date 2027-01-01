# Users. Agent code runs as `builder`, which has no sudo, no access to
# /run/secrets (sops-nix keeps it root-only) and no access to the
# instance metadata service (see idle-stop.nix). `admin` is for the
# owner's maintenance (nixos-rebuild, logs).
{ config, lib, ... }:

let
  cfg = config.devbox.users;
in
{
  options.devbox.users = {
    authorizedKeys = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = ''
        SSH public keys allowed to log in as `builder` over Tailscale, for
        clients that use OpenSSH keys instead of Tailscale SSH.
      '';
    };

    adminKeys = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "SSH public keys allowed to log in as `admin` (passwordless sudo).";
    };
  };

  config = {
    users.groups.builder = { };
    users.users.builder = {
      isNormalUser = true;
      group = "builder";
      description = "Runs agents' builds and tests";
      openssh.authorizedKeys.keys = cfg.authorizedKeys;
    };

    users.users.admin = {
      isNormalUser = true;
      extraGroups = [ "wheel" ];
      description = "Devbox maintenance";
      openssh.authorizedKeys.keys = cfg.adminKeys;
    };
    security.sudo.wheelNeedsPassword = false;

    # Only root and admins may talk to the Nix daemon.
    nix.settings.allowed-users = [
      "root"
      "@wheel"
    ];

    services.openssh = {
      enable = true;
      # No public IP and no inbound NSG rules anyway; on the box itself
      # SSH is only open on the Tailscale interface (tailscale.nix).
      openFirewall = false;
      settings = {
        PasswordAuthentication = false;
        KbdInteractiveAuthentication = false;
        PermitRootLogin = lib.mkForce "no";
      };
    };
  };
}
