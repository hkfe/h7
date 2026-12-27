# Outline, with local Postgres and Redis (made by the module) and
# attachments on local disk (/var/lib/outline/data). It listens on
# localhost:3000. docs.nix serves it at https://docs.intra.adam.lol (once
# box.yaml holds vercel_dns_token); before that, tailscale.nix serves it on
# the ts.net name. Sign-in is OIDC through tsidp (tsidp.nix).
{ config, pkgs, ... }:

let
  names = import ./names.nix;
in
{
  sops.secrets.outline_secret_key.owner = config.services.outline.user;
  sops.secrets.outline_utils_secret.owner = config.services.outline.user;

  services.outline = {
    enable = true;
    # Outline's front-end build needs a large Node heap (upstream's
    # Dockerfile gives it 24 GB). devbox-eu-1-deploy builds it on a 16 GB
    # runner and pushes it to the box's Nix cache; the box never builds it.
    package = pkgs.outline.overrideAttrs (old: {
      env = (old.env or { }) // {
        NODE_OPTIONS = "--max-old-space-size=12288";
      };
    });
    publicUrl = if config.devbox.docs.enable then names.docsUrl else names.tsUrl;
    port = 3000;
    forceHttps = true;
    databaseUrl = "local";
    redisUrl = "local";
    storage.storageType = "local";
    secretKeyFile = config.sops.secrets.outline_secret_key.path;
    utilsSecretFile = config.sops.secrets.outline_utils_secret.path;
    concurrency = 1;
    enableUpdateCheck = false;
    oidcAuthentication = {
      clientId = names.oidcClientId;
      clientSecretFile = config.sops.secrets.outline_oidc_client_secret.path;
      authUrl = "${names.idpUrl}/authorize";
      tokenUrl = "${names.idpUrl}/token";
      userinfoUrl = "${names.idpUrl}/userinfo";
      usernameClaim = "preferred_username";
      displayName = "Tailscale";
      scopes = [
        "openid"
        "profile"
        "email"
      ];
    };
  };

  systemd.services.outline = {
    after = [
      "sops-install-secrets.service"
      "devbox-eu-1-identity.service"
    ];
    wants = [
      "sops-install-secrets.service"
      "devbox-eu-1-identity.service"
    ];
    environment = {
      # Outline refuses outgoing requests to non-unicast addresses (an SSRF
      # filter), and Tailscale's 100.64.0.0/10 is one. The token and
      # userinfo calls to tsidp go there.
      ALLOWED_PRIVATE_IP_ADDRESSES = "100.64.0.0/10,fd7a:115c:a1e0::/48";
      # nginx (docs.nix) or tailscale serve is the one proxy in front.
      PROXY_MAX_IPS_COUNT = "1";
      # Show Outline's sign-in page instead of jumping to tsidp, so signing
      # out works.
      OIDC_DISABLE_REDIRECT = "true";
    };
  };
}
