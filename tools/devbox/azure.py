"""The Azure REST calls devbox needs: read the VM's power state, start it,
deallocate it. Authenticated as the start/stop service principal with the
OAuth client credentials flow. `urllib` only."""

import json
import time
import urllib.error
import urllib.parse
import urllib.request

from . import DevboxError

LOGIN = "https://login.microsoftonline.com/%s/oauth2/v2.0/token"
MANAGEMENT = "https://management.azure.com"
SCOPE = "https://management.azure.com/.default"
API_VERSION = "2024-07-01"
TIMEOUT = 30


class Azure:
    def __init__(self, cfg, opener=None, clock=time.time):
        self.cfg = cfg
        self.opener = opener or urllib.request.build_opener()
        self.clock = clock
        self._token = None
        self._expires = 0.0

    def _send(self, req, what):
        try:
            with self.opener.open(req, timeout=TIMEOUT) as response:
                return response.read()
        except urllib.error.HTTPError as error:
            raise DevboxError("Azure refused to %s (HTTP %d): %s" % (what, error.code, _message(error)))
        except urllib.error.URLError as error:
            raise DevboxError("cannot reach Azure to %s: %s" % (what, error.reason))

    def token(self):
        if self._token and self.clock() < self._expires - 60:
            return self._token
        form = urllib.parse.urlencode({
            "grant_type": "client_credentials",
            "client_id": self.cfg.get("client_id"),
            "client_secret": self.cfg.get("client_secret"),
            "scope": SCOPE,
        }).encode()
        url = LOGIN % urllib.parse.quote(self.cfg.get("tenant_id"), safe="")
        req = urllib.request.Request(url, data=form, method="POST")
        req.add_header("Content-Type", "application/x-www-form-urlencoded")
        body = json.loads(self._send(req, "sign in the start/stop service principal"))
        self._token = body["access_token"]
        self._expires = self.clock() + float(body.get("expires_in", 3600))
        return self._token

    def _vm_url(self, suffix):
        path = "/subscriptions/%s/resourceGroups/%s/providers/Microsoft.Compute/virtualMachines/%s%s" % (
            urllib.parse.quote(self.cfg.get("subscription_id"), safe=""),
            urllib.parse.quote(self.cfg.get("resource_group"), safe=""),
            urllib.parse.quote(self.cfg.get("vm_name"), safe=""),
            suffix,
        )
        return MANAGEMENT + path + "?api-version=" + API_VERSION

    def _call(self, method, suffix, what):
        req = urllib.request.Request(self._vm_url(suffix), data=b"" if method == "POST" else None, method=method)
        req.add_header("Authorization", "Bearer " + self.token())
        return self._send(req, what)

    def power_state(self):
        """`running`, `deallocated`, `stopped`, `starting`, `deallocating`,
        or `unknown`."""
        body = json.loads(self._call("GET", "/instanceView", "read the VM state") or b"{}")
        for status in body.get("statuses", []):
            code = status.get("code", "")
            if code.startswith("PowerState/"):
                return code.split("/", 1)[1]
        return "unknown"

    def start(self):
        self._call("POST", "/start", "start the VM")

    def deallocate(self):
        self._call("POST", "/deallocate", "deallocate the VM")


def _message(error):
    try:
        body = json.loads(error.read() or b"{}")
        return body.get("error", {}).get("message") or str(body)
    except (ValueError, AttributeError, OSError):
        return error.reason or "no details"
