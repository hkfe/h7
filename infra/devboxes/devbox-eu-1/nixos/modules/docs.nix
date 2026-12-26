# Outline at https://docs.intra.adam.lol, still reachable only over
# Tailscale. The name's A record (Vercel DNS) points at the box's tailnet
# address, so it resolves anywhere but connects only from the tailnet.
#
# nginx listens on port 443, which the firewall opens on tailscale0 only
# (and the NSG lets nothing in). It does not bind the tailnet address
# itself, which changes with every new node. The certificate is Let's Encrypt through a DNS-01 challenge on
# Vercel DNS (lego's vercel provider), so nothing has to reach the box from
# the internet. The old name, https://devbox-eu-1.<tailnet>.ts.net,
# redirects here, with a certificate from `tailscale cert`; `tailscale serve`
# is turned off, as it would take port 443 on the tailnet address.
#
# On only once secrets/box.yaml holds vercel_dns_token (sops-nix refuses a
# key the file lacks). Until then the box keeps serving Outline on the
# ts.net name (tailscale.nix). devbox-eu-1-deploy adds the key from the
# VERCEL_DNS_TOKEN secret (README.md).
{
  config,
  lib,
  pkgs,
  ...
}:

let
  names = import ./names.nix;
  cfg = config.devbox.docs;
  tsCertDir = "/var/lib/tailscale-cert";
  outline = "http://127.0.0.1:${toString config.services.outline.port}";
  listen = [
    {
      addr = "0.0.0.0";
      port = 443;
      ssl = true;
    }
  ];
in
{
  options.devbox.docs.enable = lib.mkOption {
    type = lib.types.bool;
    default = lib.hasInfix "\nvercel_dns_token:" ("\n" + builtins.readFile ../../secrets/box.yaml);
    description = "Serve Outline at ${names.docsUrl}. On when box.yaml holds vercel_dns_token.";
  };

  config = lib.mkIf cfg.enable {
    sops.secrets.vercel_dns_token = { };

    security.acme = {
      acceptTerms = true;
      certs.${names.docsHost} = {
        dnsProvider = "vercel";
        # Ask a public resolver, not MagicDNS, whether the TXT record is out.
        dnsResolver = "1.1.1.1:53";
        credentialFiles.VERCEL_API_TOKEN_FILE = config.sops.secrets.vercel_dns_token.path;
        environmentFile = pkgs.writeText "acme-vercel.env" ''
          VERCEL_TEAM_ID=${names.vercelTeamId}
        '';
        group = config.services.nginx.group;
      };
    };
    systemd.services."acme-order-renew-${names.docsHost}" = {
      after = [
        "sops-install-secrets.service"
        "devbox-eu-1-identity.service"
      ];
      wants = [
        "sops-install-secrets.service"
        "devbox-eu-1-identity.service"
      ];
    };

    services.nginx = {
      enable = true;
      recommendedProxySettings = true;
      recommendedTlsSettings = true;
      recommendedGzipSettings = true;
      clientMaxBodySize = "100m";
      virtualHosts.${names.docsHost} = {
        inherit listen;
        useACMEHost = names.docsHost;
        onlySSL = true;
        locations."/" = {
          proxyPass = outline;
          # Live collaboration.
          proxyWebsockets = true;
        };
      };
      virtualHosts.${names.tsHost} = {
        inherit listen;
        onlySSL = true;
        sslCertificate = "${tsCertDir}/cert.pem";
        sslCertificateKey = "${tsCertDir}/key.pem";
        locations."/".return = "301 ${names.docsUrl}$request_uri";
      };
    };

    # The ts.net certificate for the redirect. `tailscale cert` renews it
    # when it nears expiry; a self-signed stand-in lets nginx start before
    # the first one arrives.
    systemd.services.tailscale-cert = {
      description = "Fetch the ts.net certificate for the redirect to ${names.docsHost}";
      after = [
        "tailscaled.service"
        "tailscaled-autoconnect.service"
      ];
      wants = [ "tailscaled-autoconnect.service" ];
      before = [ "nginx.service" ];
      wantedBy = [ "nginx.service" ];
      path = [
        config.services.tailscale.package
        pkgs.coreutils
        pkgs.openssl
        pkgs.systemd
      ];
      serviceConfig = {
        Type = "oneshot";
        StateDirectory = "tailscale-cert";
        StateDirectoryMode = "0750";
      };
      script = ''
        set -u
        umask 027
        cd ${tsCertDir}
        if timeout 120 tailscale cert --cert-file cert.pem.new --key-file key.pem.new ${names.tsHost}; then
          mv -f key.pem.new key.pem
          mv -f cert.pem.new cert.pem
        elif [ ! -s cert.pem ]; then
          echo "tailscale cert failed; using a self-signed stand-in" >&2
          openssl req -x509 -newkey rsa:2048 -nodes -days 7 -subj "/CN=${names.tsHost}" \
            -keyout key.pem -out cert.pem
        fi
        rm -f cert.pem.new key.pem.new
        chgrp ${config.services.nginx.group} cert.pem key.pem
        chmod 0640 cert.pem key.pem
        chgrp ${config.services.nginx.group} ${tsCertDir}
        systemctl --no-block try-reload-or-restart nginx.service
      '';
    };
    systemd.timers.tailscale-cert = {
      wantedBy = [ "timers.target" ];
      timerConfig = {
        OnCalendar = "daily";
        RandomizedDelaySec = "1h";
        Persistent = true;
      };
    };

    # tailscaled keeps its serve config in its state, so clear what
    # tailscale.nix set before: serve would answer 443 instead of nginx.
    systemd.services.tailscale-serve-reset = {
      description = "Turn off tailscale serve; nginx serves Outline";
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
        tailscale serve reset
      '';
    };

    networking.firewall.interfaces.tailscale0.allowedTCPPorts = [ 443 ];
  };
}
