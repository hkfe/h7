# Moved to infra/devboxes/devbox-us-1/nixos (0.6.1). The box's
# system.autoUpgrade still fetches github:hkfe/h7?dir=infra/devbox/nixos
# until it has switched once: this flake evaluates the new one, whose
# configuration.nix points autoUpgrade at the new folder. Deleted in 0.6.2.
#
# The inputs are the new flake's, word for word, and flake.lock is a copy of
# its lock, so both build the same system. Paths outside this folder resolve
# inside the same source tree, as toolchains.nix's rust-toolchain.toml does.
{
  description = "H7 devbox (moved): forwards to infra/devboxes/devbox-us-1/nixos";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.11";
    sops-nix = {
      url = "github:Mic92/sops-nix/13616fff713a9f94055c66f15687ebdc17a335df";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = inputs: (import ../../devboxes/devbox-us-1/nixos/flake.nix).outputs inputs;
}
