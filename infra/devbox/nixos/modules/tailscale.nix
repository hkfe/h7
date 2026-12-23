# Tailscale is the only way in. The auth key (reusable, preauthorized,
# tagged tag:devbox; made by Terraform) comes from sops-nix, so it is
# root-only on disk. SSH is open on the Tailscale interface only.
{ config, lib, ... }:

let
  cfg = config.devbox.tailscale;
in
{
  options.devbox.tailscale = {
    enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Join the tailnet with the auth key from sops.";
    };

    hostName = lib.mkOption {
      type = lib.types.str;
      default = "h7-devbox";
      description = "Name on the tailnet; clients use it as tailscale_host.";
    };
  };

  config = lib.mkIf cfg.enable {
    sops.secrets.tailscale_auth_key = { };

    services.tailscale = {
      enable = true;
      authKeyFile = config.sops.secrets.tailscale_auth_key.path;
      extraUpFlags = [
        "--ssh"
        "--hostname=${cfg.hostName}"
      ];
    };

    networking.firewall = {
      enable = true;
      # Nothing else is open: Tailscale gets through with outbound
      # connections only.
      interfaces.tailscale0.allowedTCPPorts = [ 22 ];
    };
  };
}
