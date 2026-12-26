# Names shared by the modules. The tailnet's MagicDNS suffix is in
# ../../terraform/variables.tf (tailnet_dns_suffix) too.
rec {
  tailnet = "tail9d2e7c.ts.net";
  tsHost = "devbox-eu-1.${tailnet}";
  tsUrl = "https://${tsHost}";
  # Outline's own name (docs.nix). Its A record on Vercel DNS points at the
  # box's Tailscale IPv4, so it resolves anywhere but answers only on the
  # tailnet. A new node (an OS rebuild) gets a new address: change the record.
  docsHost = "docs.intra.adam.lol";
  docsUrl = "https://${docsHost}";
  # The Vercel team that owns adam.lol, for the ACME DNS challenge.
  vercelTeamId = "team_j7rU9jv1UnVar0gpROqXwSUH";
  idpUrl = "https://idp.${tailnet}";
  oidcClientId = "outline";
}
