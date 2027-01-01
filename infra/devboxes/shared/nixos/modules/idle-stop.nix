# Idle auto-stop. A timer asks the scheduler, over its socket, whether a
# job is queued or running and, after `idleSeconds` with none, deallocates
# the VM through the Azure API with the box's managed identity.
# Deallocating, not shutting down, is what stops the compute bill.
#
# The scheduler and its files belong to `builder`, so agent code could lie
# to this check. The idle clock is kept in a root-only file and starts
# when this check first sees the box idle; the scheduler's
# /run/devbox/idle_since is not read, since anything a job leaves behind
# could keep rewriting it. A job that starts and ends between two checks
# does not reset the clock. A box that stays "busy" is still stopped
# after `maxUptimeSeconds`.
#
# Only root can deallocate: `builder` is blocked from the instance
# metadata service, so agent code cannot get the identity's token.
#
# The hold: `devbox up --hold` / `devbox hold` set the VM's Azure tag
# `devbox-hold-until` (epoch seconds or `forever`) as the start/stop
# service principal. Each check reads it as root from the Azure API with
# the box's identity (which may read the VM's tags and nothing else new)
# and, while a hold is on, skips both the idle stop and the uptime cap and
# keeps the idle clock from starting. When the hold ends (released or
# past its time) the idle clock starts from that check, and the uptime cap
# counts from the last check that saw the hold. If the tag cannot be read,
# the last value read stands. Agent code can neither write the tag nor
# reach the identity, so it cannot hold the box up.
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

  # Prints the VM's devbox-hold-until tag, or nothing when it has none.
  # The Tags API rather than the metadata service's tagsList, which can
  # take a long time to show a changed tag.
  readHold = pkgs.writeShellApplication {
    name = "devbox-read-hold";
    runtimeInputs = [
      pkgs.curl
      pkgs.jq
    ];
    text = ''
      imds=http://169.254.169.254/metadata
      token=$(curl -sSf --max-time 10 -H Metadata:true \
        "$imds/identity/oauth2/token?api-version=2018-02-01&resource=https://management.azure.com/" |
        jq -er .access_token)
      id=$(curl -sSf --max-time 10 -H Metadata:true \
        "$imds/instance/compute/resourceId?api-version=2021-02-01&format=text")
      curl -sSf --max-time 15 -H "Authorization: Bearer $token" \
        "https://management.azure.com$id/providers/Microsoft.Resources/tags/default?api-version=2021-04-01" |
        jq -r '.properties.tags["devbox-hold-until"] // ""'
    '';
  };

  holdState = pkgs.writeShellApplication {
    name = "devbox-hold-state";
    text = builtins.readFile ./devbox-hold-state.sh;
  };

  check = pkgs.writeShellApplication {
    name = "devbox-idle-check";
    runtimeInputs = [
      pkgs.coreutils
      pkgs.jq
      pkgs.systemd
      config.devbox.scheduler.package
      holdState
    ];
    text = ''
      dir=/run/devbox-idle-stop
      state=$dir/idle_since

      # The hold. The last tag read is kept for when Azure cannot be reached.
      if tag=$(timeout 60 ${cfg.readHoldCommand}); then
        printf '%s\n' "$tag" > "$dir/hold_tag"
      else
        echo "devbox: could not read the hold tag, using the last one read" >&2
        tag=$(cat "$dir/hold_tag" 2>/dev/null || true)
      fi
      hnow=$(date +%s)
      hold=$(devbox-hold-state "$tag" "$hnow")
      if [ "$hold" != "$(cat "$dir/hold_seen" 2>/dev/null || true)" ]; then
        case $hold in
          forever) echo "devbox: held up until released; the idle stop and the uptime cap are off" ;;
          until\ *) echo "devbox: held up until $(date -u -d "@''${hold#until }" '+%F %T UTC'); the idle stop and the uptime cap are off" ;;
          expired\ *) echo "devbox: the hold ended at $(date -u -d "@''${hold#expired }" '+%F %T UTC'); the idle stop is on" ;;
          malformed) echo "devbox: the hold tag is not epoch seconds or forever, so there is no hold; the idle stop is on" ;;
          *) echo "devbox: no hold; the idle stop is on" ;;
        esac
        echo "$hold" > "$dir/hold_seen"
      fi
      case $hold in
        forever | until\ *)
          echo "$hnow" > "$dir/held_at"
          rm -f "$state"
          exit 0
          ;;
      esac

      ${lib.optionalString (cfg.maxUptimeSeconds != null) ''
        # Counted from boot, or from the last check that saw a hold.
        uptime=$(cut -d. -f1 /proc/uptime)
        held_at=$(cat "$dir/held_at" 2>/dev/null || true)
        case $held_at in
          "" | *[!0-9]*) ;;
          *) if [ $(( hnow - held_at )) -lt "$uptime" ]; then uptime=$(( hnow - held_at )); fi ;;
        esac
        if [ "$uptime" -ge ${toString cfg.maxUptimeSeconds} ]; then
          echo "devbox: up for $uptime s (since boot or the last hold), over the ${toString cfg.maxUptimeSeconds} s cap, stopping the box"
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

      # The clock starts at the first check that sees the box idle. The time
      # is read after the scheduler answered, so a job that ended during
      # this check cannot leave the clock starting before the job's end.
      now=$(date +%s)
      since=$(cat "$state" 2>/dev/null || true)
      case $since in
        "" | *[!0-9]*) since=$now ;;
      esac
      if [ "$since" -gt "$now" ]; then
        since=$now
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
      # Five minutes: the box costs about 2 EUR an hour up and starts again
      # by itself (about 2 minutes) when the next job comes.
      default = 300;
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
      default = "30s";
      description = "How often the timer checks (a systemd time span).";
    };

    deallocateCommand = lib.mkOption {
      type = lib.types.str;
      default = lib.getExe deallocate;
      defaultText = lib.literalExpression "devbox-deallocate (Azure REST API with the managed identity)";
      description = "Command that stops the box. The VM test replaces it with a stub.";
    };

    readHoldCommand = lib.mkOption {
      type = lib.types.str;
      default = lib.getExe readHold;
      defaultText = lib.literalExpression "devbox-read-hold (the VM's devbox-hold-until tag from the Azure API)";
      description = ''
        Command that prints the VM's `devbox-hold-until` tag (epoch seconds
        or `forever`), or nothing when there is none, and fails when it
        cannot tell. The VM test replaces it with a stub.
      '';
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
