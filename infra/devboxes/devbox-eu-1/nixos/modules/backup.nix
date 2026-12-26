# Nightly backup to the storage account's private container `backups`
# (../../terraform/storage.tf, kept 30 days): a pg_dump of the outline
# database, the attachments, and tsidp's state. The box authenticates with
# its own managed identity. SECRET_KEY and UTILS_SECRET are not in the
# archive; they are in ../secrets/box.yaml (sops) and the Terraform state.
# Also runs 30 minutes after boot, so a new box has a backup soon.
#
# Restore: download a blob, `tar -xzf`, `pg_restore --clean -d outline
# outline.dump` as postgres, copy data/ to /var/lib/outline/data.
{ config, pkgs, ... }:

let
  container = "https://h7devboxeu1.blob.core.windows.net/backups";
in
{
  systemd.services.devbox-eu-1-backup = {
    description = "Back up Outline to Azure Blob storage";
    after = [
      "postgresql.service"
      "network-online.target"
    ];
    wants = [ "network-online.target" ];
    requires = [ "postgresql.service" ];
    path = [
      config.services.postgresql.package
      pkgs.coreutils
      pkgs.curl
      pkgs.gnutar
      pkgs.gzip
      pkgs.jq
      pkgs.util-linux
    ];
    serviceConfig = {
      Type = "oneshot";
      PrivateTmp = true;
    };
    script = ''
      set -euo pipefail
      umask 077
      work=$(mktemp -d /var/tmp/outline-backup.XXXXXX)
      trap 'rm -rf "$work"' EXIT
      chown postgres "$work"
      runuser -u postgres -- pg_dump -Fc -f "$work/outline.dump" outline
      tar -czf "$work/backup.tar.gz" -C "$work" outline.dump \
        -C /var/lib/outline data \
        -C /var/lib/private tsidp
      token=$(curl -fsS --retry 5 -H Metadata:true \
        "http://169.254.169.254/metadata/identity/oauth2/token?api-version=2018-02-01&resource=https://storage.azure.com/" \
        | jq -r .access_token)
      name="devbox-eu-1/$(date -u +%Y-%m-%dT%H%M%SZ).tar.gz"
      curl -fsS --retry 5 -X PUT -T "$work/backup.tar.gz" \
        -H "Authorization: Bearer $token" \
        -H "x-ms-version: 2021-08-06" \
        -H "x-ms-blob-type: BlockBlob" \
        "${container}/''${name}"
      echo "uploaded backups/$name ($(stat -c %s "$work/backup.tar.gz") bytes)"
    '';
  };

  systemd.timers.devbox-eu-1-backup = {
    wantedBy = [ "timers.target" ];
    timerConfig = {
      OnCalendar = "03:00";
      OnBootSec = "30min";
      Persistent = true;
      RandomizedDelaySec = "10min";
    };
  };
}
