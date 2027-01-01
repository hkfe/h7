# The real box: the devbox modules plus Azure guest settings, secrets and
# self-updates. The VM test uses the modules without this file.
#
# Apply on the box:       sudo nixos-rebuild switch --flake github:hkfe/h7?dir=infra/devboxes/devbox-us-1/nixos#devbox
{ modulesPath, ... }:

{
  # Azure guest settings: waagent, cloud-init, Hyper-V drivers, serial
  # console. Not the image module (azure-image.nix): the box is not built
  # from an image but from Ubuntu with nixos-infect (see
  # ../terraform/README.md), and the image module's disk layout (the EFI
  # system partition on /boot) differs from what nixos-infect leaves.
  imports = [ "${modulesPath}/virtualisation/azure-common.nix" ];

  # The default size (Standard_F32as_v6) is Generation 2 only (UEFI,
  # trusted launch off) and has only NVMe disks.
  # The NVMe controller is a Hyper-V virtual PCI device: stage 1 needs
  # pci_hyperv (a module in NixOS, built into Ubuntu's kernel) before nvme
  # can see the root disk.
  virtualisation.azure.acceleratedNetworking = false;
  boot.initrd.availableKernelModules = [ "nvme" ];
  boot.initrd.kernelModules = [
    "pci_hyperv"
    "nvme"
  ];

  # The layout nixos-infect leaves on a Generation 2 Ubuntu VM: kernels in
  # /boot on the root file system, the EFI system partition on /boot/efi.
  # cloud-init labels them "nixos" and "ESP" after nixos-infect
  # (../terraform/templates/cloud-init.yaml.tftpl).
  boot.growPartition = true;
  boot.loader.efi.efiSysMountPoint = "/boot/efi";
  boot.loader.grub = {
    efiSupport = true;
    efiInstallAsRemovable = true;
    device = "nodev";
    # Text mode, so the Azure serial console shows the menu.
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

  networking.hostName = "h7-devbox";

  # Secrets: decrypted with the box's SSH host key, which lives on the data
  # disk and comes from the VM's user data on first boot, or with its
  # post-quantum age identity, made on first boot (identity.nix).
  # See ../secrets/.sops.yaml for the recipients and the first-boot steps.
  sops.defaultSopsFile = ../secrets/box.yaml;

  # SSH keys for builder and admin. Empty until the owner adds them;
  # Tailscale SSH (allowed by the tailnet ACL) works without them.
  devbox.users.authorizedKeys = [ ];
  devbox.users.adminKeys = [ ];

  nix.settings.experimental-features = [
    "nix-command"
    "flakes"
  ];
  nix.gc = {
    automatic = true;
    dates = "weekly";
    options = "--delete-older-than 14d";
  };

  # The box applies its own config from the repo. `boot` builds the new
  # system and makes it the default for the next start, so an update
  # never restarts the scheduler under running jobs. The box deallocates
  # when idle, so the next start comes soon.
  system.autoUpgrade = {
    enable = true;
    flake = "github:hkfe/h7?dir=infra/devboxes/devbox-us-1/nixos#devbox";
    operation = "boot";
    dates = "hourly";
    randomizedDelaySec = "10min";
  };

  system.stateVersion = "25.11";
}
