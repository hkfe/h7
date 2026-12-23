# Idle auto-stop. A timer checks /run/devbox/idle_since (written by the
# scheduler when the last job ends, removed while busy) and, after
# `idleSeconds` with no queued or running job, deallocates the VM through
# the Azure API with the box's managed identity. Deallocating, not
# shutting down, is what stops the compute bill.
#
# Only root can do this: `builder` is blocked from the instance metadata
# service, so agent code cannot get the identity's token.
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.devbox.idleStop;

  deallocate = pkgs.writeShellApplication {
    name = "devbox-deallocate";
    runtimeInputs = [
      pkgs.curl
      pkgs.jq
    ];
    text = ''
      imds=http://169.254.169.254/metadata
      token=$(curl -sSf --retry 3 -H Metadata:true \
        "$imds/identity/oauth2/token?api-version=2018-02-01&resource=https://management.azure.com/" |
        jq -er .access_token)
      compute=$(curl -sSf --retry 3 -H Metadata:true "$imds/instance/compute?api-version=2021-02-01")
      sub=$(jq -er .subscriptionId <<<"$compute")
      rg=$(jq -er .resourceGroupName <<<"$compute")
      vm=$(jq -er .name <<<"$compute")
      echo "devbox: deallocating $vm"
      curl -sSf --retry 3 -X POST -H "Authorization: Bearer $token" -H "Content-Length: 0" \
        "https://management.azure.com/subscriptions/$sub/resourceGroups/$rg/providers/Microsoft.Compute/virtualMachines/$vm/deallocate?api-version=2024-07-01"
    '';
  };

  check = pkgs.writeShellApplication {
    name = "devbox-idle-check";
    runtimeInputs = [
      pkgs.coreutils
      pkgs.systemd
    ];
    text = ''
      now=$(date +%s)
      if [ -f /run/devbox/idle_since ]; then
        since=$(tr -d '[:space:]' < /run/devbox/idle_since)
      elif systemctl is-active --quiet devbox-scheduler.service; then
        exit 0 # a job is queued or running
      else
        # No scheduler, so nothing can run: count from boot.
        since=$(( now - $(cut -d. -f1 /proc/uptime) ))
      fi
      case $since in
        "" | *[!0-9]*) echo "devbox: bad idle_since: $since" >&2; exit 1 ;;
      esac
      idle=$(( now - since ))
      if [ "$idle" -ge ${toString cfg.idleSeconds} ]; then
        echo "devbox: idle for $idle s, stopping the box"
        exec ${cfg.deallocateCommand}
      fi
    '';
  };
in
{
  options.devbox.idleStop = {
    enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Deallocate the VM when it has been idle for idleSeconds.";
    };

    idleSeconds = lib.mkOption {
      type = lib.types.ints.positive;
      default = 1800;
      description = "Seconds with no queued or running job before the box stops.";
    };

    checkInterval = lib.mkOption {
      type = lib.types.str;
      default = "1min";
      description = "How often the timer checks (a systemd time span).";
    };

    deallocateCommand = lib.mkOption {
      type = lib.types.str;
      default = lib.getExe deallocate;
      defaultText = lib.literalExpression "devbox-deallocate (Azure REST API with the managed identity)";
      description = "Command that stops the box. The VM test replaces it with a stub.";
    };
  };

  config = lib.mkMerge [
    {
      # Keep agent code away from the managed identity token (IMDS) and
      # the Azure wire server.
      networking.firewall = {
        enable = true;
        extraCommands = ''
          iptables -w -N devbox-out 2>/dev/null || true
          iptables -w -F devbox-out
          iptables -w -A devbox-out -d 169.254.169.254 -m owner --uid-owner builder -j REJECT
          iptables -w -A devbox-out -d 168.63.129.16 -m owner --uid-owner builder -j REJECT
          iptables -w -C OUTPUT -j devbox-out 2>/dev/null || iptables -w -I OUTPUT -j devbox-out
        '';
        extraStopCommands = ''
          iptables -w -D OUTPUT -j devbox-out 2>/dev/null || true
        '';
      };
    }

    (lib.mkIf cfg.enable {
      environment.systemPackages = [ deallocate ];

      systemd.services.devbox-idle-stop = {
        description = "Stop the devbox when idle";
        serviceConfig = {
          Type = "oneshot";
          ExecStart = lib.getExe check;
        };
      };

      systemd.timers.devbox-idle-stop = {
        wantedBy = [ "timers.target" ];
        timerConfig = {
          OnBootSec = cfg.checkInterval;
          OnUnitActiveSec = cfg.checkInterval;
          AccuracySec = "1s";
        };
      };
    })
  ];
}
