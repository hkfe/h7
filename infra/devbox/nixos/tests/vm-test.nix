# NixOS VM test for the devbox: `nix flake check` (or
# `nix build .#checks.x86_64-linux.vm-test`) in infra/devbox/nixos.
#
# It runs the same modules as the real box under QEMU, without the Azure
# guest settings and without Tailscale (the test VM has no network), and
# checks that:
#   - the box boots and the data disk is formatted and mounted at /srv/devbox,
#     root's with the sticky bit, so builder can add its own entries but
#     cannot rename the identity dirs;
#   - devbox-scheduler runs and `devbox-job status --json` answers;
#   - a job running `echo ok` as `builder` prints `ok` and exits 0;
#   - the host key comes from the VM's user data (a fake instance metadata
#     service), lives on the data disk, decrypts the secrets, and stays
#     when the user data is gone; a symlink builder put in place of the
#     identity dir is moved aside, even with decoy names in the way;
#   - `builder` cannot reach the instance metadata service, while root can;
#   - `builder` cannot read /run/secrets;
#   - a Spot eviction notice (a Preempt event from the fake metadata
#     service) ends a running job with exit code 75 and the eviction line,
#     new jobs are refused the same way, and once the notice is gone jobs
#     run again;
#   - with the idle limit at 60 seconds and deallocate replaced by a stub
#     that writes a file, the idle timer fires once the box has been idle
#     for 60 seconds, and not before, even while builder keeps writing the
#     current time to /run/devbox/idle_since.
{ pkgs, devboxModule }:

let
  # A throwaway host key, the user data that carries it (what the
  # instance metadata service returns: base64) and a sops file encrypted
  # to it, made at build time so no key is ever committed. Test-only;
  # nothing here is secret.
  testSecrets =
    pkgs.runCommand "devbox-test-secrets"
      {
        nativeBuildInputs = [
          pkgs.openssh
          pkgs.ssh-to-age
          pkgs.sops
        ];
      }
      ''
        mkdir -p $out
        ssh-keygen -q -t ed25519 -N "" -C devbox-test -f $out/host_key
        base64 -w0 $out/host_key > $out/user-data
        printf 'tailscale_auth_key: test-only-not-a-secret\n' > plain.yaml
        sops --encrypt --age "$(ssh-to-age < $out/host_key.pub)" \
          --input-type yaml --output-type yaml plain.yaml > $out/secrets.yaml
      '';

  # Stands in for the instance metadata service and the wire server.
  fakeImds = pkgs.writeShellScript "devbox-fake-imds" ''
    set -eu
    export PATH=${pkgs.iproute2}/bin:${pkgs.coreutils}/bin
    ip addr replace 169.254.169.254/32 dev lo
    ip addr replace 168.63.129.16/32 dev lo
    mkdir -p /run/fake-imds/metadata/instance/compute
    cp ${testSecrets}/user-data /run/fake-imds/metadata/instance/compute/userData
    exec ${pkgs.python3}/bin/python3 -m http.server --bind 0.0.0.0 --directory /run/fake-imds 80
  '';

  # Scheduled Events as the metadata service sends them: a Spot eviction
  # notice, then none (Azure cancelled it).
  preemptEvents = pkgs.writeText "scheduledevents-preempt.json" (
    builtins.toJSON {
      DocumentIncarnation = 1;
      Events = [
        {
          EventId = "e-1";
          EventType = "Preempt";
          ResourceType = "VirtualMachine";
          Resources = [ "box" ];
          EventStatus = "Scheduled";
          NotBefore = "Tue, 24 Dec 2026 10:00:30 GMT";
        }
      ];
    }
  );
  noEvents = pkgs.writeText "scheduledevents-none.json" (
    builtins.toJSON {
      DocumentIncarnation = 2;
      Events = [ ];
    }
  );

  # Stands in for the Azure deallocate call: records when it ran.
  deallocateStub = pkgs.writeShellScript "devbox-deallocate-stub" ''
    mkdir -p /run/devbox-test
    ${pkgs.coreutils}/bin/date +%s >> /run/devbox-test/deallocated
  '';

  # The test VM cannot reach GitHub, so the mirror comes from a local repo.
  # Its `origin` is that repo, so the scheduler's fetch still works.
  seedMirror = pkgs.writeShellScript "devbox-seed-mirror" ''
    set -eu
    export HOME=/home/builder PATH=${pkgs.git}/bin:${pkgs.coreutils}/bin
    rm -rf "$HOME/upstream" /srv/devbox/mirror.git
    git init -q -b main "$HOME/upstream"
    cd "$HOME/upstream"
    echo hello > README
    git add README
    git -c user.name=devbox -c user.email=devbox@localhost commit -q -m init
    git clone -q --mirror "$HOME/upstream" /srv/devbox/mirror.git
  '';
