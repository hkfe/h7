# Tailscale is the only way in. The auth key (reusable, preauthorized,
# tagged tag:devbox; made by Terraform) comes from sops-nix, so it is
# root-only on disk. SSH is open on the Tailscale interface only.
#
# The node state lives on the data disk (identity.nix), so a rebuilt OS
# disk rejoins as the same node, still named h7-devbox.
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
      # Comes after the unit's own --state, and the last one wins.
      extraDaemonFlags = [ "--state=${config.devbox.identity.tailscaleDir}/tailscaled.state" ];
    };

    # The state directory is made (root-only) by devbox-identity. Wants,
    # not requires, so a failed identity setup does not also stop
    # tailscaled.
    systemd.services.tailscaled = {
      after = [ "devbox-identity.service" ];
      wants = [ "devbox-identity.service" ];
    };
    # The auth key is installed by sops-install-secrets (a unit, see
    # identity.nix), so wait for it.
    systemd.services.tailscaled-autoconnect = {
      after = [ "sops-install-secrets.service" ];
      wants = [ "sops-install-secrets.service" ];
    };

    networking.firewall = {
      enable = true;
      # Nothing else is open: Tailscale gets through with outbound
      # connections only.
      interfaces.tailscale0.allowedTCPPorts = [ 22 ];
    };
  };
}
