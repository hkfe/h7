"""The Azure REST calls devbox needs: read the VM's power state, start it,
deallocate it. Authenticated as the start/stop service principal with the
OAuth client credentials flow. `urllib` only."""

import http.client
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
        except (OSError, http.client.HTTPException) as error:
            # Read timeouts, dropped connections, bad HTTP.
            raise DevboxError("lost the connection to Azure while trying to %s: %s"
                              % (what, str(error) or type(error).__name__))

    def _json(self, req, what):
        raw = self._send(req, what)
        try:
            return json.loads(raw or b"{}")
        except ValueError:
            raise DevboxError("Azure sent a reply that is not JSON when trying to %s" % what)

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
        body = self._json(req, "sign in the start/stop service principal")
        try:
            token = body["access_token"]
            expires = float(body.get("expires_in", 3600))
        except (KeyError, TypeError, ValueError, AttributeError):
            raise DevboxError("Azure sign-in reply has no usable access token")
        self._token = token
        self._expires = self.clock() + expires
        return self._token

    def _vm_url(self, suffix):
        path = "/subscriptions/%s/resourceGroups/%s/providers/Microsoft.Compute/virtualMachines/%s%s" % (
            urllib.parse.quote(self.cfg.get("subscription_id"), safe=""),
            urllib.parse.quote(self.cfg.get("resource_group"), safe=""),
            urllib.parse.quote(self.cfg.get("vm_name"), safe=""),
            suffix,
        )
        return MANAGEMENT + path + "?api-version=" + API_VERSION

    def _request(self, method, suffix):
        req = urllib.request.Request(self._vm_url(suffix), data=b"" if method == "POST" else None, method=method)
        req.add_header("Authorization", "Bearer " + self.token())
        return req

    def _call(self, method, suffix, what):
        return self._send(self._request(method, suffix), what)

    def power_state(self):
        """`running`, `deallocated`, `stopped`, `starting`, `deallocating`,
        or `unknown`."""
        body = self._json(self._request("GET", "/instanceView"), "read the VM state")
        statuses = body.get("statuses") if isinstance(body, dict) else None
        for status in statuses if isinstance(statuses, list) else []:
            code = status.get("code", "") if isinstance(status, dict) else ""
            if isinstance(code, str) and code.startswith("PowerState/"):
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
