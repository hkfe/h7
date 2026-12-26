# devbox-eu-1: Azure guest settings, users, Nix and self-updates.
#
# Apply on the box: sudo nixos-rebuild switch --flake github:hkfe/h7?dir=infra/devboxes/devbox-eu-1/nixos#devbox-eu-1
{ lib, modulesPath, ... }:

let
  # The Nix cache in the box's storage account (../terraform/storage.tf).
  # devbox-eu-1-deploy fills it with what cache.nixos.org lacks (Outline is
  # unfree, so Hydra does not build it) and signs it.
  nixCache = "https://h7devboxeu1.blob.core.windows.net/nix-cache";
  nixCacheKey = "h7-devbox-eu-1-1:dr1MW8KgK797IJcZ8K1/JArJFrqX2xD/SHN3HBC2zv4=";
in
{
  # Waagent, cloud-init and the Hyper-V drivers. Not the image module: the
  # box comes from Ubuntu through nixos-infect, as h7-devbox does.
  imports = [ "${modulesPath}/virtualisation/azure-common.nix" ];

  virtualisation.azure.acceleratedNetworking = false;
  # Arm Azure VMs have their serial console on ttyAMA0, not ttyS0.
  boot.kernelParams = [ "console=ttyAMA0" ];

  # The layout nixos-infect leaves on a Generation 2 Ubuntu VM. cloud-init
  # labels the partitions "nixos" and "ESP" after nixos-infect.
  boot.growPartition = true;
  boot.loader.efi.efiSysMountPoint = "/boot/efi";
  boot.loader.grub = {
    efiSupport = true;
    efiInstallAsRemovable = true;
    device = "nodev";
    font = null;
    splashImage = null;
  };
  fileSystems."/" = {
    device = "/dev/disk/by-label/nixos";
    fsType = "ext4";
    autoResize = true;
  };
  fileSystems."/boot/efi" = {
    device = "/dev/disk/by-label/ESP";
    fsType = "vfat";
  };
  # 4 GiB RAM. Only a safety net; nothing big is built here.
  swapDevices = [
    {
      device = "/var/lib/swapfile";
      size = 4096;
    }
  ];

  networking.hostName = "devbox-eu-1";
  time.timeZone = "UTC";

  sops.defaultSopsFile = ../secrets/box.yaml;

  # `admin` is for the owner's maintenance, over Tailscale SSH only
  # (infra/devbox/terraform/tailscale.tf).
  users.users.admin = {
    isNormalUser = true;
    extraGroups = [ "wheel" ];
    description = "devbox-eu-1 maintenance";
  };
  security.sudo.wheelNeedsPassword = false;
  services.openssh = {
    enable = true;
    openFirewall = false;
    settings = {
      PasswordAuthentication = false;
      KbdInteractiveAuthentication = false;
      PermitRootLogin = lib.mkForce "no";
    };
  };

  nixpkgs.config.allowUnfreePredicate = pkg: lib.getName pkg == "outline";

  nix.settings = {
    experimental-features = [
      "nix-command"
      "flakes"
    ];
    substituters = [ nixCache ];
    trusted-public-keys = [ nixCacheKey ];
    allowed-users = [
      "root"
      "@wheel"
    ];
  };
  nix.gc = {
    automatic = true;
    dates = "weekly";
    options = "--delete-older-than 14d";
  };

  # The box applies its own config from staging once a day, after
  # devbox-eu-1-deploy has pushed any new Outline build to the cache.
  system.autoUpgrade = {
    enable = true;
    flake = "github:hkfe/h7?dir=infra/devboxes/devbox-eu-1/nixos#devbox-eu-1";
    operation = "switch";
    dates = "05:00";
    randomizedDelaySec = "20min";
  };

  system.stateVersion = "26.11";
}
