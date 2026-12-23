# NixOS VM test for the devbox: `nix flake check` (or
# `nix build .#checks.x86_64-linux.vm-test`) in infra/devbox/nixos.
#
# It runs the same modules as the real box under QEMU, without the Azure
# guest settings and without Tailscale (the test VM has no network), and
# checks that:
#   - the box boots and the data disk is formatted and mounted at /srv/devbox;
#   - devbox-scheduler runs and `devbox-job status --json` answers;
#   - a job running `echo ok` as `builder` prints `ok` and exits 0;
#   - `builder` cannot read /run/secrets;
#   - with the idle limit at 60 seconds and deallocate replaced by a stub
#     that writes a file, the idle timer fires once the box has been idle
#     for 60 seconds, and not before.
{ pkgs, devboxModule }:

let
  # A throwaway age key and a sops file encrypted to it, made at build
  # time so no key is ever committed. Test-only; nothing here is secret.
  testSecrets =
    pkgs.runCommand "devbox-test-secrets"
      {
        nativeBuildInputs = [
          pkgs.age
          pkgs.sops
        ];
      }
      ''
        mkdir -p $out
        age-keygen -o $out/key.txt 2>/dev/null
        printf 'tailscale_auth_key: test-only-not-a-secret\n' > plain.yaml
        sops --encrypt --age "$(age-keygen -y $out/key.txt)" \
          --input-type yaml --output-type yaml plain.yaml > $out/secrets.yaml
      '';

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
    { config, lib, ... }:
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
      };

      # The real box reads box.yaml with its SSH host key; the test uses the
      # throwaway key, installed before sops-nix decrypts.
      sops = {
        defaultSopsFile = "${testSecrets}/secrets.yaml";
        # Validation reads the file at evaluation time, which would make the
        # test secrets an import from derivation. box.yaml is still validated.
        validateSopsFiles = false;
        age.keyFile = "/var/lib/sops-test/key.txt";
        age.sshKeyPaths = lib.mkForce [ ];
        gnupg.sshKeyPaths = lib.mkForce [ ];
        secrets.tailscale_auth_key = { };
      };
      system.activationScripts.devboxTestKey.text = ''
        install -D -m 0400 ${testSecrets}/key.txt /var/lib/sops-test/key.txt
      '';
      system.activationScripts.setupSecrets.deps = [ "devboxTestKey" ];

      environment.etc."devbox-test/seed-mirror".source = seedMirror;
    };

  testScript = ''
    import json

    def as_builder(cmd):
        return f"runuser -u builder -- {cmd}"

    box.start()
    box.wait_for_unit("multi-user.target")

    with subtest("data disk is mounted at /srv/devbox and owned by builder"):
        box.wait_for_unit("devbox-storage.service")
        box.succeed("findmnt -n -o FSTYPE /srv/devbox | grep -qx ext4")
        box.succeed("test \"$(stat -c %U /srv/devbox)\" = builder")

    with subtest("toolchains are on builder's PATH"):
        for tool in ["git", "sccache", "bun", "python3.12", "rustup", "cargo", "cc"]:
            box.succeed(as_builder(f"sh -c 'command -v {tool}'"))

    with subtest("the scheduler config has exactly the shared keys"):
        cfg = json.loads(box.succeed("cat /etc/devbox/scheduler.json"))
        assert set(cfg) == {
            "slots", "jobs_per_slot", "mem_floor_gb", "timeout_secs",
            "sccache_max_gb", "disk_floor_gb", "backend",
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

    with subtest("builder cannot read /run/secrets"):
        box.succeed("test -s /run/secrets/tailscale_auth_key")
        box.fail(as_builder("cat /run/secrets/tailscale_auth_key"))
        box.fail(as_builder("ls /run/secrets/"))
        box.fail(as_builder("devbox-job run --base main -- cat /run/secrets/tailscale_auth_key"))

    with subtest("builder cannot reach the instance metadata service"):
        box.succeed("iptables -w -S devbox-out | grep -q 169.254.169.254")
        box.succeed("iptables -w -S OUTPUT | grep -q 'devbox-out'")

    with subtest("the idle timer deallocates after the idle limit, not before"):
        since = int(box.succeed("cat /run/devbox/idle_since"))
        box.wait_until_succeeds(
            f"while read t; do [ \"$t\" -ge {since} ] && exit 0; done < /run/devbox-test/deallocated; exit 1",
            timeout=300,
        )
        fired = [int(t) for t in box.succeed("cat /run/devbox-test/deallocated").split()]
        first = min(t for t in fired if t >= since)
        assert first >= since + 60, (since, fired)
        box.succeed("systemctl list-timers devbox-idle-stop.timer | grep -q devbox-idle-stop")
  '';
}