in
pkgs.testers.runNixOSTest {
  name = "devbox";

  nodes.box =
    { config, ... }:
    {
      imports = [ devboxModule ];

      virtualisation = {
        memorySize = 3072;
        cores = 2;
        # The data disk: /dev/vdb, formatted on first boot.
        emptyDiskImages = [ 4096 ];
        # The test framework replaces `fileSystems` with this.
        fileSystems."/srv/devbox" = config.devbox.storage.fileSystem;
      };

      devbox = {
        storage.device = "/dev/vdb";
        scheduler.settings = {
          slots = 2;
          jobs_per_slot = 1;
          mem_floor_gb = 0;
          disk_floor_gb = 0;
          sccache_max_gb = 1;
        };
        toolchains.preinstallRust = false;
        tailscale.enable = false;
        idleStop = {
          idleSeconds = 60;
          checkInterval = "5s";
          deallocateCommand = "${deallocateStub}";
        };
        spot.pollSeconds = 1;
      };

      # Like the real box, sops-nix decrypts with the host key on the data
      # disk. The VM boots without user data, so it makes its own key and
      # the secrets stay locked until the test serves the throwaway key.
      sops = {
        defaultSopsFile = "${testSecrets}/secrets.yaml";
        # Validation reads the file at evaluation time, which would make the
        # test secrets an import from derivation. box.yaml is still validated.
        validateSopsFiles = false;
        secrets.tailscale_auth_key = { };
      };

      environment.etc."devbox-test/seed-mirror".source = seedMirror;
    };

  testScript = ''
    import json

    def as_builder(cmd):
        return f"runuser -u builder -- {cmd}"

    box.start()
    box.wait_for_unit("multi-user.target")

    with subtest("data disk is mounted at /srv/devbox, root's with the sticky bit"):
        box.wait_for_unit("devbox-storage.service")
        box.succeed("findmnt -n -o FSTYPE /srv/devbox | grep -qx ext4")
        box.succeed("test \"$(stat -c %U:%G:%a /srv/devbox)\" = root:builder:1770")
        for d in ["slots", "sccache", "jobs", "incoming", "rustup", "cargo"]:
            box.succeed(f"test \"$(stat -c %U:%a /srv/devbox/{d})\" = builder:750")
        box.succeed(as_builder("sh -c 'mkdir /srv/devbox/scratch && rmdir /srv/devbox/scratch'"))

    with subtest("toolchains are on builder's PATH"):
        for tool in ["git", "sccache", "bun", "python3.12", "rustup", "cargo", "cc", "Xvfb", "xvfb-run", "xdotool"]:
            box.succeed(as_builder(f"sh -c 'command -v {tool}'"))

    with subtest("the scheduler config has exactly the shared keys"):
        cfg = json.loads(box.succeed("cat /etc/devbox/scheduler.json"))
        assert set(cfg) == {
            "slots", "jobs_per_slot", "mem_floor_gb", "timeout_secs",
            "sccache_max_gb", "disk_floor_gb", "disk_target_gb",
            "slot_target_max_gb", "size_check_secs", "maintenance_secs",
            "tmp_max_age_hours", "backend",
        }, cfg
        assert cfg["slots"] == 2 and cfg["backend"] == "cargo", cfg

    with subtest("devbox-scheduler runs and devbox-job status answers"):
        box.wait_for_unit("devbox-scheduler.service")
        box.wait_for_file("/run/devbox/scheduler.sock")
        assert box.succeed("stat -c %U /run/devbox/scheduler.sock").strip() == "builder"
        status = json.loads(box.succeed(as_builder("devbox-job status --json")))
        assert [s["slot"] for s in status["slots"]] == [0, 1], status
        assert status["queue"] == [], status

    with subtest("a job runs as builder and returns its output and exit code"):
        box.succeed(as_builder("/etc/devbox-test/seed-mirror"))
        out = box.succeed(as_builder("devbox-job run --base main -- echo ok"))
        lines = out.splitlines()
        assert lines[0].startswith("devbox: job "), out
        assert "ok" in lines, out
        out = box.succeed(as_builder("devbox-job run --base main -- id -un"))
        assert "builder" in out.splitlines(), out
        code, out = box.execute(as_builder("devbox-job run --base main -- sh -c 'exit 3'"))
        assert code == 3, (code, out)

    with subtest("a job finds the libraries Tauri links"):
        for lib in ["webkit2gtk-4.1", "gtk+-3.0", "libsoup-3.0", "librsvg-2.0"]:
            box.succeed(as_builder(f"devbox-job run --base main -- pkg-config --exists --print-errors {lib}"))
        # pkg-config finding them is not enough: the linker must too.
        box.succeed(as_builder(
            "devbox-job run --base main -- sh -c "
            "'echo \"int main(void) { return 0; }\" | cc -x c - -o \"$(mktemp)\" $(pkg-config --libs webkit2gtk-4.1 gtk+-3.0)'"
        ))

    with subtest("first boot without user data: a key on the data disk, secrets locked"):
        box.wait_for_unit("devbox-identity.service")
        box.succeed("test \"$(stat -c %U:%a /srv/devbox/ssh)\" = root:700")
        box.succeed("test -s /srv/devbox/ssh/ssh_host_ed25519_key")
        box.succeed("journalctl -u devbox-identity | grep -q 'sops recipient for this box: age1'")
        box.fail("test -e /run/secrets/tailscale_auth_key")

    with subtest("a post-quantum age identity on the data disk, root only, kept"):
        pq_key = "/srv/devbox/ssh/age-pq.key"
        box.succeed(f"test \"$(stat -c %U:%a {pq_key})\" = root:600")
        box.succeed("journalctl -u devbox-identity | grep -q 'post-quantum sops recipient for this box: age1pq1'")
        pq = box.succeed(f"${pkgs.age}/bin/age-keygen -y {pq_key}").strip()
        assert pq.startswith("age1pq1"), pq
        box.succeed("systemctl restart devbox-identity.service")
        assert box.succeed(f"${pkgs.age}/bin/age-keygen -y {pq_key}").strip() == pq
        box.fail(as_builder(f"cat {pq_key}"))
        # The later subtests restart the unit often; keep this extra
        # restart out of systemd's start rate limit.
        box.succeed("systemctl reset-failed devbox-identity.service")

    with subtest("root reaches the instance metadata service, builder does not"):
        box.succeed("systemd-run --unit=fake-imds ${fakeImds}")
        imds = "http://169.254.169.254/metadata/instance/compute/userData"
        curl = "curl -sf --max-time 5 -H Metadata:true"
        box.wait_until_succeeds(f"{curl} {imds}", timeout=60)
        box.succeed(f"{curl} http://168.63.129.16/metadata/instance/compute/userData")
        box.fail(as_builder(f"{curl} {imds}"))
        box.fail(as_builder(f"{curl} http://168.63.129.16/metadata/instance/compute/userData"))
        box.fail(as_builder(f"devbox-job run --base main -- {curl} {imds}"))

    host_pub = " ".join(open("${testSecrets}/host_key.pub").read().split()[:2])

    def box_pub():
        out = box.succeed("cat /srv/devbox/ssh/ssh_host_ed25519_key.pub")
        return " ".join(out.split()[:2])

    with subtest("the host key comes from the user data and decrypts the secrets"):
        box.succeed("systemctl restart devbox-identity.service sops-install-secrets.service")
        assert box_pub() == host_pub, (box_pub(), host_pub)
        box.succeed("test \"$(cat /run/secrets/tailscale_auth_key)\" = test-only-not-a-secret")
        box.succeed("test \"$(stat -c %a /srv/devbox/ssh/ssh_host_ed25519_key)\" = 600")

    with subtest("builder cannot rename or delete the identity dirs"):
        for d in ["ssh", "tailscale"]:
            box.succeed(f"test \"$(stat -c %U:%a /srv/devbox/{d})\" = root:700")
            box.fail(as_builder(f"mv /srv/devbox/{d} /srv/devbox/{d}.old"))
            box.fail(as_builder(f"mv -T /srv/devbox/{d} /srv/devbox/{d}.old"))
            box.fail(as_builder(f"rmdir /srv/devbox/{d}"))
            box.succeed(f"test -d /srv/devbox/{d} && test ! -e /srv/devbox/{d}.old")
        box.succeed("systemctl restart devbox-identity.service")
        assert box_pub() == host_pub

    with subtest("a symlink builder put in place first is moved aside, not written through"):
        # As on a data disk from an older layout, where builder could get
        # there first. Decoy names must not stop the move.
        box.succeed("mv /srv/devbox/ssh /srv/devbox/ssh.keep")
        box.succeed(as_builder(
            "sh -c 'mkdir /home/builder/trap && ln -s /home/builder/trap /srv/devbox/ssh"
            " && for t in $(seq $(( $(date +%s) - 5 )) $(( $(date +%s) + 120 ))); do"
            " mkdir -p /srv/devbox/ssh.untrusted.$t/ssh && touch /srv/devbox/ssh.untrusted.$t/ssh/x; done'"
        ))
        box.succeed("systemctl restart devbox-identity.service")
        box.succeed("test ! -L /srv/devbox/ssh")
        box.succeed("test \"$(stat -c %U:%a /srv/devbox/ssh)\" = root:700")
        box.succeed("test -z \"$(ls -A /home/builder/trap)\"")
        box.succeed("find /srv/devbox -maxdepth 2 -path '/srv/devbox/ssh.untrusted.*/ssh' -type l -user builder | grep -q .")
        assert box_pub() == host_pub
        box.succeed("rm -rf /srv/devbox/ssh.keep /srv/devbox/ssh.untrusted.*")

    with subtest("the host key stays when the user data is gone"):
        box.succeed("systemctl stop fake-imds")
        box.succeed("systemctl restart devbox-identity.service sops-install-secrets.service")
        assert box_pub() == host_pub
        box.succeed("test -s /run/secrets/tailscale_auth_key")
        box.fail("journalctl -u devbox-identity | grep -q 'command not found'")

    with subtest("builder cannot read /run/secrets"):
        box.succeed("test -s /run/secrets/tailscale_auth_key")
        box.fail(as_builder("cat /run/secrets/tailscale_auth_key"))
        box.fail(as_builder("ls /run/secrets/"))
        box.fail(as_builder("devbox-job run --base main -- cat /run/secrets/tailscale_auth_key"))
        box.fail(as_builder("cat /srv/devbox/ssh/ssh_host_ed25519_key"))

    with subtest("a Spot eviction notice re-queues jobs, and a cancelled one lets them run"):
        events = "/run/fake-imds/metadata/scheduledevents"
        box.succeed("systemd-run --unit=fake-imds-spot ${fakeImds}")
        box.wait_until_succeeds("curl -sf --max-time 5 -H Metadata:true http://169.254.169.254/metadata/instance/compute/userData", timeout=60)
        box.succeed("systemctl is-active devbox-spot-watch.service")
        # A job that is running when the notice comes.
        box.succeed(
            "systemd-run --unit=evicted-job --uid=builder --gid=builder"
            " /run/current-system/sw/bin/sh -c"
            " 'PATH=/run/current-system/sw/bin; devbox-job run --base main -- sleep 20 > /tmp/evicted-job.out 2>&1;"
            " echo $? > /tmp/evicted-job.code'"
        )
        box.wait_until_succeeds(as_builder("devbox-job status") + " | grep -q 'slots: 1/2 busy'", timeout=60)
        box.succeed(f"cp ${preemptEvents} {events}")
        box.wait_for_file("/run/devbox-spot/preempt")
        box.succeed("test \"$(stat -c %U:%a /run/devbox-spot)\" = root:755")
        box.fail(as_builder("touch /run/devbox-spot/fake"))
        box.wait_until_succeeds("test -s /tmp/evicted-job.code", timeout=30)
        assert box.succeed("cat /tmp/evicted-job.code").strip() == "75"
        assert box.succeed("tail -n 1 /tmp/evicted-job.out").strip() == "devbox: evicted"
        status = json.loads(box.succeed(as_builder("devbox-job status --json")))
        assert status["evicting"]["event_id"] == "e-1", status
        code, out = box.execute(as_builder("devbox-job run --base main -- echo never"))
        assert code == 75 and out.strip().splitlines()[-1].startswith("devbox: evicted"), (code, out)
        # Azure cancelled it: the notice goes and jobs run again.
        box.succeed(f"cp ${noEvents} {events}")
        box.wait_until_succeeds("test ! -e /run/devbox-spot/preempt", timeout=30)
        box.wait_until_succeeds(as_builder("devbox-job run --base main -- echo ok"), timeout=30)
        box.succeed("systemctl stop fake-imds-spot")
        # The evicted job's sleep still holds its slot until it ends.
        box.wait_until_succeeds(as_builder("devbox-job status") + " | grep -q 'slots: 0/2 busy'", timeout=60)

    with subtest("the idle timer deallocates after the idle limit, not before"):
        # A job longer than the check interval, so a check sees the box
        # busy and the idle clock starts again once it ends.
        box.succeed(as_builder("devbox-job run --base main -- sleep 15"))
        since = int(box.succeed("cat /run/devbox/idle_since"))
        # The root-only idle clock started after the job ended.
        box.wait_until_succeeds(f"[ \"$(cat /run/devbox-idle-stop/idle_since)\" -ge {since} ]", timeout=60)
        # A process a job left behind keeps writing the current time to
        # the scheduler's file; it must not hold the box up.
        box.succeed(
            "systemd-run --unit=idle-liar --uid=builder --gid=builder"
            " /run/current-system/sw/bin/sh -c"
            " 'PATH=/run/current-system/sw/bin; while :; do date +%s > /run/devbox/idle_since; sleep 2; done'"
        )
        box.wait_until_succeeds(
            f"while read t; do [ \"$t\" -ge {since} ] && exit 0; done < /run/devbox-test/deallocated; exit 1",
            timeout=300,
        )
        fired = [int(t) for t in box.succeed("cat /run/devbox-test/deallocated").split()]
        first = min(t for t in fired if t >= since)
        assert first >= since + 60, (since, fired)
        assert first <= since + 60 + 30, (since, fired)
        box.succeed("systemctl stop idle-liar")
        box.succeed("systemctl list-timers devbox-idle-stop.timer | grep -q devbox-idle-stop")
  '';
}
