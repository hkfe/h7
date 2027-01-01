"""The Azure REST calls devbox needs: read the VM's power state, start it,
deallocate it, and read and write its tags (the hold, see hold.py).
Authenticated as the start/stop service principal with the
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
TAGS_API_VERSION = "2021-04-01"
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

    def _vm_path(self):
        return "/subscriptions/%s/resourceGroups/%s/providers/Microsoft.Compute/virtualMachines/%s" % (
            urllib.parse.quote(self.cfg.get("subscription_id"), safe=""),
            urllib.parse.quote(self.cfg.get("resource_group"), safe=""),
            urllib.parse.quote(self.cfg.get("vm_name"), safe=""),
        )

    def _vm_url(self, suffix):
        return MANAGEMENT + self._vm_path() + suffix + "?api-version=" + API_VERSION

    def _request(self, method, suffix):
        req = urllib.request.Request(self._vm_url(suffix), data=b"" if method == "POST" else None, method=method)
        req.add_header("Authorization", "Bearer " + self.token())
        return req

    def _tags_request(self, method, body=None):
        # The Tags API on the VM's scope: it needs only
        # Microsoft.Resources/tags/*, not write access to the VM itself.
        url = (MANAGEMENT + self._vm_path() + "/providers/Microsoft.Resources/tags/default?api-version="
               + TAGS_API_VERSION)
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request(url, data=data, method=method)
        req.add_header("Authorization", "Bearer " + self.token())
        if data is not None:
            req.add_header("Content-Type", "application/json")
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

    def tags(self):
        """The VM's tags as a dict."""
        body = self._json(self._tags_request("GET"), "read the VM's tags")
        props = body.get("properties") if isinstance(body, dict) else None
        tags = props.get("tags") if isinstance(props, dict) else None
        return {str(k): str(v) for k, v in tags.items()} if isinstance(tags, dict) else {}

    def set_tag(self, name, value):
        """Adds or replaces one tag; the others stay."""
        body = {"operation": "Merge", "properties": {"tags": {name: value}}}
        self._send(self._tags_request("PATCH", body), "set the VM's %s tag" % name)

    def delete_tag(self, name, value):
        """Removes one tag (Azure matches it by name and value)."""
        body = {"operation": "Delete", "properties": {"tags": {name: value}}}
        self._send(self._tags_request("PATCH", body), "remove the VM's %s tag" % name)


def _message(error):
    try:
        body = json.loads(error.read() or b"{}")
        return body.get("error", {}).get("message") or str(body)
    except (ValueError, AttributeError, OSError):
        return error.reason or "no details"
