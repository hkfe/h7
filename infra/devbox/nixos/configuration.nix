# The real box: the devbox modules plus Azure guest settings, secrets and
# self-updates. The VM test uses the modules without this file.
#
# Build an Azure image:   nix build .#nixosConfigurations.devbox.config.system.build.azureImage
# Apply on the box:       sudo nixos-rebuild switch --flake github:hkfe/h7?dir=infra/devbox/nixos#devbox
{ modulesPath, ... }:

{
  imports = [ "${modulesPath}/virtualisation/azure-image.nix" ];

  # Azure guest settings: waagent, cloud-init, Hyper-V drivers, serial
  # console, root file system and boot loader from the image module.
  # Dasv6 sizes are Generation 2 only (UEFI, trusted launch off) and use
  # NVMe disks.
  virtualisation.azureImage.vmGeneration = "v2";
  virtualisation.azure.acceleratedNetworking = false;
  boot.initrd.availableKernelModules = [ "nvme" ];

  networking.hostName = "h7-devbox";

  # Secrets: decrypted with the box's SSH host key, which lives on the data
  # disk and comes from the VM's user data on first boot (identity.nix).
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
    flake = "github:hkfe/h7?dir=infra/devbox/nixos#devbox";
    operation = "boot";
    dates = "hourly";
    randomizedDelaySec = "10min";
  };

  system.stateVersion = "25.11";
}
