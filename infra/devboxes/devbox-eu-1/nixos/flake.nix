{
  description = "devbox-eu-1: H7's Outline wiki, Tailscale only";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.11";
    sops-nix = {
      url = "github:Mic92/sops-nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      sops-nix,
    }:
    let
      # Standard_B2pls_v2 is Arm (Ampere Altra).
      system = "aarch64-linux";
    in
    {
      # The box: `nixos-rebuild switch --flake .#devbox-eu-1`.
      nixosConfigurations.devbox-eu-1 = nixpkgs.lib.nixosSystem {
        inherit system;
        modules = [
          sops-nix.nixosModules.sops
          ./configuration.nix
          ./modules/identity.nix
          ./modules/tailscale.nix
          ./modules/tsidp.nix
          ./modules/outline.nix
          ./modules/docs.nix
          ./modules/backup.nix
        ];
      };

      checks.${system} = {
        toplevel = self.nixosConfigurations.devbox-eu-1.config.system.build.toplevel;
        # The box with docs.nix on, whether or not box.yaml holds
        # vercel_dns_token yet (so sops-nix may not check the file for it).
        docs =
          (self.nixosConfigurations.devbox-eu-1.extendModules {
            modules = [
              {
                devbox.docs.enable = nixpkgs.lib.mkForce true;
                sops.validateSopsFiles = false;
              }
            ];
          }).config.system.build.toplevel;
      };

      formatter.${system} = nixpkgs.legacyPackages.${system}.nixfmt-rfc-style;
    };
}
