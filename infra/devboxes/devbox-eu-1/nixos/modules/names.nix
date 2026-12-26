# Names shared by the modules. The tailnet's MagicDNS suffix is in
# ../../terraform/variables.tf (tailnet_dns_suffix) too.
rec {
  tailnet = "tail9d2e7c.ts.net";
  outlineUrl = "https://devbox-eu-1.${tailnet}";
  idpUrl = "https://idp.${tailnet}";
  oidcClientId = "outline";
}
