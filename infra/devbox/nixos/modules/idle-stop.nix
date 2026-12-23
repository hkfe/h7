# Idle auto-stop. A timer asks the scheduler, over its socket, whether a
# job is queued or running and, after `idleSeconds` with none, deallocates
# the VM through the Azure API with the box's managed identity.
# Deallocating, not shutting down, is what stops the compute bill.
#
# The scheduler and its files belong to `builder`, so agent code could lie
# to this check. The idle start is kept in a root-only file; the
# scheduler's /run/devbox/idle_since may only move it later (a job that
# ended between two checks), never past now; a time far in the future is
# ignored. A box that stays "busy" is
# still stopped after `maxUptimeSeconds`.
#
# Only root can deallocate: `builder` is blocked from the instance
# metadata service, so agent code cannot get the identity's token.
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
      pkgs.jq
      pkgs.systemd
      config.devbox.scheduler.package
    ];
    text = ''
      now=$(date +%s)
      state=/run/devbox-idle-stop/idle_since

      ${lib.optionalString (cfg.maxUptimeSeconds != null) ''
        uptime=$(cut -d. -f1 /proc/uptime)
        if [ "$uptime" -ge ${toString cfg.maxUptimeSeconds} ]; then
          echo "devbox: up for $uptime s, over the ${toString cfg.maxUptimeSeconds} s cap, stopping the box"
          exec ${cfg.deallocateCommand}
        fi
      ''}
      busy=0
      if systemctl is-active --quiet devbox-scheduler.service; then
        if status=$(timeout 10 devbox-job status --json); then
          if jq -e 'any(.slots[]; .job != null) or (.queue | length > 0)' <<<"$status" >/dev/null; then
            busy=1
          fi
        else
          echo "devbox: the scheduler did not answer, counting the box as idle" >&2
        fi
      fi
      # With no scheduler nothing can run, so the box is idle.
      if [ "$busy" = 1 ]; then
        rm -f "$state"
        exit 0
      fi

      since=$(cat "$state" 2>/dev/null || true)
      case $since in
        "" | *[!0-9]*) since=$now ;;
      esac
      if [ -f /run/devbox/idle_since ]; then
        ended=$(tr -d '[:space:]' < /run/devbox/idle_since || true)
        case $ended in
          "" | *[!0-9]*) echo "devbox: ignoring bad idle_since: $ended" >&2 ;;
          *)
            # A job may end while this check runs, so allow a little.
            if [ "$ended" -gt $((now + 60)) ]; then
              echo "devbox: ignoring idle_since in the future: $ended" >&2
            else
              if [ "$ended" -gt "$now" ]; then
                ended=$now
              fi
              if [ "$ended" -gt "$since" ]; then
                since=$ended
              fi
            fi
            ;;
        esac
      fi
      echo "$since" > "$state"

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

    maxUptimeSeconds = lib.mkOption {
      type = lib.types.nullOr lib.types.ints.positive;
      default = 12 * 3600;
      description = ''
        Stop the box after this long up, busy or not, in case agent code
        keeps the scheduler looking busy. Running jobs are lost; clients
        start the box again. `null` turns the cap off.
      '';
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
          # The idle start, root-only, kept between runs until reboot.
          RuntimeDirectory = "devbox-idle-stop";
          RuntimeDirectoryMode = "0700";
          RuntimeDirectoryPreserve = "yes";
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
