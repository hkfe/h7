# tsidp: an OIDC provider for the tailnet. It runs as its own tsnet node,
# idp (tag:idp, from its auth key), so its issuer is https://idp.<tailnet>.
# Signing in to Outline through it needs no password: tsidp asks Tailscale
# who the browser's node belongs to.
#
# Outline's client is written into tsidp's state before every start, from
# sops, so nobody registers it in tsidp's admin UI (which stays off, as
# does dynamic client registration: the policy grants neither).
{ config, pkgs, ... }:

let
  names = import ./names.nix;
  writeClients = pkgs.writeShellScript "tsidp-write-clients" ''
    set -eu
    umask 077
    ${pkgs.jq}/bin/jq -n \
      --rawfile secret "$CREDENTIALS_DIRECTORY/outline-secret" \
      --arg id ${names.oidcClientId} \
      --arg redirect "${config.services.outline.publicUrl}/auth/oidc.callback" \
      '{($id): {
         client_id: $id,
         client_secret: ($secret | rtrimstr("\n")),
         client_name: "Outline",
         redirect_uris: [$redirect],
         token_endpoint_auth_method: "client_secret_post",
         grant_types: ["authorization_code", "refresh_token"],
         response_types: ["code"],
         created_at: "2026-12-26T00:00:00Z"
       }}' > "$STATE_DIRECTORY/oidc-funnel-clients.json.new"
    mv -f "$STATE_DIRECTORY/oidc-funnel-clients.json.new" "$STATE_DIRECTORY/oidc-funnel-clients.json"
  '';
in
{
  sops.secrets.tsidp_auth_key = { };
  sops.secrets.outline_oidc_client_secret = {
    owner = config.services.outline.user;
  };
  sops.templates."tsidp.env".content = ''
    TS_AUTHKEY=${config.sops.placeholder.tsidp_auth_key}
  '';

  services.tsidp = {
    enable = true;
    environmentFile = config.sops.templates."tsidp.env".path;
    settings.hostName = "idp";
  };

  systemd.services.tsidp = {
    after = [
      "sops-install-secrets.service"
      "devbox-eu-1-identity.service"
    ];
    wants = [
      "sops-install-secrets.service"
      "devbox-eu-1-identity.service"
    ];
    serviceConfig = {
      LoadCredential = [ "outline-secret:${config.sops.secrets.outline_oidc_client_secret.path}" ];
      ExecStartPre = [ writeClients ];
    };
  };
}
