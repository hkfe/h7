"""Settings: environment first, then ~/.config/h7-devbox/config.json, then
(for the start/stop credentials only) `sops -d infra/devboxes/devbox-us-1/secrets/client.yaml`.

Each key `name` has the environment variable `DEVBOX_NAME`. `DEVBOX_CONFIG`
points at another config file.
"""

import json
from pathlib import Path

from . import DevboxError

KEYS = ("subscription_id", "resource_group", "vm_name", "tailscale_host")
CREDENTIALS = ("tenant_id", "client_id", "client_secret")
SECRETS_FILE = ("infra", "devboxes", "devbox-us-1", "secrets", "client.yaml")
# What `devbox setup` writes: the owner's devbox. None of it is secret.
DEFAULTS = {
    "subscription_id": "e2b6c47f-d732-4765-9a4d-a67a8df613c9",
    "resource_group": "h7-devbox",
    "vm_name": "h7-devbox",
    "tailscale_host": "h7-devbox",
}


def env_name(key):
    return "DEVBOX_" + key.upper()


def config_path(deps):
    override = deps.env.get("DEVBOX_CONFIG")
    if override:
        return Path(override)
    return Path(deps.home) / ".config" / "h7-devbox" / "config.json"


def parse_flat_yaml(text):
    """The top-level `key: value` pairs of a decrypted sops YAML file."""
    values = {}
    for line in text.splitlines():
        if not line or line[0] in " \t#-" or ":" not in line:
            continue
        key, _, value = line.partition(":")
        value = value.strip()
        if len(value) >= 2 and value[0] == value[-1] and value[0] in "'\"":
            value = value[1:-1]
        if value:
            values[key.strip()] = value
    return values


class Config:
    def __init__(self, values, path, deps):
        self._values = values
        self.path = path
        self._deps = deps
        self._sops_done = False

    def _load_sops(self):
        self._sops_done = True
        secrets = Path(self._deps.repo_root).joinpath(*SECRETS_FILE)
        try:
            code, output = self._deps.sops(["sops", "-d", str(secrets)])
        except FileNotFoundError:
            raise DevboxError(
                "the start/stop credentials are not in the environment or %s, "
                "and sops is not installed to read %s" % (self.path, secrets)
            )
        if code != 0:
            raise DevboxError(
                "sops could not decrypt %s (exit %d); is your age key set up?" % (secrets, code)
            )
        found = parse_flat_yaml(output.decode("utf-8", "replace"))
        for key in CREDENTIALS:
            if key in found and not self._values.get(key):
                self._values[key] = found[key]

    def get(self, key):
        value = self._values.get(key)
        if not value and key in CREDENTIALS and not self._sops_done:
            self._load_sops()
            value = self._values.get(key)
        if not value:
            raise DevboxError(
                "devbox is not configured: set %s or add \"%s\" to %s" % (env_name(key), key, self.path)
            )
        return value


def load(deps):
    path = config_path(deps)
    values = {}
    if path.is_file():
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            raise DevboxError("cannot read %s: %s" % (path, error))
        if not isinstance(data, dict):
            raise DevboxError("%s must hold a JSON object" % path)
        values.update({k: str(v) for k, v in data.items() if k in KEYS + CREDENTIALS and v})
    for key in KEYS + CREDENTIALS:
        if deps.env.get(env_name(key)):
            values[key] = deps.env[env_name(key)]
    return Config(values, path, deps)
