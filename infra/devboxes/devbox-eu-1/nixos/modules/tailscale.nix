# Tailscale is the only way in. The node joins as devbox-eu-1 (tagged
# tag:devbox-eu-1 by its auth key). Until docs.nix is on, it serves Outline
# over HTTPS on its ts.net name with `tailscale serve`, which terminates TLS
# with a Let's Encrypt certificate and proxies WebSockets (live
# collaboration); after, nginx does (docs.nix). Never funnel. SSH is
# Tailscale SSH, for the owner as admin.
{
  config,
  lib,
  pkgs,
  ...
}:

{
  sops.secrets.tailscale_auth_key = { };

  services.tailscale = {
    enable = true;
    authKeyFile = config.sops.secrets.tailscale_auth_key.path;
    extraUpFlags = [
      "--ssh"
      "--hostname=devbox-eu-1"
    ];
  };

  systemd.services.tailscaled-autoconnect = {
    after = [
      "sops-install-secrets.service"
      "devbox-eu-1-identity.service"
    ];
    wants = [
      "sops-install-secrets.service"
      "devbox-eu-1-identity.service"
    ];
  };

  # https://devbox-eu-1.<tailnet>.ts.net -> Outline on 127.0.0.1:3000. The
  # serve config is kept in tailscaled's state; setting it again is a no-op.
  systemd.services.tailscale-serve-outline = lib.mkIf (!config.devbox.docs.enable) {
    description = "Serve Outline on the tailnet over HTTPS";
    wantedBy = [ "multi-user.target" ];
    after = [
      "tailscaled.service"
      "tailscaled-autoconnect.service"
    ];
    wants = [ "tailscaled-autoconnect.service" ];
    path = [ config.services.tailscale.package ];
    unitConfig.StartLimitIntervalSec = 0;
    serviceConfig = {
      Type = "oneshot";
      RemainAfterExit = true;
      Restart = "on-failure";
      RestartSec = "30s";
    };
    script = ''
      set -eu
      tailscale status > /dev/null
      tailscale serve --bg --https=443 http://127.0.0.1:${toString config.services.outline.port}
    '';
  };

  networking.firewall = {
    enable = true;
    # Nothing else is open; Tailscale gets through with outbound
    # connections. 443 is serve's, inside tailscaled, or nginx's (docs.nix).
    interfaces.tailscale0.allowedTCPPorts = [ 22 ];
  };
}
