# The persistent data disk, mounted at /srv/devbox. It holds the repo
# mirror, the slot checkouts and target dirs, sccache, the Rust toolchains
# and the box's identity (SSH host key and Tailscale state, see
# identity.nix), so a rebuilt OS disk loses nothing.
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.devbox.storage;
in
{
  options.devbox.storage = {
    device = lib.mkOption {
      type = lib.types.str;
      # Terraform attaches the data disk at LUN 1. The Azure guest module
      # links SCSI data disks to /dev/disk/by-lun/<lun>; the udev rule
      # below does the same for NVMe-only sizes such as Dasv6.
      default = "/dev/disk/by-lun/1";
      description = "Block device of the data disk. It is formatted on first boot if it has no file system.";
    };

    fsType = lib.mkOption {
      type = lib.types.str;
      default = "ext4";
      description = "File system of the data disk.";
    };

    fileSystem = lib.mkOption {
      type = lib.types.attrs;
      readOnly = true;
      description = "The /srv/devbox file system entry, also used by the VM test.";
    };
  };

  config = {
    devbox.storage.fileSystem = {
      inherit (cfg) device fsType;
      autoFormat = true;
      # nofail: a missing disk must not drop the box into emergency mode,
      # where nobody could reach it. The scheduler requires the mount, so
      # it just does not start, and the idle timer still stops the box.
      options = [
        "noatime"
        "nofail"
      ];
    };

    fileSystems."/srv/devbox" = cfg.fileSystem;

    # Azure NVMe disks: namespace 1 is the OS disk, data disk LUN n is
    # namespace n + 2.
    services.udev.extraRules = ''
      KERNEL=="nvme[0-9]*n[0-9]*", ENV{DEVTYPE}=="disk", ATTRS{model}=="MSFT NVMe Accelerator*", ATTR{nsid}!="1", PROGRAM="${pkgs.coreutils}/bin/expr %s{nsid} - 2", SYMLINK+="disk/by-lun/%c"
    '';

    # Runs after the mount (nofail mounts are not ordered before tmpfiles),
    # so the ownership lands on the data disk, not on the mount point below.
    systemd.services.devbox-storage = {
      description = "Prepare the devbox data disk";
      wantedBy = [ "multi-user.target" ];
      unitConfig.RequiresMountsFor = "/srv/devbox";
      serviceConfig = {
        Type = "oneshot";
        RemainAfterExit = true;
      };
      script = ''
        ${pkgs.coreutils}/bin/install -d -o builder -g builder -m 0750 /srv/devbox
      '';
    };
  };
}
