{
  description = "H7 devbox: the build box's whole OS";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.11";
    sops-nix = {
      # Pinned to the last commit that builds with Go 1.25 (nixos-25.11's
      # Go); later commits need Go 1.26. Move with the nixpkgs release.
      url = "github:Mic92/sops-nix/13616fff713a9f94055c66f15687ebdc17a335df";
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
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
    in
    {
      # The scheduler daemon and devbox-job, from infra/devboxes/shared/scheduler.
      packages.${system} = rec {
        devbox-scheduler = pkgs.callPackage ../../shared/nixos/scheduler-package.nix { };
        default = devbox-scheduler;
      };

      # Every devbox module, without the Azure guest settings, so the VM
      # test can run the same modules under QEMU.
      nixosModules.devbox = {
        imports = [
          sops-nix.nixosModules.sops
          ../../shared/nixos/modules/storage.nix
          ../../shared/nixos/modules/identity.nix
          ../../shared/nixos/modules/users.nix
          ../../shared/nixos/modules/toolchains.nix
          ../../shared/nixos/modules/scheduler.nix
          ../../shared/nixos/modules/tailscale.nix
          ../../shared/nixos/modules/idle-stop.nix
        ];
      };

      # The box itself: `nixos-rebuild switch --flake .#devbox`.
      nixosConfigurations.devbox = nixpkgs.lib.nixosSystem {
        inherit system;
        modules = [
          self.nixosModules.devbox
          ./configuration.nix
        ];
      };

      checks.${system} = {
        vm-test = import ../../shared/nixos/tests/vm-test.nix {
          inherit pkgs;
          devboxModule = self.nixosModules.devbox;
        };
        # Evaluates and builds the real box's system closure.
        toplevel = self.nixosConfigurations.devbox.config.system.build.toplevel;
      };

      formatter.${system} = pkgs.nixfmt-rfc-style;
    };
}
