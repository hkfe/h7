# Spot eviction notice. The box is an Azure Spot VM (Terraform's `spot`):
# Azure may take it back when it needs the capacity, with about 30 seconds'
# notice as a Preempt event in Scheduled Events, on the instance metadata
# service. This root service polls for it and, while one is pending, keeps
# its EventId and NotBefore in `markerFile`. The scheduler (builder) reads
# that file: it stops taking jobs and ends the running and queued ones with
# exit code 75, so `devbox run` starts the box again and re-submits them
# (infra/devbox/scheduler/devbox_scheduler/server.py).
#
# Root, because builder is blocked from the metadata service (idle-stop.nix);
# the marker's dir is root's, so builder cannot fake an eviction either.
# The event is not acknowledged: Azure then waits the full notice, which
# gives clients time to hear about it. On a regular (not Spot) VM no Preempt
# event ever comes, so this is harmless there.
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.devbox.spot;

  watch = pkgs.writeShellApplication {
    name = "devbox-spot-watch";
    runtimeInputs = [
      pkgs.coreutils
      pkgs.curl
      pkgs.jq
    ];
    text = ''
      marker=${cfg.markerFile}
      url="${cfg.imdsUrl}/metadata/scheduledevents?api-version=2020-07-01"
      while :; do
        # The first call turns Scheduled Events on for the VM and can take
        # a while to answer; a failed poll changes nothing.
        if doc=$(curl -sSf --max-time 10 -H Metadata:true "$url" 2>/dev/null); then
          event=$(jq -c '[.Events[]? | select(.EventType == "Preempt")] | first // empty' <<<"$doc" || true)
          if [ -n "$event" ]; then
            if [ ! -e "$marker" ]; then
              echo "devbox: Azure is evicting this Spot VM: $event"
            fi
            jq -c '{event_id: .EventId, not_before: .NotBefore}' <<<"$event" > "$marker.tmp"
            mv -f "$marker.tmp" "$marker"
          elif [ -e "$marker" ]; then
            echo "devbox: the eviction notice is gone (cancelled); the scheduler takes jobs again"
            rm -f "$marker"
          fi
        fi
        sleep ${toString cfg.pollSeconds}
      done
    '';
  };
in
{
  options.devbox.spot = {
    watchEvictions = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Watch Azure Scheduled Events for a Spot eviction and tell the scheduler.";
    };

    pollSeconds = lib.mkOption {
      type = lib.types.ints.positive;
      default = 5;
      description = "Seconds between Scheduled Events polls. The notice is about 30 seconds.";
    };

    markerFile = lib.mkOption {
      type = lib.types.str;
      default = "/run/devbox-spot/preempt";
      readOnly = true;
      description = "Where the pending eviction is kept; the scheduler's DEVBOX_PREEMPT.";
    };

    imdsUrl = lib.mkOption {
      type = lib.types.str;
      default = "http://169.254.169.254";
      readOnly = true;
      description = "The Azure instance metadata service.";
    };
  };

  config = lib.mkIf cfg.watchEvictions {
    systemd.services.devbox-spot-watch = {
      description = "Watch for an Azure Spot eviction";
      wantedBy = [ "multi-user.target" ];
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      serviceConfig = {
        ExecStart = lib.getExe watch;
        Restart = "always";
        RestartSec = 5;
        # Root's, readable by builder (the scheduler), cleared on boot.
        RuntimeDirectory = "devbox-spot";
        RuntimeDirectoryMode = "0755";
      };
    };

    systemd.services.devbox-scheduler.environment.DEVBOX_PREEMPT = cfg.markerFile;
  };
}
