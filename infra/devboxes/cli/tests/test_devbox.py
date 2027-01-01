"""The `devbox` client CLI, infra/devboxes/cli/: config and credentials, the Azure
REST calls, shipping code as a git bundle plus a patch, streaming and
reattaching over ssh, and the local fallback.

No network, no Azure, no ssh, no sops: Azure is a stub `urllib` opener and
ssh and sops are fake runners. git is real, on temporary repositories."""

import base64
import collections
import contextlib
import shutil
import http.client
import io
import json
import os
import shlex
import subprocess
import sys
import tempfile
import threading
import unittest
import urllib.error
import urllib.parse
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from cli import DevboxError, azure, ci, config, dashboard, hold, local, remote, ship  # noqa: E402
from cli import setup as setup_cmd  # noqa: E402
from cli.__main__ import Deps, main  # noqa: E402

GIT_ENV = {
    "GIT_AUTHOR_NAME": "t",
    "GIT_AUTHOR_EMAIL": "t@example.com",
    "GIT_COMMITTER_NAME": "t",
    "GIT_COMMITTER_EMAIL": "t@example.com",
    "GIT_CONFIG_NOSYSTEM": "1",
}

BASE_ENV = {
    "DEVBOX_SUBSCRIPTION_ID": "sub",
    "DEVBOX_RESOURCE_GROUP": "rg",
    "DEVBOX_VM_NAME": "vm",
    "DEVBOX_TAILSCALE_HOST": "devbox",
    "DEVBOX_TENANT_ID": "tenant",
    "DEVBOX_CLIENT_ID": "client",
    "DEVBOX_CLIENT_SECRET": "secret",
}

LOST = b"Timeout, server devbox not responding.\r\n"

VM_PATH = "/subscriptions/sub/resourceGroups/rg/providers/Microsoft.Compute/virtualMachines/vm"
TAGS = "/providers/Microsoft.Resources/tags/default"
NOW = 1_800_000_000  # the wall clock in CliCase


def git(cwd, *args, input=None):
    env = dict(os.environ)
    env.update(GIT_ENV)
    result = subprocess.run(
        ["git", "-c", "core.autocrlf=false", *args],
        cwd=str(cwd),
        input=input,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=env,
        check=True,
    )
    return result.stdout.decode().strip()


class Response:
    def __init__(self, status, body):
        self.status = status
        self._body = body if isinstance(body, bytes) else json.dumps(body).encode()

    def read(self):
        return self._body

    def getcode(self):
        return self.status

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return False


class FakeAzure:
    """A `urllib` opener stub: records requests and answers like Azure."""

    def __init__(self, power="deallocated"):
        self.power = power
        self.requests = []
        self.start_error = None
        self.tags = {"project": "h7"}
        self.tags_status = None  # an HTTP error code for the Tags API

    def _tags(self, req, body):
        if self.tags_status:
            payload = json.dumps({"error": {"code": "AuthorizationFailed", "message": "no tags for you"}}).encode()
            raise urllib.error.HTTPError(req.full_url, self.tags_status, "Forbidden", {}, io.BytesIO(payload))
        if req.get_method() == "PATCH":
            patch = json.loads(body)
            for name, value in patch["properties"]["tags"].items():
                if patch["operation"] == "Merge":
                    self.tags[name] = value
                elif patch["operation"] == "Delete" and self.tags.get(name) == value:
                    del self.tags[name]
        return Response(200, {"properties": {"tags": dict(self.tags)}})

    def open(self, req, timeout=None):
        url = urllib.parse.urlsplit(req.full_url)
        body = req.data.decode() if req.data else ""
        self.requests.append((req.get_method(), url.netloc, url.path, body, dict(req.header_items())))
        if url.netloc == "login.microsoftonline.com":
            return Response(200, {"access_token": "tok", "expires_in": 3600})
        if url.path == VM_PATH + TAGS:
            return self._tags(req, body)
        if url.path == VM_PATH + "/instanceView":
            return Response(200, {"statuses": [
                {"code": "ProvisioningState/succeeded"},
                {"code": "PowerState/" + self.power},
            ]})
        if url.path == VM_PATH + "/start":
            if self.start_error:
                payload = json.dumps({"error": {"code": "QuotaExceeded", "message": self.start_error}}).encode()
                raise urllib.error.HTTPError(req.full_url, 409, "Conflict", {}, io.BytesIO(payload))
            self.power = "starting"
            return Response(202, b"")
        if url.path == VM_PATH + "/deallocate":
            self.power = "deallocating"
            return Response(202, b"")
        raise AssertionError("unexpected request " + req.full_url)

    def calls(self, suffix):
        return [r for r in self.requests if r[2] == VM_PATH + suffix]


class FakeSsh:
    """A fake ssh runner. `script` maps the remote verb (run, attach,
    status) to a list of (stdout bytes, exit code[, ssh stderr bytes])
    answers, used in order."""

    def __init__(self, script=None):
        self.script = script or {}
        self.calls = []

    def __call__(self, argv, stdin, out, err):
        assert argv[0] == "ssh"
        remote_argv = shlex.split(argv[-1])
        self.calls.append({"argv": argv, "remote": remote_argv, "stdin": stdin})
        verb = remote_argv[1]
        answers = self.script.get(verb)
        if not answers:
            return 255
        answer = answers.pop(0) if len(answers) > 1 else answers[0]
        output, code = answer[0], answer[1]
        stderr = answer[2] if len(answer) > 2 else b""
        if stderr:
            err(stderr)
        if output:
            out(output)
        return code

    def verbs(self):
        return [c["remote"][1] for c in self.calls]


class FakeStreamProc:
    """A fake stream login: prints `text` line by line, then ends (or,
    with `hang`, goes quiet until killed)."""

    def __init__(self, text, stderr="", code=0, hang=False):
        self.lines = collections.deque(line + b"\n" for line in text.encode().split(b"\n") if line)
        self.stderr, self.code, self.hang = stderr, code, hang
        self.killed = False
        self.reading = threading.Event()
        self.done = threading.Event()
        self.stdout = self

    def readline(self):
        if self.lines and not self.killed:
            return self.lines.popleft()
        if self.hang:
            self.reading.set()
            self.done.wait(10)
        return b""

    def kill(self):
        self.killed = True
        self.done.set()

    def wait(self):
        return self.code

    def stderr_text(self):
        return self.stderr


class Clock:
    def __init__(self):
        self.now = 0.0
        self.sleeps = []

    def time(self):
        return self.now

    def sleep(self, seconds):
        self.sleeps.append(seconds)
        self.now += seconds


class CliCase(unittest.TestCase):
    def setUp(self):
        self._dir = tempfile.TemporaryDirectory()
        self.tmp = Path(self._dir.name)
        self.azure = FakeAzure()
        self.ssh = FakeSsh()
        self.clock = Clock()
        self.sops_calls = []
        self.sops_answer = (0, b"")
        self.local_calls = []
        self.free_gb = 32.0
        self.out = io.BytesIO()
        self.err = io.StringIO()
        self.env = dict(BASE_ENV)

    def tearDown(self):
        self._dir.cleanup()

    def sops(self, argv):
        self.sops_calls.append(argv)
        return self.sops_answer

    def deps(self, cwd=None):
        return Deps(
            env=self.env,
            home=self.tmp / "home",
            repo_root=self.tmp / "repo-root",
            cwd=cwd or self.tmp,
            opener=self.azure,
            ssh=self.ssh,
            sops=self.sops,
            free_memory_gb=lambda: self.free_gb,
            clock=self.clock.time,
            sleep=self.clock.sleep,
            out=self.out,
            err=self.err,
            local_run=self.fake_local,
            up_timeout=300,
            poll_interval=5,
            wall=lambda: NOW,
        )

    def fake_local(self, command, deps):
        self.local_calls.append(command)
        return 7

    def run_cli(self, *argv, cwd=None):
        return main(list(argv), self.deps(cwd))


class ConfigTest(CliCase):
    def write_config(self, values):
        path = self.tmp / "home" / ".config" / "h7-devbox" / "config.json"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(values), encoding="utf-8")

    def test_env_wins_over_the_config_file(self):
        self.write_config({"vm_name": "from-file", "resource_group": "rg-file"})
        self.env = {"DEVBOX_VM_NAME": "from-env"}
        cfg = config.load(self.deps())
        self.assertEqual(cfg.get("vm_name"), "from-env")
        self.assertEqual(cfg.get("resource_group"), "rg-file")

    def test_missing_key_names_the_env_var_and_the_file(self):
        self.env = {}
        cfg = config.load(self.deps())
        with self.assertRaises(DevboxError) as caught:
            cfg.get("tailscale_host")
        self.assertIn("DEVBOX_TAILSCALE_HOST", str(caught.exception))
        self.assertIn("config.json", str(caught.exception))

    def test_credentials_from_env_do_not_run_sops(self):
        cfg = config.load(self.deps())
        self.assertEqual(cfg.get("client_secret"), "secret")
        self.assertEqual(self.sops_calls, [])

    def test_credentials_from_the_config_file_do_not_run_sops(self):
        self.env = {}
        self.write_config({"tenant_id": "t", "client_id": "c", "client_secret": "s"})
        cfg = config.load(self.deps())
        self.assertEqual((cfg.get("tenant_id"), cfg.get("client_secret")), ("t", "s"))
        self.assertEqual(self.sops_calls, [])

    def test_missing_credentials_come_from_sops_once(self):
        self.env = {"DEVBOX_TENANT_ID": "env-tenant"}
        self.sops_answer = (0, b"tenant_id: sops-tenant\nclient_id: 'sops-client'\nclient_secret: \"s3cret\"\nsops:\n    mac: x\n")
        cfg = config.load(self.deps())
        self.assertEqual(cfg.get("client_id"), "sops-client")
        self.assertEqual(cfg.get("client_secret"), "s3cret")
        self.assertEqual(cfg.get("tenant_id"), "env-tenant")
        self.assertEqual(len(self.sops_calls), 1)
        argv = self.sops_calls[0]
        self.assertEqual(argv[:2], ["sops", "-d"])
        self.assertEqual(Path(argv[2]), self.tmp / "repo-root" / "infra" / "devboxes" / "devbox-us-1" / "secrets" / "client.yaml")

    def test_sops_failure_is_a_clear_error(self):
        self.env = {}
        self.sops_answer = (1, b"")
        cfg = config.load(self.deps())
        with self.assertRaises(DevboxError) as caught:
            cfg.get("client_secret")
        self.assertIn("sops", str(caught.exception))

    def test_sops_not_installed_is_a_clear_error(self):
        self.env = {}

        def missing(argv):
            raise FileNotFoundError("sops")

        deps = self.deps()
        deps.sops = missing
        with self.assertRaises(DevboxError) as caught:
            config.load(deps).get("client_id")
        self.assertIn("sops", str(caught.exception))


class AzureTest(CliCase):
    def client(self):
        return azure.Azure(config.load(self.deps()), self.azure)

    def test_token_uses_the_client_credentials_flow_and_is_cached(self):
        client = self.client()
        client.power_state()
        client.power_state()
        logins = [r for r in self.azure.requests if r[1] == "login.microsoftonline.com"]
        self.assertEqual(len(logins), 1)
        method, _, path, body, _ = logins[0]
        self.assertEqual((method, path), ("POST", "/tenant/oauth2/v2.0/token"))
        form = urllib.parse.parse_qs(body)
        self.assertEqual(form["grant_type"], ["client_credentials"])
        self.assertEqual(form["client_id"], ["client"])
        self.assertEqual(form["client_secret"], ["secret"])
        self.assertEqual(form["scope"], ["https://management.azure.com/.default"])

    def test_power_state_reads_the_instance_view(self):
        self.azure.power = "running"
        self.assertEqual(self.client().power_state(), "running")
        _, host, _, _, headers = self.azure.calls("/instanceView")[0]
        self.assertEqual(host, "management.azure.com")
        self.assertEqual(headers.get("Authorization"), "Bearer tok")

    def failing(self, error):
        def open_(req, timeout=None):
            raise error
        opener = mock.Mock()
        opener.open = open_
        return azure.Azure(config.load(self.deps()), opener)

    def test_a_read_timeout_is_a_devbox_error(self):
        with self.assertRaises(DevboxError) as caught:
            self.failing(TimeoutError("The read operation timed out")).power_state()
        self.assertIn("timed out", str(caught.exception))

    def test_a_dropped_connection_is_a_devbox_error(self):
        with self.assertRaises(DevboxError):
            self.failing(http.client.RemoteDisconnected("Remote end closed connection")).start()

    def test_a_token_reply_without_a_token_is_a_devbox_error(self):
        opener = mock.Mock()
        opener.open = lambda req, timeout=None: Response(200, {"error": "nope"})
        with self.assertRaises(DevboxError):
            azure.Azure(config.load(self.deps()), opener).power_state()

    def test_a_reply_that_is_not_json_is_a_devbox_error(self):
        opener = mock.Mock()
        opener.open = lambda req, timeout=None: Response(200, b"<html>gateway</html>")
        with self.assertRaises(DevboxError):
            azure.Azure(config.load(self.deps()), opener).power_state()

    def test_azure_errors_carry_the_message(self):
        self.azure.start_error = "Operation could not be completed as it results in exceeding approved quota."
        with self.assertRaises(DevboxError) as caught:
            self.client().start()
        self.assertIn("exceeding approved quota", str(caught.exception))
        self.assertIn("409", str(caught.exception))


class UpTest(CliCase):
    def test_up_starts_a_deallocated_vm_then_waits_for_tailscale(self):
        self.ssh.script = {"status": [(b"", 255), (b"", 255), (b"{}", 0)]}
        self.assertEqual(self.run_cli("up"), 0)
        self.assertEqual(len(self.azure.calls("/start")), 1)
        self.assertEqual(self.ssh.verbs(), ["status", "status", "status"])
        self.assertTrue(self.clock.sleeps)
        self.assertIn("ConnectTimeout", " ".join(self.ssh.calls[0]["argv"]))

    def test_up_on_a_running_vm_does_not_start_it(self):
        self.azure.power = "running"
        self.ssh.script = {"status": [(b"{}", 0)]}
        self.assertEqual(self.run_cli("up"), 0)
        self.assertEqual(self.azure.calls("/start"), [])

    def test_up_gives_up_after_the_timeout_with_a_clear_error(self):
        self.ssh.script = {"status": [(b"", 255)]}
        self.assertEqual(self.run_cli("up"), 125)
        self.assertGreaterEqual(self.clock.now, 300)
        message = self.err.getvalue()
        self.assertIn("Tailscale", message)
        self.assertIn("300", message)

    def test_up_reports_azure_errors(self):
        self.azure.start_error = "exceeding approved quota"
        self.assertEqual(self.run_cli("up"), 125)
        self.assertIn("exceeding approved quota", self.err.getvalue())
        self.assertEqual(self.ssh.calls, [])


class StatusDownTest(CliCase):
    def test_status_of_a_deallocated_vm_does_not_ssh(self):
        self.assertEqual(self.run_cli("status"), 0)
        self.assertIn("deallocated", self.err.getvalue() + self.out.getvalue().decode())
        self.assertEqual(self.ssh.calls, [])

    def test_status_of_a_running_vm_prints_devbox_job_status(self):
        self.azure.power = "running"
        self.ssh.script = {"status": [(b"slots 2/8 busy\n", 0)]}
        self.assertEqual(self.run_cli("status"), 0)
        self.assertIn("running", self.err.getvalue() + self.out.getvalue().decode())
        self.assertIn(b"slots 2/8 busy", self.out.getvalue())
        self.assertEqual(self.ssh.calls[0]["remote"], ["devbox-job", "status"])
        self.assertEqual(self.ssh.calls[0]["argv"][-2], "builder@devbox")

    def test_down_deallocates(self):
        self.azure.power = "running"
        self.assertEqual(self.run_cli("down"), 0)
        self.assertEqual(len(self.azure.calls("/deallocate")), 1)
        self.assertEqual(self.azure.calls("/deallocate")[0][0], "POST")

    def test_logs_attaches_to_the_job(self):
        self.ssh.script = {"attach": [(b"the log\n", 3)]}
        self.assertEqual(self.run_cli("logs", "j42"), 3)
        self.assertEqual(self.ssh.calls[0]["remote"], ["devbox-job", "attach", "j42"])
        self.assertEqual(self.out.getvalue(), b"the log\n")


class HoldParseTest(unittest.TestCase):
    def test_durations(self):
        self.assertEqual(hold.parse_duration("30m"), 1800)
        self.assertEqual(hold.parse_duration("2h"), 7200)
        self.assertEqual(hold.parse_duration("1h30m"), 5400)
        self.assertEqual(hold.parse_duration(" 3D "), 3 * 86400)
        self.assertEqual(hold.parse_duration("45s"), 45)

    def test_forever_is_none(self):
        self.assertIsNone(hold.parse_duration("forever"))
        self.assertIsNone(hold.parse_duration("FOREVER"))

    def test_bad_durations_are_refused(self):
        for text in ["", "2", "2x", "h", "2h 30m", "-1h", "0m", "1.5h", "367d", "forever!"]:
            with self.assertRaises(DevboxError, msg=text):
                hold.parse_duration(text)

    def test_tag_values(self):
        self.assertEqual(hold.tag_value(None, NOW), "forever")
        self.assertEqual(hold.tag_value(3600, NOW + 0.7), str(NOW + 3600))

    def test_reading_a_tag(self):
        self.assertEqual(hold.read(None, NOW), ("none", None))
        self.assertEqual(hold.read("", NOW), ("none", None))
        self.assertEqual(hold.read("forever", NOW), ("forever", None))
        self.assertEqual(hold.read(" %d " % (NOW + 5), NOW), ("until", NOW + 5))
        self.assertEqual(hold.read(str(NOW), NOW), ("expired", NOW))
        for bad in ["soon", "Forever", "-5", "1e9", "1234567890123", "12 34"]:
            self.assertEqual(hold.read(bad, NOW)[0], "malformed", bad)
            self.assertFalse(hold.active(hold.read(bad, NOW)))

    def test_time_left(self):
        self.assertEqual(hold.format_left(3 * 3600 + 20 * 60 + 5), "3h 20m")
        self.assertEqual(hold.format_left(2 * 86400 + 3600), "2d 1h")
        self.assertEqual(hold.format_left(30), "1m")
        self.assertEqual(hold.format_left(-5), "0m")


class HoldTest(CliCase):
    def test_up_with_a_hold_sets_the_tag_before_starting(self):
        self.ssh.script = {"status": [(b"{}", 0)]}
        self.assertEqual(self.run_cli("up", "--hold", "2h"), 0)
        self.assertEqual(self.azure.tags[hold.TAG], str(NOW + 7200))
        self.assertEqual(self.azure.tags["project"], "h7")
        paths = [r[2] for r in self.azure.requests if r[1] == "management.azure.com"]
        self.assertLess(paths.index(VM_PATH + TAGS), paths.index(VM_PATH + "/start"))
        patch = [r for r in self.azure.requests if r[0] == "PATCH"][0]
        self.assertEqual(json.loads(patch[3])["operation"], "Merge")
        self.assertIn("2h 0m left", self.err.getvalue())
        self.assertIn("devbox down", self.err.getvalue())

    def test_up_forever(self):
        self.azure.power = "running"
        self.ssh.script = {"status": [(b"{}", 0)]}
        self.assertEqual(self.run_cli("up", "--hold", "forever"), 0)
        self.assertEqual(self.azure.tags[hold.TAG], "forever")
        self.assertIn("until you release it", self.err.getvalue())

    def test_up_with_a_bad_hold_touches_nothing(self):
        self.assertEqual(self.run_cli("up", "--hold", "soon"), 125)
        self.assertEqual(self.azure.requests, [])
        self.assertEqual(self.ssh.calls, [])

    def test_up_without_a_hold_mentions_one_left_set(self):
        self.azure.tags[hold.TAG] = "forever"
        self.ssh.script = {"status": [(b"{}", 0)]}
        self.assertEqual(self.run_cli("up"), 0)
        self.assertEqual(self.azure.tags[hold.TAG], "forever")
        self.assertIn("devbox release", self.err.getvalue())

    def test_up_without_a_hold_works_before_the_tag_permission(self):
        self.azure.tags_status = 403
        self.ssh.script = {"status": [(b"{}", 0)]}
        self.assertEqual(self.run_cli("up"), 0)
        self.assertEqual(len(self.azure.calls("/start")), 1)

    def test_a_hold_without_the_tag_permission_says_what_to_do(self):
        self.azure.tags_status = 403
        self.assertEqual(self.run_cli("up", "--hold", "1h"), 125)
        self.assertIn("devbox-deploy", self.err.getvalue())
        self.assertEqual(self.azure.calls("/start"), [])

    def test_hold_sets_and_replaces(self):
        self.azure.power = "running"
        self.azure.tags[hold.TAG] = "forever"
        self.assertEqual(self.run_cli("hold", "90m"), 0)
        self.assertEqual(self.azure.tags[hold.TAG], str(NOW + 5400))
        self.assertEqual(self.azure.calls("/start"), [])

    def test_hold_on_a_deallocated_vm_does_not_start_it(self):
        self.assertEqual(self.run_cli("hold", "forever"), 0)
        self.assertEqual(self.azure.tags[hold.TAG], "forever")
        self.assertEqual(self.azure.calls("/start"), [])
        self.assertIn("devbox up", self.err.getvalue())

    def test_release_removes_the_tag(self):
        self.azure.tags[hold.TAG] = "forever"
        self.assertEqual(self.run_cli("release"), 0)
        self.assertNotIn(hold.TAG, self.azure.tags)
        self.assertEqual(self.azure.tags["project"], "h7")
        patch = [r for r in self.azure.requests if r[0] == "PATCH"][0]
        self.assertEqual(json.loads(patch[3]), {"operation": "Delete", "properties": {"tags": {hold.TAG: "forever"}}})
        self.assertIn("released", self.err.getvalue())

    def test_release_without_a_hold(self):
        self.assertEqual(self.run_cli("release"), 0)
        self.assertEqual([r for r in self.azure.requests if r[0] == "PATCH"], [])
        self.assertIn("no hold", self.err.getvalue())

    def test_status_shows_the_hold(self):
        cases = [
            (None, "hold: none"),
            ("forever", "until you release it"),
            (str(NOW + 3 * 3600 + 20 * 60), "3h 20m left"),
            (str(NOW - 60), "the last hold ended"),
            ("soon", "not a hold"),
        ]
        for value, expected in cases:
            self.err = io.StringIO()
            self.azure.tags = {} if value is None else {hold.TAG: value}
            self.assertEqual(self.run_cli("status"), 0)
            self.assertIn(expected, self.err.getvalue(), value)

    def test_status_still_works_when_the_hold_cannot_be_read(self):
        self.azure.tags_status = 403
        self.assertEqual(self.run_cli("status"), 0)
        self.assertIn("deallocated", self.err.getvalue())
        self.assertIn("hold: cannot read it", self.err.getvalue())

    def test_down_deallocates_and_clears_the_hold(self):
        self.azure.power = "running"
        self.azure.tags[hold.TAG] = str(NOW + 600)
        self.assertEqual(self.run_cli("down"), 0)
        self.assertEqual(len(self.azure.calls("/deallocate")), 1)
        self.assertNotIn(hold.TAG, self.azure.tags)
        self.assertIn("cleared the hold", self.err.getvalue())

    def test_down_before_the_tag_permission_still_deallocates(self):
        self.azure.power = "running"
        self.azure.tags_status = 403
        self.assertEqual(self.run_cli("down"), 0)
        self.assertEqual(len(self.azure.calls("/deallocate")), 1)

    def test_down_says_so_when_the_hold_is_left(self):
        self.azure.power = "running"
        self.azure.tags_status = 500
        self.assertEqual(self.run_cli("down"), 125)
        self.assertEqual(len(self.azure.calls("/deallocate")), 1)
        self.assertIn("devbox release", self.err.getvalue())


class RepoCase(CliCase):
    """A clone with a pushed commit, one unpushed commit, a modified file
    and an untracked file."""

    def setUp(self):
        super().setUp()
        self.origin = self.tmp / "origin.git"
        self.work = self.tmp / "work"
        git(self.tmp, "init", "-q", "--bare", "-b", "master", str(self.origin))
        git(self.tmp, "clone", "-q", str(self.origin), str(self.work))
        (self.work / "a.txt").write_bytes(b"one\n")
        git(self.work, "add", "a.txt")
        git(self.work, "commit", "-q", "-m", "pushed")
        git(self.work, "push", "-q", "origin", "HEAD:master")
        self.pushed = git(self.work, "rev-parse", "HEAD")

    def add_unpushed(self):
        (self.work / "b.txt").write_bytes(b"two\n")
        git(self.work, "add", "b.txt")
        git(self.work, "commit", "-q", "-m", "unpushed")
        (self.work / "a.txt").write_bytes(b"one changed\n")
        (self.work / "new.bin").write_bytes(b"\x00\xff binary\n")
        return git(self.work, "rev-parse", "HEAD")


class ShipTest(RepoCase):
    def test_bundle_has_only_unpushed_commits_and_patch_has_the_dirty_tree(self):
        head = self.add_unpushed()
        shipment = ship.prepare(self.work)
        self.assertEqual(shipment.base, head)
        bundle = self.tmp / "x.bundle"
        bundle.write_bytes(shipment.bundle)
        heads = git(self.work, "bundle", "list-heads", str(bundle))
        self.assertIn(head, heads)
        # The pushed commit is a prerequisite, not part of the bundle.
        self.assertIn(b"-" + self.pushed.encode(), shipment.bundle.split(b"\n\n")[0])
        self.assertIn(b"one changed", shipment.patch)
        self.assertIn(b"new.bin", shipment.patch)
        # The real index is untouched: new.bin is still untracked.
        self.assertIn("?? new.bin", git(self.work, "status", "--porcelain"))

    def test_bundle_applies_on_a_mirror_of_origin(self):
        head = self.add_unpushed()
        shipment = ship.prepare(self.work)
        mirror = self.tmp / "mirror.git"
        git(self.tmp, "clone", "-q", "--mirror", str(self.origin), str(mirror))
        bundle = self.tmp / "x.bundle"
        bundle.write_bytes(shipment.bundle)
        git(mirror, "bundle", "verify", str(bundle))
        git(mirror, "fetch", "-q", str(bundle), "HEAD:refs/devbox/job")
        self.assertEqual(git(mirror, "rev-parse", "refs/devbox/job"), head)

    def test_a_pushed_clean_tree_sends_nothing(self):
        shipment = ship.prepare(self.work)
        self.assertEqual(shipment.base, self.pushed)
        self.assertIsNone(shipment.bundle)
        self.assertEqual(shipment.patch, b"")

    def test_without_origin_refs_the_bundle_has_the_full_history(self):
        head = self.add_unpushed()
        git(self.work, "update-ref", "-d", "refs/remotes/origin/master")
        for ref in git(self.work, "for-each-ref", "--format=%(refname)", "refs/remotes/origin").split():
            git(self.work, "update-ref", "-d", ref)
        shipment = ship.prepare(self.work)
        self.assertEqual(shipment.base, head)
        header = shipment.bundle.split(b"\n\n")[0]
        self.assertNotIn(b"\n-", header)
        bundle = self.tmp / "x.bundle"
        bundle.write_bytes(shipment.bundle)
        empty = self.tmp / "empty.git"
        git(self.tmp, "init", "-q", "--bare", str(empty))
        git(empty, "fetch", "-q", str(bundle), "HEAD:refs/devbox/job")
        self.assertEqual(git(empty, "rev-parse", "refs/devbox/job"), head)


class RunTest(RepoCase):
    def setUp(self):
        super().setUp()
        self.azure.power = "running"

    def test_run_ships_the_code_streams_output_and_returns_the_exit_code(self):
        head = self.add_unpushed()
        self.ssh.script = {
            "status": [(b"{}", 0)],
            "run": [(b"devbox: job j1\ndevbox: queued, position 1\ncompiling\n", 3)],
        }
        code = self.run_cli("run", "--", "cargo", "test", "-p", "h7 server", cwd=self.work)
        self.assertEqual(code, 3)
        self.assertEqual(self.out.getvalue(), b"devbox: job j1\ndevbox: queued, position 1\ncompiling\n")
        call = [c for c in self.ssh.calls if c["remote"][1] == "run"][0]
        remote_argv = call["remote"]
        self.assertEqual(remote_argv[:4], ["devbox-job", "run", "--base", head])
        self.assertIn("--bundle-stdin", remote_argv)
        patch = remote_argv[remote_argv.index("--patch") + 1]
        self.assertIn(b"one changed", base64.b64decode(patch))
        sep = remote_argv.index("--")
        self.assertEqual(remote_argv[sep + 1:], ["cargo", "test", "-p", "h7 server"])
        self.assertTrue(call["stdin"].startswith(b"# v"))
        self.assertIn("BatchMode=yes", call["argv"])

    def test_run_passes_backend_and_timeout(self):
        self.ssh.script = {"status": [(b"{}", 0)], "run": [(b"devbox: job j1\n", 0)]}
        code = self.run_cli("run", "--backend", "justrust", "--timeout", "90", "--", "cargo", "check", cwd=self.work)
        self.assertEqual(code, 0)
        remote_argv = [c for c in self.ssh.calls if c["remote"][1] == "run"][0]["remote"]
        self.assertEqual(remote_argv[remote_argv.index("--backend") + 1], "justrust")
        self.assertEqual(remote_argv[remote_argv.index("--timeout") + 1], "90")
        self.assertNotIn("--bundle-stdin", remote_argv)
        self.assertNotIn("--patch", remote_argv)

    def test_run_works_without_the_separator(self):
        # A PowerShell function passing @args drops `--` (README, "Using devbox").
        self.ssh.script = {"status": [(b"{}", 0)], "run": [(b"devbox: job j1\n", 0)]}
        code = self.run_cli("run", "--backend", "justrust", "cargo", "build", "--workspace", cwd=self.work)
        self.assertEqual(code, 0)
        remote_argv = [c for c in self.ssh.calls if c["remote"][1] == "run"][0]["remote"]
        self.assertEqual(remote_argv[remote_argv.index("--backend") + 1], "justrust")
        self.assertEqual(remote_argv[remote_argv.index("--") + 1:], ["cargo", "build", "--workspace"])

    def test_run_wakes_a_deallocated_box(self):
        self.azure.power = "deallocated"
        self.ssh.script = {"status": [(b"", 255), (b"{}", 0)], "run": [(b"devbox: job j1\nok\n", 0)]}
        self.assertEqual(self.run_cli("run", "--", "true", cwd=self.work), 0)
        self.assertEqual(len(self.azure.calls("/start")), 1)

    def test_a_dropped_connection_reattaches_without_repeating_output(self):
        self.ssh.script = {
            "status": [(b"{}", 0)],
            "run": [(b"devbox: job j9\nline one\nline t", 255, LOST)],
            "attach": [(b"line one\nline two\n", 255, LOST), (b"line one\nline two\ndone\n", 0)],
        }
        code = self.run_cli("run", "--", "cargo", "build", cwd=self.work)
        self.assertEqual(code, 0)
        self.assertEqual(self.out.getvalue(), b"devbox: job j9\nline one\nline two\ndone\n")
        attaches = [c["remote"] for c in self.ssh.calls if c["remote"][1] == "attach"]
        self.assertEqual(attaches, [["devbox-job", "attach", "j9"]] * 2)

    def test_reattach_gives_up_after_three_tries(self):
        self.ssh.script = {
            "status": [(b"{}", 0)],
            "run": [(b"devbox: job j9\n", 255, LOST)],
            "attach": [(b"", 255, b"ssh: connect to host devbox port 22: Connection timed out\r\n")],
        }
        self.assertEqual(self.run_cli("run", "--", "cargo", "build", cwd=self.work), 255)
        self.assertEqual(self.ssh.verbs().count("attach"), 3)
        self.assertIn("j9", self.err.getvalue())

    def test_a_drop_before_the_job_id_does_not_attach(self):
        self.ssh.script = {"status": [(b"{}", 0)], "run": [(b"", 255)]}
        self.assertEqual(self.run_cli("run", "--", "cargo", "build", cwd=self.work), 255)
        self.assertNotIn("attach", self.ssh.verbs())

    def test_run_needs_a_command(self):
        self.assertEqual(self.run_cli("run", cwd=self.work), 2)

    def test_ssh_stderr_is_not_job_output_and_does_not_shift_the_replay(self):
        warning = b"Warning: Permanently added 'devbox' (ED25519) to the list of known hosts.\r\n"
        self.ssh.script = {
            "status": [(b"{}", 0)],
            "run": [(b"devbox: job j9\nline one\n", 255, warning + LOST)],
            "attach": [(b"line one\nline two\n", 0)],
        }
        self.assertEqual(self.run_cli("run", "--", "cargo", "build", cwd=self.work), 0)
        self.assertEqual(self.out.getvalue(), b"devbox: job j9\nline one\nline two\n")
        self.assertIn("not responding", self.err.getvalue())
        self.assertIn("Permanently added", self.err.getvalue())

    def test_a_command_exiting_255_is_not_a_dropped_connection(self):
        self.ssh.script = {"status": [(b"{}", 0)], "run": [(b"devbox: job j9\nfailed\n", 255)]}
        self.assertEqual(self.run_cli("run", "--", "./exit255", cwd=self.work), 255)
        self.assertNotIn("attach", self.ssh.verbs())
        self.assertNotIn("gave up", self.err.getvalue())

    def test_a_job_that_exits_255_after_a_reattach_is_not_retried(self):
        self.ssh.script = {
            "status": [(b"{}", 0)],
            "run": [(b"devbox: job j9\n", 255, LOST)],
            "attach": [(b"failed\n", 255)],
        }
        self.assertEqual(self.run_cli("run", "--", "./exit255", cwd=self.work), 255)
        self.assertEqual(self.ssh.verbs().count("attach"), 1)
        self.assertNotIn("gave up", self.err.getvalue())

    def test_a_patch_too_big_for_the_command_line_is_a_clear_error_before_waking_the_box(self):
        self.azure.power = "deallocated"
        (self.work / "big.bin").write_bytes(os.urandom(40000))
        self.assertEqual(self.run_cli("run", "--", "cargo", "build", cwd=self.work), 125)
        self.assertIn("Commit them", self.err.getvalue())
        self.assertEqual(self.ssh.calls, [])
        self.assertEqual(self.azure.requests, [])

    def test_a_patch_under_the_limit_fits(self):
        (self.work / "small.bin").write_bytes(os.urandom(15000))
        remote_argv = remote.job_argv(ship.prepare(self.work), ["cargo", "build"])
        self.assertLessEqual(len(shlex.join(remote_argv)), remote.MAX_REMOTE_COMMAND)


class ProbeTest(RepoCase):
    def test_a_refused_host_key_fails_fast_instead_of_waiting(self):
        self.azure.power = "running"
        self.ssh.script = {"status": [(b"", 255, b"Host key verification failed.\r\n")]}
        self.assertEqual(self.run_cli("up"), 125)
        self.assertEqual(self.clock.sleeps, [])
        self.assertIn("Host key verification failed", self.err.getvalue())
        self.assertNotIn("Tailscale", self.err.getvalue())

    def test_a_refused_login_falls_back_locally(self):
        self.ssh.script = {"status": [(b"", 255, b"builder@devbox: Permission denied (publickey).\r\n")]}
        code = self.run_cli("run", "--fallback-local", "--", "cargo", "check", cwd=self.work)
        self.assertEqual(code, 7)
        self.assertIn("Permission denied", self.err.getvalue())
        self.assertEqual(self.azure.requests, [])

    def test_an_unreachable_host_still_waits(self):
        self.ssh.script = {"status": [(b"", 255, b"ssh: connect to host devbox port 22: Connection timed out\r\n"),
                                      (b"{}", 0)]}
        self.assertEqual(self.run_cli("up"), 0)
        self.assertTrue(self.clock.sleeps)


class RunSshTest(unittest.TestCase):
    def test_stdout_and_stderr_stay_apart(self):
        out, err = [], []
        script = "import sys; sys.stdout.write('job out'); sys.stdout.flush(); sys.stderr.write('ssh says')"
        code = remote.run_ssh([sys.executable, "-c", script], None, out.append, err.append)
        self.assertEqual(code, 0)
        self.assertEqual(b"".join(out), b"job out")
        self.assertEqual(b"".join(err), b"ssh says")

    def test_a_command_line_the_os_rejects_is_a_devbox_error(self):
        with mock.patch.object(remote, "start_streaming",
                               side_effect=OSError(206, "The filename or extension is too long")):
            with self.assertRaises(DevboxError) as caught:
                remote.run_ssh(["ssh", "x"], None, lambda c: None, lambda c: None)
        self.assertIn("too long", str(caught.exception))

    def test_missing_ssh_is_a_devbox_error(self):
        with mock.patch.object(remote, "start_streaming", side_effect=FileNotFoundError("ssh")):
            with self.assertRaises(DevboxError) as caught:
                remote.run_ssh(["ssh", "x"], None, lambda c: None, lambda c: None)
        self.assertIn("ssh is not installed", str(caught.exception))


class FallbackTest(RepoCase):
    def test_fallback_runs_locally_when_up_fails(self):
        self.azure.start_error = "exceeding approved quota"
        self.ssh.script = {"status": [(b"", 255)]}
        code = self.run_cli("run", "--fallback-local", "--", "cargo", "check", cwd=self.work)
        self.assertEqual(code, 7)
        self.assertEqual(self.local_calls, [["cargo", "check"]])
        self.assertIn("exceeding approved quota", self.err.getvalue())

    def test_fallback_runs_locally_when_not_configured(self):
        self.env = {}
        code = self.run_cli("run", "--fallback-local", "--", "cargo", "check", cwd=self.work)
        self.assertEqual(code, 7)
        self.assertEqual(self.ssh.calls, [])

    def test_fallback_runs_locally_when_azure_times_out(self):
        def open_(req, timeout=None):
            raise TimeoutError("The read operation timed out")
        self.azure.open = open_
        code = self.run_cli("run", "--fallback-local", "--", "cargo", "check", cwd=self.work)
        self.assertEqual(code, 7)
        self.assertEqual(self.local_calls, [["cargo", "check"]])

    def test_without_fallback_a_failed_up_is_an_error(self):
        self.azure.start_error = "exceeding approved quota"
        self.ssh.script = {"status": [(b"", 255)]}
        self.assertEqual(self.run_cli("run", "--", "cargo", "check", cwd=self.work), 125)
        self.assertEqual(self.local_calls, [])
        self.assertIn("--fallback-local", self.err.getvalue())


class LocalTest(CliCase):
    def setUp(self):
        super().setUp()
        patcher = mock.patch.object(local, "lock_path", return_value=self.tmp / "slot.lock")
        patcher.start()
        self.addCleanup(patcher.stop)

    def local_deps(self):
        deps = self.deps()
        deps.local_run = local.run_local
        deps.poll_interval = 0.05
        deps.sleep = lambda s: None
        return deps

    def test_local_runs_with_two_cargo_jobs(self):
        command = [sys.executable, "-c", "import os, sys; print(os.environ['CARGO_BUILD_JOBS']); sys.exit(4)"]
        code = local.run_local(command, self.local_deps())
        self.assertEqual(code, 4)
        self.assertEqual(self.out.getvalue().strip(), b"2")

    def test_local_refuses_under_eight_gb_free(self):
        self.free_gb = 6.0
        code = local.run_local([sys.executable, "-c", "print('ran')"], self.local_deps())
        self.assertEqual(code, 125)
        self.assertEqual(self.out.getvalue(), b"")
        self.assertIn("8 GB", self.err.getvalue())

    def test_local_stops_the_command_when_memory_runs_out(self):
        readings = iter([16.0, 16.0, 2.0])
        deps = self.local_deps()
        deps.free_memory_gb = lambda: next(readings, 2.0)
        command = [sys.executable, "-c", "import time; print('started', flush=True); time.sleep(60)"]
        code = local.run_local(command, deps)
        self.assertEqual(code, 125)
        self.assertIn("memory", self.err.getvalue())

    def test_ctrl_c_stops_the_build_before_releasing_the_slot(self):
        started = []
        real_start = local.start_streaming

        def spy(*args, **kwargs):
            proc, readers = real_start(*args, **kwargs)
            started.append(proc)
            return proc, readers

        readings = iter([16.0])

        def memory():
            reading = next(readings, None)
            if reading is None:
                raise KeyboardInterrupt
            return reading

        deps = self.local_deps()
        deps.free_memory_gb = memory
        command = [sys.executable, "-c", "import time; time.sleep(60)"]
        with mock.patch.object(local, "start_streaming", spy):
            with self.assertRaises(KeyboardInterrupt):
                local.run_local(command, deps)
        self.assertIsNotNone(started[0].poll())
        self.assertIn("interrupted", self.err.getvalue())
        # The slot is free again, with no wait.
        with local.slot_lock(deps):
            pass
        self.assertNotIn("waiting", self.err.getvalue())

    def test_a_second_caller_waits_for_the_slot(self):
        first = contextlib.ExitStack()
        first.enter_context(local.slot_lock(self.local_deps()))
        waits = []
        second = self.local_deps()

        def sleep(seconds):
            waits.append(seconds)
            first.close()  # the first caller finishes

        second.sleep = sleep
        entered = False
        with local.slot_lock(second):
            entered = True
        self.assertTrue(entered)
        self.assertEqual(len(waits), 1)
        self.assertIn("waiting for the local build slot", self.err.getvalue())

    def test_free_memory_reads_something(self):
        self.assertGreater(local.free_memory_gb(), 0)

class DashboardTest(CliCase):
    STATUS = {"slots": [{"slot": 0, "job": "20261223-201500-aaaa1111"}, {"slot": 1, "job": None}],
              "queue": [], "free_mem_gb": 100.0, "mem_floor_gb": 16, "free_disk_gb": 90.0, "idle_seconds": None}
    JOBS = (
        '20261223-201500-aaaa1111\t1766521000\t{"id": "20261223-201500-aaaa1111", "state": "running", '
        '"slot": 0, "exit_code": null, "argv": ["cargo", "test"], "base": "abc"}\n'
        '20261223-200000-bbbb2222\t1766520100\t{"state": "done", "slot": 1, "exit_code": 0, "argv": ["cargo", "check"]}\n'
        "garbage line\n"
    ).encode()
    CPU = "cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0 0 0"
    MEMINFO = ("MemTotal:       131072000 kB\nMemFree:        10485760 kB\nMemAvailable:   115343360 kB\n"
               "Buffers:          1048576 kB\nCached:         104857600 kB\nShmem:            1048576 kB\n"
               "SReclaimable:    2097152 kB\n")
    NETDEV = ("Inter-|   Receive                                                |  Transmit\n"
              " face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop\n"
              "    lo: 9000 10 0 0 0 0 0 0 9000 10 0 0 0 0 0 0\n"
              "  eth0: 1000 10 0 0 0 0 0 0 500 10 0 0 0 0 0 0\n"
              "  eth1: 1000 10 0 0 0 0 0 0 500 10 0 0 0 0 0 0\n"
              "tailscale0: 77 1 0 0 0 0 0 0 66 1 0 0 0 0 0 0\n"
              "slave eth1\n")
    SCCACHE = json.dumps({"stats": {"compile_requests": 100, "requests_not_cacheable": 10,
                                    "cache_hits": {"counts": {"Rust": 30, "C/C++": 10}},
                                    "cache_misses": {"counts": {"Rust": 60}},
                                    "cache_errors": {"counts": {}}},
                          "cache_size": 2147483648, "max_cache_size": 32212254720, "version": "0.12.0"})
    PS = ("      1      10    1000  15000 root     /run/current-system/systemd/lib/systemd/systemd\n"
          "    200     100     500 800000 builder  /nix/store/abc-rustc/bin/rustc --crate-name h7_lua --edition 2021\n"
          "    300       5      20   2048 builder  [kworker/0:1]\n"
          "bad line\n")

    def collector(self, gh=None, wall=None):
        cfg = config.load(self.deps())
        runs = [{"databaseId": 2, "event": "workflow_run"},
                {"databaseId": 1, "status": "completed", "conclusion": "success", "event": "push"}]
        self.wall = [1766521005]
        return dashboard.Collector(cfg, self.deps(), gh=gh or (lambda argv, cwd: json.dumps(runs).encode()),
                                   wall=wall or (lambda: self.wall[0]))

    T0 = 1766521005.0  # the box's clock at the first sample

    @classmethod
    def sample(cls, status, t=None, cpu=None, code=0, disk="259 1 nvme0n2 10 0 1000 0 20 0 2000 0 0",
               net=None, uptime="3600.5 100.0"):
        """One stream sample, as the loop on the box prints it."""
        text = status if isinstance(status, str) else json.dumps(status)
        m = dashboard.MARK
        out = "%ssample %.6f\n" % (m, cls.T0 if t is None else t)
        out += "%sstat\n%s\n" % (m, cpu or cls.CPU)
        out += "%sloadavg\n0.52 0.48 0.40 3/1234 5678\n" % m
        out += "%suptime\n%s\n" % (m, uptime)
        out += "%smeminfo\n%s" % (m, cls.MEMINFO)
        out += "%sdisk\n %s\n134217728000 96636764160\n" % (m, disk)
        out += "%snet\n%s" % (m, net or cls.NETDEV)
        out += "%sstatus %d\n%s\n" % (m, code, text)
        return out + "%send" % m

    @classmethod
    def details(cls, jobs=None, sccache=None, ps=None, du=None):
        """The details login's output."""
        m = dashboard.MARK
        out = "%sjobs\n%s" % (m, (cls.JOBS if jobs is None else jobs).decode())
        out += "%ssccache\n%s\n" % (m, sccache if sccache is not None else cls.SCCACHE)
        if ps is not None:
            out += "%sps\n%s" % (m, ps)
        if du is not None:
            out += "%sdu\n%s" % (m, du)
        return (out + "%send\n" % m).encode()

    def feed(self, c, *samples):
        """Runs one stream login that prints `samples` and ends."""
        proc = FakeStreamProc("".join(s + "\n" for s in samples))
        c.stream.spawn = lambda argv: proc
        return c.stream.connect_once()

    # Parsers

    def test_split_sections(self):
        sections = dashboard.split_sections("junk\n@@devbox status 3\n{}\n@@devbox stat\na\nb\n@@devbox end\n")
        self.assertEqual(sections, {"status": ("3", "{}"), "stat": ("", "a\nb")})

    def test_parse_cpu_reads_the_total_and_every_core(self):
        cpu = dashboard.parse_cpu(self.CPU + "\ncpu2 oops\nintr 5 6\n")
        self.assertEqual(cpu["total"], [100, 0, 100, 800, 0, 0, 0, 0])
        self.assertEqual(len(cpu["cores"]), 2)
        self.assertEqual(dashboard.parse_cpu("cpu 1 2 3 4")["total"], [1, 2, 3, 4, 0, 0, 0, 0])
        self.assertEqual(dashboard.parse_cpu(""), {"total": None, "cores": []})

    def test_cpu_split_and_percent(self):
        before = [100, 0, 100, 800, 0, 0, 0, 0]
        after = [400, 100, 200, 1100, 100, 50, 50, 0]
        # 1000 ticks: 400 user+nice, 200 system+irq+softirq, 100 iowait, 300 idle.
        self.assertEqual(dashboard.cpu_split(before, after),
                         {"busy": 60.0, "user": 40.0, "system": 20.0, "iowait": 10.0})
        self.assertEqual(dashboard.cpu_percent(before, after), 60.0)
        self.assertIsNone(dashboard.cpu_split(None, after))
        self.assertIsNone(dashboard.cpu_split(after, before))  # counters went back: a reboot
        self.assertIsNone(dashboard.cpu_split(before, before))

    def test_core_percents(self):
        before = [[0, 0, 0, 100, 0, 0, 0, 0], [0, 0, 0, 100, 0, 0, 0, 0]]
        after = [[75, 0, 0, 125, 0, 0, 0, 0], [0, 0, 0, 100, 0, 0, 0, 0]]
        self.assertEqual(dashboard.core_percents(before, after), [75, None])
        self.assertIsNone(dashboard.core_percents(before, after[:1]))  # a core came or went
        self.assertIsNone(dashboard.core_percents(None, after))

    def test_parse_meminfo_separates_cache_from_used(self):
        mem = dashboard.parse_meminfo(self.MEMINFO)
        # cache = Cached + SReclaimable - Shmem + Buffers = 100 + 2 - 1 + 1 GiB;
        # used = 125 total - 10 free - 1 buffers - 101 cache.
        self.assertEqual(mem, {"total": 125.0, "free": 10.0, "available": 110.0, "buffers": 1.0,
                               "cache": 102.0, "used": 13.0})
        self.assertIsNone(dashboard.parse_meminfo("MemFree: 1 kB\n"))
        no_avail = dashboard.parse_meminfo("MemTotal: 1048576 kB\nMemFree: 524288 kB\n")
        self.assertEqual(no_avail["available"], 0.5)

    def test_parse_disk_and_rates_with_counter_resets(self):
        disk = dashboard.parse_disk(" 259 1 nvme0n2 10 0 1000 0 20 0 2000 0 0 0 0\n134217728000 96636764160\n")
        self.assertEqual(disk, {"read": 512000, "write": 1024000, "size": 134217728000, "avail": 96636764160})
        self.assertEqual(dashboard.parse_disk("")["read"], None)
        self.assertEqual(dashboard.rate(1000, 6000, 5), 1000.0)
        self.assertIsNone(dashboard.rate(6000, 1000, 5))  # reset
        self.assertIsNone(dashboard.rate(None, 1000, 5))
        self.assertIsNone(dashboard.rate(1000, 2000, 0))

    def test_parse_netdev_skips_lo_tailscale_and_bonded_vfs(self):
        self.assertEqual(dashboard.parse_netdev(self.NETDEV), (1000, 500))
        self.assertEqual(dashboard.parse_netdev(self.NETDEV.replace("slave eth1\n", "")), (2000, 1000))
        self.assertIsNone(dashboard.parse_netdev("    lo: 1 2 3 4 5 6 7 8 9 10\n"))

    def test_parse_sccache_and_its_window(self):
        sc = dashboard.parse_sccache(self.SCCACHE)
        self.assertEqual(sc["requests"], 100)
        self.assertEqual((sc["hits"], sc["misses"]), (40, 60))
        self.assertEqual(sc["hit_rate"], 40.0)
        self.assertEqual((sc["size_gb"], sc["max_gb"]), (2.0, 30.0))
        self.assertIsNone(dashboard.parse_sccache(""))
        self.assertIsNone(dashboard.parse_sccache("not json"))
        later = dict(sc, hits=70, misses=70, requests=150)
        self.assertEqual(dashboard.sccache_window(sc, later), {"hit_rate": 75.0, "requests": 50})
        idle = dashboard.sccache_window(sc, sc)
        self.assertEqual(idle, {"hit_rate": None, "requests": 0})
        restarted = dict(sc, hits=1, misses=0, requests=1)
        self.assertIsNone(dashboard.sccache_window(sc, restarted))

    def test_parse_ps_and_top_processes(self):
        procs = dashboard.parse_ps(self.PS)
        self.assertEqual([p["pid"] for p in procs], [1, 200, 300])
        self.assertEqual(procs[1]["name"], "rustc h7_lua")
        self.assertEqual(procs[1]["rss"], 800000 * 1024)
        self.assertEqual(procs[2]["name"], "[kworker/0:1]")
        self.assertEqual(procs[0]["name"], "systemd")
        first = dashboard.top_procs(None, procs, None)
        self.assertEqual(first["cpu"][0]["pid"], 300)   # 5 s over 20 s: 25% lifetime average
        later = [dict(p) for p in procs]
        later[1].update(cpu_s=115, age=510)               # 15 s of CPU in 10 s: 150%
        later.append({"pid": 400, "cpu_s": 2, "age": 4, "rss": 1, "user": "b", "name": "cc", "args": "cc"})
        top = dashboard.top_procs(procs, later, 10)
        self.assertEqual([(r["pid"], r["cpu"]) for r in top["cpu"][:2]], [(200, 150.0), (400, 50.0)])
        self.assertEqual(top["rss"][0]["pid"], 200)
        self.assertEqual(top["count"], 4)
        self.assertEqual(len(dashboard.top_procs(None, procs * 5, None, limit=3)["cpu"]), 3)

    def test_parse_du(self):
        du = dashboard.parse_du("8000\t/srv/devbox/slots/0/target\n9000\t/srv/devbox/slots/7/target\n"
                                "500\t/srv/devbox/sccache\nnoise\n")
        self.assertEqual(du, {"slots": {"0": 8000, "7": 9000}, "sccache": 500})
        self.assertIsNone(dashboard.parse_du(""))

    def test_parse_jobs_reads_status_lines_and_skips_garbage(self):
        jobs = dashboard.parse_jobs(self.JOBS.decode())
        self.assertEqual([j["id"] for j in jobs], ["20261223-201500-aaaa1111", "20261223-200000-bbbb2222"])
        self.assertEqual(jobs[0]["command"], "cargo test")
        self.assertEqual(jobs[0]["submitted"], 1798056900)  # 2026-12-23 20:15:00 UTC
        self.assertEqual(jobs[1]["exit_code"], 0)
        self.assertEqual(jobs[1]["updated"], 1766520100)
        self.assertEqual([j["outcome"] for j in jobs], ["running", "passed"])

    def test_outcomes(self):
        o = lambda **k: dashboard.outcome(dict({"state": "done"}, **k))  # noqa: E731
        self.assertEqual(o(exit_code=0), "passed")
        self.assertEqual(o(exit_code=1), "failed")
        self.assertEqual(o(exit_code=124), "timeout")
        self.assertEqual(o(exit_code=125), "error")
        self.assertEqual(o(state="queued"), "queued")

    @staticmethod
    def job(job_id, state, mtime, slot=0, code=None):
        return {"id": job_id, "state": state, "slot": slot, "exit_code": code, "command": "cargo test",
                "base": None, "submitted": dashboard.job_submitted(job_id), "updated": mtime,
                "outcome": dashboard.outcome({"state": state, "exit_code": code})}

    def test_job_timing_learns_real_starts_across_polls(self):
        sub = dashboard.job_submitted("20261223-201500-aaaa1111")
        starts = {}
        running = [self.job("20261223-201500-aaaa1111", "running", sub + 30)]
        dashboard.apply_timing(running, starts, sub + 90)
        self.assertEqual((running[0]["started"], running[0]["wait"], running[0]["duration"]), (sub + 30, 30, 60))
        done = [self.job("20261223-201500-aaaa1111", "done", sub + 330, code=0)]
        dashboard.apply_timing(done, starts, sub + 400)
        self.assertEqual((done[0]["started"], done[0]["ended"], done[0]["duration"]), (sub + 30, sub + 330, 300))
        self.assertFalse(done[0]["estimated"])
        # Never seen running: the submit time stands in, marked estimated.
        unseen = [self.job("20261223-201500-cccc3333", "done", sub + 100, code=1)]
        dashboard.apply_timing(unseen, {}, sub + 400)
        self.assertEqual((unseen[0]["started"], unseen[0]["duration"], unseen[0]["wait"]), (sub, 100, None))
        self.assertTrue(unseen[0]["estimated"])
        # A long queue: the previous job in the same slot bounds the start.
        pair = [self.job("20261223-201500-eeee5555", "done", sub + 900, slot=2, code=0),
                self.job("20261223-201500-ffff6666", "done", sub + 600, slot=2, code=0)]
        dashboard.apply_timing(pair, {}, sub + 1000)
        self.assertEqual([(j["started"], j["duration"]) for j in pair], [(sub + 600, 300), (sub, 600)])
        queued = [self.job("20261223-201500-dddd4444", "queued", sub, slot=None)]
        dashboard.apply_timing(queued, {}, sub + 45)
        self.assertEqual((queued[0]["started"], queued[0]["wait"], queued[0]["duration"]), (None, 45, None))

    def test_job_analytics(self):
        base = dashboard.job_submitted("20261223-200000-aaaa0000")
        starts = {}
        jobs = [
            self.job("20261223-200000-aaaa0001", "running", base + 600, slot=1),
            self.job("20261223-200000-aaaa0000", "running", base + 10, slot=0),
        ]
        dashboard.apply_timing(jobs, starts, base + 600)
        jobs = [
            self.job("20261223-200000-aaaa0001", "done", base + 700, slot=1, code=124),
            self.job("20261223-200000-aaaa0000", "done", base + 100, slot=0, code=0),
            self.job("20261223-200000-aaaa0002", "done", base + 50, slot=2, code=1),
            self.job("20261223-200000-aaaa0003", "done", base + 45, slot=3, code=0),
            self.job("20261223-200000-aaaa0004", "queued", base, slot=None),
            self.job("20261223-180000-aaaa0005", "done", base - 3600, slot=4, code=0),  # before the range
        ]
        dashboard.apply_timing(jobs, starts, base + 800)
        a = dashboard.job_analytics(jobs, base, base + 900, slots=8)
        self.assertEqual(a["counts"], {"passed": 2, "failed": 1, "timeout": 1, "error": 0})
        self.assertEqual(a["finished"], 4)
        self.assertEqual(a["success_rate"], 50.0)
        self.assertEqual(a["wait_n"], 2)                 # only real starts count
        self.assertEqual((a["wait_p50"], a["wait_p95"]), (305.0, 570.5))
        # Durations 100, 90, 50, 45 s.
        self.assertEqual(a["histogram"]["counts"][:3], [0, 2, 2])
        self.assertEqual(a["duration_p50"], 70.0)
        self.assertEqual(a["per_bin"]["step"], 60)
        self.assertEqual(sum(b["passed"] for b in a["per_bin"]["bins"]), 2)
        self.assertEqual(sum(b["failed"] for b in a["per_bin"]["bins"]), 2)
        self.assertEqual({t["slot"] for t in a["timeline"]}, {0, 1, 2, 3})
        self.assertEqual([s["id"] for s in a["slowest"][:2]], ["20261223-180000-aaaa0005", "20261223-200000-aaaa0001"])
        self.assertIsNone(dashboard.job_analytics([], 0, 3600)["success_rate"])
        self.assertEqual(dashboard.job_analytics([], 0, 10800)["per_bin"]["step"], 180)

    def test_downsample(self):
        points = [{"t": n, "cpu": float(n), "queue": n % 3, "cores": [n, None], "mem_used": None}
                  for n in range(10)]
        self.assertEqual(dashboard.downsample(points, 20), points)
        out = dashboard.downsample(points, 4)
        self.assertEqual(len(out), 4)                    # buckets of 3: 0-2, 3-5, 6-8, 9
        self.assertEqual(out[0], {"t": 2, "cpu": 1.0, "queue": 2, "cores": [1, None], "mem_used": None})
        self.assertEqual(out[-1]["t"], 9)
        self.assertEqual(len(dashboard.downsample([{"t": n, "cpu": 1} for n in range(2160)], 600)), 540)

    def test_alert_rules(self):
        now = 10000
        ok = {"vm": {"power": "running"}, "box": dict(self.STATUS), "uptime": 3600, "uptime_at": now}
        self.assertEqual(dashboard.alerts(ok, [], now), [])
        keys = lambda state, history=(): [(a["level"], a["key"]) for a in dashboard.alerts(state, history, now)]  # noqa: E731
        self.assertEqual(keys(dict(ok, box=dict(self.STATUS, free_disk_gb=33.0))), [("warning", "disk")])
        self.assertEqual(keys(dict(ok, box=dict(self.STATUS, free_disk_gb=28.0))), [("critical", "disk")])
        # The scheduler's own floor (devbox-job status) wins over the default.
        self.assertEqual(keys(dict(ok, box=dict(self.STATUS, free_disk_gb=28.0, disk_floor_gb=20))), [])
        self.assertEqual(keys(dict(ok, box=dict(self.STATUS, free_mem_gb=20.0))), [("warning", "memory")])
        self.assertEqual(keys(dict(ok, box=dict(self.STATUS, free_mem_gb=12.0))), [("critical", "memory")])
        self.assertEqual(keys(dict(ok, uptime=11 * 3600 + 60)), [("warning", "uptime")])
        self.assertEqual(keys(dict(ok, uptime=11.6 * 3600, uptime_at=now - 60)), [("critical", "uptime")])
        self.assertEqual(keys(dict(ok, box=None, box_error="ssh to the box failed", vm={"error": "Azure: 403"},
                                   runs_error="gh failed")),
                         [("critical", "azure"), ("critical", "ssh"), ("info", "github")])
        growing = [{"t": now - 300 + 5 * n, "queue": 2 + n // 10} for n in range(61)]
        self.assertEqual(keys(ok, growing), [("warning", "queue")])
        dipped = [dict(p) for p in growing]
        dipped[30]["queue"] = 0
        self.assertEqual(keys(ok, dipped), [])
        short = growing[-20:]                             # under five minutes of history
        self.assertEqual(keys(ok, short), [])

    def test_a_hold_turns_the_uptime_alerts_off(self):
        now = 10000
        capped = {"vm": {"power": "running"}, "box": dict(self.STATUS), "uptime": 11.6 * 3600, "uptime_at": now}
        keys = lambda state: [(a["level"], a["key"]) for a in dashboard.alerts(state, [], now)]  # noqa: E731
        self.assertEqual(keys(dict(capped, hold="forever")), [("info", "hold")])
        self.assertEqual(keys(dict(capped, hold=str(now + 60))), [("info", "hold")])
        self.assertEqual(keys(dict(capped, hold=str(now - 60))), [("critical", "uptime")])
        self.assertEqual(keys(dict(capped, hold="soon")), [("critical", "uptime")])

    # The stream

    def test_the_stream_script_reads_everything_the_charts_need(self):
        c = self.collector()
        argv = c.stream.argv
        self.assertEqual(argv[0], "ssh")
        self.assertIn("ServerAliveInterval=5", argv)
        self.assertEqual(argv[-2], c.box.target)
        remote_argv = shlex.split(argv[-1])
        self.assertEqual(remote_argv[:2], ["sh", "-c"])
        for part in ("while :", "date +%s.%N", "/proc/stat", "/proc/loadavg", "/proc/meminfo",
                     "/proc/diskstats", "df -B1", "/proc/net/dev", "timeout 5 devbox-job status --json",
                     "sleep"):
            self.assertIn(part, remote_argv[2])
        # The slow parts stay off the stream.
        for part in ("sccache", "ps -eo", "du -sb"):
            self.assertNotIn(part, remote_argv[2])

    def test_stream_samples_are_parsed_and_stamped_with_the_box_clock(self):
        c = self.collector()
        self.wall[0] = self.T0 + 7.5  # this machine's clock is off and ssh is slow: no matter
        net2 = self.NETDEV.replace("eth0: 1000", "eth0: 3000").replace("0 500 10", "0 900 10", 1)
        got = self.feed(c, self.sample(self.STATUS),
                        self.sample(self.STATUS, t=self.T0 + 2,
                                    cpu="cpu  400 0 200 1100 100 0 0 0 0 0\ncpu0 75 0 0 125 0 0 0 0\n"
                                        "cpu1 50 0 50 400 0 0 0 0 0 0",
                                    disk="259 1 nvme0n2 10 0 5000 0 20 0 6000 0 0", net=net2))
        self.assertEqual(got, 2)
        state = c.snapshot()
        self.assertEqual([p["t"] for p in state["history"]], [self.T0, self.T0 + 2])
        first, last = state["history"]
        self.assertIsNone(first["cpu"])
        self.assertEqual((first["mem_used"], first["busy_slots"], first["queue"], first["disk_free"]),
                         (13.0, 1, 0, 90.0))
        self.assertEqual(set(first), {"t", *dashboard.POINT_KEYS})
        # 800 more ticks, 300 idle + 100 iowait of them: 50% busy.
        self.assertEqual((last["cpu"], last["cpu_user"], last["cpu_system"], last["cpu_iowait"]),
                         (50.0, 37.5, 12.5, 12.5))
        self.assertEqual(last["disk_read"], 4000 * 512 / 2)
        self.assertEqual((last["net_rx"], last["net_tx"]), (1000, 200))
        self.assertEqual(state["box"]["free_mem_gb"], 100.0)
        self.assertEqual((state["cpu"]["cores"], state["cpu"]["load1"]), (2, 0.52))
        self.assertEqual(state["mem"]["cache"], 102.0)
        self.assertEqual(state["uptime"], 3600.5)
        self.assertEqual(state["stream"]["samples"], 2)
        self.assertEqual(state["stream"]["age"], 0)

    def test_slot_cleanings_reach_the_timeline_and_outlive_the_box_list(self):
        c = self.collector()
        t = int(self.T0)
        cleaning = dict(self.STATUS, slots=[
            {"slot": 0, "job": None, "state": "cleaning", "clean_reason": "size cap",
             "cleaning_since": t - 5, "freeing_bytes": 103 * 2 ** 30},
            {"slot": 1, "job": None, "state": "idle"}],
            cleanings=[{"slot": 1, "start": t - 60, "end": t - 59, "reason": "low disk",
                        "bytes": 2 ** 30, "freed_bytes": 2 * 2 ** 30}])
        self.feed(c, self.sample(cleaning))
        items = [i for i in c.snapshot()["analytics"]["timeline"] if i.get("kind") == "cleaning"]
        self.assertEqual([(i["slot"], i["end"], i["command"]) for i in items],
                         [(1, t - 59, "clean target (low disk, 2.0 GB)"),
                          (0, None, "clean target (size cap, 103.0 GB)")])
        # The box forgot both; the dashboard still shows them, the open one closed.
        self.feed(c, self.sample(dict(self.STATUS, cleanings=[]), t=self.T0 + 2))
        items = [i for i in c.snapshot()["analytics"]["timeline"] if i.get("kind") == "cleaning"]
        self.assertEqual([(i["slot"], i["end"]) for i in items], [(1, t - 59), (0, t - 5)])

    def test_cleaning_items_skip_bad_entries_and_other_ranges(self):
        items = dashboard.cleaning_items([{"slot": 0, "start": 10, "end": 20, "reason": "requested"},
                                          {"slot": 1, "start": 5000, "end": 5001},
                                          {"start": 10}, "junk"], 0, 100)
        self.assertEqual([(i["id"], i["outcome"], i["command"]) for i in items],
                         [("clean-0-10", "cleaning", "clean target (requested)")])

    def test_the_stream_skips_noise_and_survives_a_bad_sample(self):
        c = self.collector()
        bad = self.sample(self.STATUS).replace("sample %.6f" % self.T0, "sample oops")
        half = self.sample(self.STATUS, t=self.T0 + 4).rsplit("\n", 1)[0]  # cut off before its end
        got = self.feed(c, "motd line", self.sample(self.STATUS), bad,
                        self.sample(self.STATUS, t=self.T0 + 2), half)
        self.assertEqual(got, 2)
        self.assertEqual([p["t"] for p in c.history], [self.T0, self.T0 + 2])

    def test_a_failed_status_still_reports_cpu(self):
        c = self.collector()
        self.feed(c, self.sample("", code=1))
        state = c.snapshot()
        self.assertIsNone(state["box"])
        self.assertIn("devbox-job status failed (exit 1)", state["box_error"])
        self.assertEqual(state["cpu"]["cores"], 2)
        self.assertEqual(state["history"][0]["mem_used"], 13.0)
        self.assertIsNone(state["history"][0]["queue"])

    def test_the_stream_reconnects_and_counters_restart_after_a_drop(self):
        c = self.collector()
        logins = [
            FakeStreamProc(self.sample(self.STATUS) + "\n" + self.sample(self.STATUS, t=self.T0 + 2) + "\n",
                           stderr="Connection to h7-devbox closed by remote host.", code=255),
            FakeStreamProc(self.sample(self.STATUS, t=self.T0 + 30) + "\n"
                           + self.sample(self.STATUS, t=self.T0 + 32) + "\n"),
        ]
        spawned = []

        def spawn(argv):
            if not logins:
                c.stream.stop()
                raise DevboxError("no more logins")
            spawned.append(argv)
            return logins.pop(0)

        c.stream.spawn = spawn
        c.stream.set_wanted(True)
        with mock.patch.object(dashboard, "backoff", lambda failures: 0.01):
            thread = threading.Thread(target=c.stream.run, daemon=True)
            thread.start()
            thread.join(5)
        self.assertFalse(thread.is_alive())
        self.assertEqual(len(spawned), 2)
        info = c.stream.info()
        self.assertEqual((info["connects"], info["reconnects"], info["samples"]), (2, 1, 4))
        points = list(c.history)
        self.assertEqual([p["t"] for p in points], [self.T0, self.T0 + 2, self.T0 + 30, self.T0 + 32])
        self.assertIsNone(points[2]["cpu"])  # no rate across the outage
        # The outage is a real gap on the chart.
        self.wall[0] = self.T0 + 33
        history = c.snapshot(300)["history"]
        self.assertEqual([p.get("gap", False) for p in history], [False, False, True, False, False])

    def test_reconnects_back_off(self):
        self.assertEqual([dashboard.backoff(n) for n in range(8)], [1, 1, 2, 4, 8, 16, 30, 30])

    def test_a_quiet_stream_is_dropped(self):
        now = [100.0]
        c = self.collector()
        c.stream.clock = lambda: now[0]
        proc = FakeStreamProc(self.sample(self.STATUS) + "\n", hang=True)
        c.stream.spawn = lambda argv: proc
        result = []
        thread = threading.Thread(target=lambda: result.append(c.stream.connect_once()), daemon=True)
        thread.start()
        proc.reading.wait(5)        # it printed a sample, then went quiet
        c.stream.check()            # not stale yet
        self.assertFalse(proc.killed)
        now[0] += dashboard.STREAM_STALE + 1
        c.stream.check()
        thread.join(5)
        self.assertTrue(proc.killed)
        self.assertEqual(result, [1])
        self.assertIn("sent nothing", c.stream.info()["error"])

    # Gaps

    def test_a_late_sample_draws_through_and_an_outage_breaks_the_line(self):
        step = dashboard.STREAM_EVERY
        points = [{"t": t} for t in (0, 2, 4, 9, 11, 13, 40, 42)]  # 5 s late at 9, out for 27 s at 40
        out = dashboard.mark_gaps(points, step)
        self.assertEqual([p["t"] for p in out], [0, 2, 4, 9, 11, 13, 15, 40, 42])
        self.assertEqual([p.get("gap", False) for p in out], [False] * 6 + [True, False, False])
        self.assertEqual(dashboard.mark_gaps([{"t": 0}, {"t": 6}], step), [{"t": 0}, {"t": 6}])  # 3 intervals: fine
        self.assertEqual(len(dashboard.mark_gaps([{"t": 0}, {"t": 6.5}], step)), 3)  # longer: a gap
        self.assertEqual(dashboard.mark_gaps([], step), [])

    def test_the_page_breaks_lines_only_at_gap_markers(self):
        page = dashboard.PAGE.read_text(encoding="utf-8")
        self.assertIn("if (p.gap) { if (run.length) runs.push(run); run = []; continue; }", page)
        self.assertNotIn("p.t - run[run.length - 1].t > gap", page)
        self.assertIn("const prev = i && !p.brk ? pts[i - 1].t : p.t - step;", page)  # heatmap fills short gaps
        self.assertIn('id="stream"', page)

    # The collector

    def test_a_deallocated_box_is_not_reached_over_ssh(self):
        c = self.collector()
        c.poll(0)
        state = c.snapshot()
        self.assertEqual(state["vm"]["power"], "deallocated")
        self.assertIsNone(state["box"])
        self.assertEqual([r["databaseId"] for r in state["runs"]], [1])  # bot-started runs hidden
        self.assertEqual(self.ssh.calls, [])
        self.assertFalse(state["stream"]["wanted"])

    def test_the_collector_keeps_the_hold_tag(self):
        self.azure.tags[hold.TAG] = "forever"
        c = self.collector()
        c.poll(0)
        self.assertEqual(c.snapshot()["hold"], "forever")
        self.azure.tags_status = 403
        c.poll(dashboard.SLOW_EVERY)
        self.assertIsNone(c.snapshot()["hold"])

    def test_a_running_box_wants_the_stream_and_polls_details_in_one_login(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(self.details(ps=self.PS, du="10\t/srv/devbox/slots/0/target\n"), 0)]}
        c = self.collector()
        c.poll(0)
        state = c.snapshot()
        self.assertTrue(state["stream"]["wanted"])
        self.assertEqual(len(state["jobs"]), 2)
        self.assertEqual(state["sccache"]["hit_rate"], 40.0)
        self.assertEqual(state["sizes"]["slots"], {"0": 10})
        self.assertEqual(state["procs"]["rss"][0]["name"], "rustc h7_lua")
        self.assertEqual([call["remote"][:2] for call in self.ssh.calls], [["sh", "-c"]])
        script = self.ssh.calls[0]["remote"][2]
        for part in ("status.json", "SCCACHE_DIR=/srv/devbox/sccache", "ps -eo", "du -sb"):
            self.assertIn(part, script)
        # Polled again within DETAILS_EVERY: no new ssh calls.
        c.poll(1)
        self.assertEqual(len(self.ssh.calls), 1)

    def test_ps_and_du_run_only_when_due(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(self.details(ps=self.PS, du=""), 0)]}
        c = self.collector()
        for n in range(13):
            c.poll(n * dashboard.DETAILS_EVERY)
        scripts = [call["remote"][2] for call in self.ssh.calls]
        self.assertEqual(len(scripts), 13)
        self.assertEqual(sum("ps -eo" in s for s in scripts), 7)    # every 10 s
        self.assertEqual(sum("du -sb" in s for s in scripts), 2)    # every 60 s

    def test_the_sccache_window_rides_along_on_stream_points(self):
        self.azure.power = "running"
        sc2 = json.loads(self.SCCACHE)
        sc2["stats"]["cache_hits"]["counts"]["Rust"] = 60
        sc2["stats"]["compile_requests"] = 140
        self.ssh.script = {"-c": [(self.details(), 0), (self.details(sccache=json.dumps(sc2)), 0)]}
        c = self.collector()
        c.poll(0)
        self.wall[0] += 5
        c.poll(dashboard.DETAILS_EVERY)
        self.feed(c, self.sample(self.STATUS))
        last = c.snapshot()["history"][-1]
        self.assertEqual(last["sc_hit_rate"], 100.0)
        self.assertEqual(last["sc_requests"], 8.0)
        self.assertEqual(last["sc_size"], 2.0)

    def test_slow_pollers_never_hold_up_the_stream(self):
        self.azure.power = "running"
        release = threading.Event()
        entered = threading.Event()

        def slow_gh(argv, cwd):
            entered.set()
            release.wait(10)
            return b"[]"

        c = self.collector(gh=slow_gh)
        blocked = threading.Thread(target=c.poll_cloud, args=(0,), daemon=True)
        blocked.start()
        self.assertTrue(entered.wait(5))
        # GitHub is stuck, yet samples keep landing.
        self.feed(c, *[self.sample(self.STATUS, t=self.T0 + 2 * n) for n in range(5)])
        self.assertTrue(blocked.is_alive())
        self.assertEqual(len(c.history), 5)
        self.assertEqual(len(c.snapshot()["history"]), 5)  # and the page can still read them
        release.set()
        blocked.join(5)

    def test_history_keeps_three_hours_and_serves_only_the_range(self):
        c = self.collector()
        n = dashboard.HISTORY_POINTS + 15
        self.feed(c, *[self.sample(self.STATUS, t=self.T0 + i * dashboard.STREAM_EVERY) for i in range(n)])
        self.wall[0] = self.T0 + (n - 1) * dashboard.STREAM_EVERY
        self.assertEqual(len(c.history), dashboard.HISTORY_POINTS)
        self.assertEqual(dashboard.HISTORY_POINTS * dashboard.STREAM_EVERY, 3 * 3600)
        five = c.snapshot(300, 600)
        self.assertEqual(five["range"], 300)
        self.assertEqual(len(five["history"]), 151)
        self.assertEqual(five["step"], 2)
        three = c.snapshot(10800, 600)
        self.assertLessEqual(len(three["history"]), 600)
        self.assertEqual(three["step"], 18)
        self.assertFalse(any(p.get("gap") for p in three["history"]))
        self.assertEqual(c.snapshot(12345, 100)["range"], dashboard.DEFAULT_RANGE)

    def test_a_stopped_box_forgets_the_last_readings(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(self.details(), 0)]}
        c = self.collector()
        c.poll(0)
        self.feed(c, self.sample(self.STATUS))
        self.azure.power = "deallocated"
        c.poll(dashboard.SLOW_EVERY)
        state = c.snapshot()
        self.assertIsNone(state["cpu"])
        self.assertFalse(state["stream"]["wanted"])
        self.assertEqual(c._prev, {})

    def test_errors_are_reported_not_raised(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(b"", 255, b"connection refused\n")]}

        def broken_gh(argv, cwd):
            raise DevboxError("gh is not installed, so GitHub runs are hidden")

        c = self.collector(gh=broken_gh)
        c.poll(0)
        state = c.snapshot()
        self.assertIn("connection refused", state["jobs_error"])
        self.assertIn("gh is not installed", state["runs_error"])
        self.assertEqual([(a["level"], a["key"]) for a in state["alerts"]], [("warning", "ssh"), ("info", "github")])

    def test_a_silent_stream_raises_an_alert(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(self.details(), 0)]}
        c = self.collector()
        c.poll(0)
        self.feed(c, self.sample(self.STATUS))
        self.assertEqual([a["key"] for a in c.snapshot()["alerts"]], [])
        self.wall[0] += 20
        state = c.snapshot()
        self.assertFalse(state["stream"]["live"])
        self.assertEqual(state["stream"]["age"], 20)
        alert = state["alerts"][0]
        self.assertEqual((alert["level"], alert["key"]), ("critical", "ssh"))
        self.assertIn("No samples from the box for 20 s", alert["text"])

    def test_log_rejects_bad_job_ids_and_tails_good_ones(self):
        c = self.collector()
        with self.assertRaises(DevboxError):
            c.log("../etc/passwd")
        self.ssh.script = {"-c": [(b"hello log", 0)]}
        self.assertEqual(c.log("j1"), "hello log")
        self.assertEqual(self.ssh.calls[-1]["remote"], ["tail", "-c", str(dashboard.LOG_BYTES),
                                                        "/srv/devbox/jobs/j1/log"])

    def test_the_http_api_serves_the_page_state_and_range(self):
        c = self.collector()
        c.poll(0)
        server = dashboard.ThreadingHTTPServer(("127.0.0.1", 0), dashboard.make_handler(c))
        thread = __import__("threading").Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            conn = http.client.HTTPConnection("127.0.0.1", server.server_address[1], timeout=5)
            conn.request("GET", "/api/state?range=300&points=100")
            res = conn.getresponse()
            self.assertEqual(res.status, 200)
            self.assertEqual(json.loads(res.read())["range"], 300)
            conn.request("GET", "/")
            res = conn.getresponse()
            self.assertIn(b"<!DOCTYPE html>", res.read())
            conn.request("GET", "/api/log?id=../x")
            res = conn.getresponse()
            self.assertEqual(res.status, 400)
            res.read()
        finally:
            server.shutdown()
            server.server_close()


TAILSCALE_OK = {
    "BackendState": "Running",
    "CurrentTailnet": {"Name": "hkfe.github"},
    "Peer": {"nodekey:1": {"HostName": "h7-devbox", "DNSName": "h7-devbox.tail1234.ts.net.", "Online": False}},
}


class FakeTools:
    """A fake local tool runner for setup and doctor. `answers` maps the
    tool's name to (code, stdout, stderr), or None for not installed."""

    def __init__(self):
        self.answers = {
            "git": (0, "git version 2.47.0\n", ""),
            "ssh": (0, "", "OpenSSH_9.5p1\n"),
            "sops": (0, "sops 3.13.3 (latest)\n", ""),
            "sops -d": (0, "client_secret: s3cret-value\n", ""),
            "tailscale": (0, json.dumps(TAILSCALE_OK), ""),
            "ssh-keygen": (0, "# Host h7-devbox found: line 3\nh7-devbox ssh-ed25519 AAAA\n", ""),
        }
        self.calls = []

    def __call__(self, argv, keep_stdout=True, timeout=60):
        self.calls.append((list(argv), keep_stdout))
        name = Path(argv[0]).name
        if name == "sops" and argv[1] == "-d":
            name = "sops -d"
        answer = self.answers.get(name)
        if answer is None:
            return None
        code, stdout, stderr = answer
        return code, stdout if keep_stdout else "", stderr


class SetupCase(RepoCase):
    """A checkout with client.yaml, a fake set of local tools and an age
    key where sops looks on Windows."""

    def setUp(self):
        super().setUp()
        self.tools = FakeTools()
        self.platform = "win32"
        secrets = self.work.joinpath(*config.SECRETS_FILE)
        secrets.parent.mkdir(parents=True)
        secrets.write_text("sops: encrypted\n", encoding="utf-8")
        git(self.work, "add", "-A")
        git(self.work, "commit", "-q", "-m", "client secrets")
        git(self.work, "push", "-q", "origin", "HEAD:master")
        self.home = self.tmp / "home"
        self.env = {
            "APPDATA": str(self.home / "AppData" / "Roaming"),
            "LOCALAPPDATA": str(self.home / "AppData" / "Local"),
            "DEVBOX_TENANT_ID": "tenant",
            "DEVBOX_CLIENT_ID": "client",
            "DEVBOX_CLIENT_SECRET": "secret",
            "PATH": "",
        }
        self.key = self.home / "AppData" / "Roaming" / "sops" / "age" / "keys.txt"
        self.key.parent.mkdir(parents=True)
        self.key.write_text("# a test key file\n", encoding="utf-8")
        self.python = "C:\\Python312\\python.exe"
        self.python_version = (3, 12, 4)

    def deps(self, cwd=None):
        return Deps(
            env=self.env, home=self.home, repo_root=self.work, cwd=cwd or self.work, opener=self.azure,
            ssh=self.ssh, sops=self.sops, free_memory_gb=lambda: self.free_gb, clock=self.clock.time,
            sleep=self.clock.sleep, out=self.out, err=self.err, local_run=self.fake_local,
            tool=self.tools, platform=self.platform, python=self.python, python_version=self.python_version,
        )

    def config_file(self):
        return self.home / ".config" / "h7-devbox" / "config.json"

    def write_config(self, values):
        self.config_file().parent.mkdir(parents=True, exist_ok=True)
        self.config_file().write_text(json.dumps(values), encoding="utf-8")

    def lines(self):
        return self.err.getvalue()


class DoctorTest(SetupCase):
    def setUp(self):
        super().setUp()
        self.write_config(config.DEFAULTS)

    def test_all_checks_pass(self):
        self.assertEqual(self.run_cli("doctor"), 0)
        text = self.lines()
        self.assertNotIn("FAIL", text)
        for part in ("python 3.12.4", "git version 2.47.0", "OpenSSH_9.5p1", "sops 3.13.3",
                     "logged in to hkfe.github", "h7-devbox is visible", str(self.key),
                     "sops can decrypt", "h7-devbox is in known_hosts", "all checks passed"):
            self.assertIn(part, text)
        self.assertEqual(self.ssh.calls, [])
        self.assertEqual(self.azure.requests, [])

    def test_the_decrypted_secrets_are_never_kept_or_shown(self):
        self.run_cli("doctor")
        decrypts = [call for call in self.tools.calls if call[0][:2] == ["sops", "-d"]]
        self.assertEqual(len(decrypts), 1)
        self.assertFalse(decrypts[0][1])
        self.assertTrue(decrypts[0][0][2].endswith("client.yaml"))
        self.assertNotIn("s3cret", self.lines() + self.out.getvalue().decode())

    def test_doctor_changes_nothing(self):
        self.config_file().unlink()
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertFalse(self.config_file().exists())
        self.assertIn("run devbox setup", self.lines())
        self.assertFalse((self.home / "AppData" / "Local" / "Microsoft").exists())

    def test_an_old_python_fails(self):
        self.python_version = (3, 8, 10)
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("python 3.8.10 is too old", self.lines())
        self.assertIn("winget install Python", self.lines())

    def test_missing_git_and_ssh_say_how_to_install_them(self):
        self.tools.answers["git"] = None
        self.tools.answers["ssh"] = None
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("git is not installed", self.lines())
        self.assertIn("winget install Git.Git", self.lines())
        self.assertIn("OpenSSH Client", self.lines())
        self.assertIn("2 checks failed", self.lines())

    def test_an_old_sops_fails_and_skips_the_decrypt(self):
        self.tools.answers["sops"] = (0, "sops 3.11.0\n", "")
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("sops 3.11.0 is too old", self.lines())
        self.assertIn("winget upgrade SecretsOPerationS.SOPS", self.lines())
        self.assertIn("[skip]", self.lines())
        self.assertFalse([call for call in self.tools.calls if call[0][:2] == ["sops", "-d"]])

    def test_a_missing_sops_gives_the_install_command_for_each_os(self):
        self.tools.answers["sops"] = None
        for platform, fix in (("win32", "winget install SecretsOPerationS.SOPS"),
                              ("darwin", "brew install sops"),
                              ("linux", "github.com/getsops/sops/releases")):
            self.platform = platform
            self.err = io.StringIO()
            self.assertEqual(self.run_cli("doctor"), 1)
            self.assertIn("sops is not installed", self.lines())
            self.assertIn(fix, self.lines())

    def test_tailscale_not_installed(self):
        self.tools.answers["tailscale"] = None
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("tailscale is not installed", self.lines())
        self.assertIn("winget install Tailscale.Tailscale", self.lines())

    def test_tailscale_logged_out(self):
        self.tools.answers["tailscale"] = (1, json.dumps({"BackendState": "NeedsLogin"}), "")
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("Tailscale is not logged in", self.lines())
        self.assertIn("sign in", self.lines())

    def test_tailscale_on_another_tailnet(self):
        status = dict(TAILSCALE_OK, CurrentTailnet={"Name": "someone.else"})
        self.tools.answers["tailscale"] = (0, json.dumps(status), "")
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("tailscale switch hkfe.github", self.lines())

    def test_the_box_not_visible_means_the_policy_does_not_allow_you(self):
        status = dict(TAILSCALE_OK, Peer={"nodekey:2": {"HostName": "laptop", "DNSName": "laptop.x.ts.net."}})
        self.tools.answers["tailscale"] = (0, json.dumps(status), "")
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("h7-devbox is not visible", self.lines())
        self.assertIn("Tailscale login", self.lines())

    def test_the_box_matches_on_its_dns_name_and_shows_online(self):
        status = dict(TAILSCALE_OK, Peer={"n": {"HostName": "other", "DNSName": "h7-devbox.t.ts.net.", "Online": True}})
        self.tools.answers["tailscale"] = (0, json.dumps(status), "")
        self.assertEqual(self.run_cli("doctor"), 0)
        self.assertIn("h7-devbox is visible (online)", self.lines())

    def test_a_missing_age_key(self):
        self.key.unlink()
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("no age key at %s" % self.key, self.lines())
        self.assertIn("SOPS_AGE_KEY_FILE", self.lines())

    def test_sops_age_key_file_overrides_the_path(self):
        other = self.tmp / "elsewhere.txt"
        other.write_text("x\n", encoding="utf-8")
        self.key.unlink()
        self.env["SOPS_AGE_KEY_FILE"] = str(other)
        self.assertEqual(self.run_cli("doctor"), 0)
        self.assertIn(str(other), self.lines())

    def test_client_yaml_not_encrypted_to_your_key(self):
        self.tools.answers["sops -d"] = (128, "", "Failed to get the data key required to decrypt the SOPS file.\n")
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("not encrypted to your age key", self.lines())
        self.assertIn("age PUBLIC key", self.lines())

    def test_an_unknown_sops_failure_shows_its_first_line(self):
        self.tools.answers["sops -d"] = (1, "", "\nError: something odd\nmore\n")
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("sops -d failed (exit 1): Error: something odd", self.lines())

    def test_host_key_not_in_known_hosts(self):
        self.tools.answers["ssh-keygen"] = (1, "", "")
        self.assertEqual(self.run_cli("doctor"), 1)
        self.assertIn("not in known_hosts", self.lines())
        self.assertIn("devbox setup", self.lines())


class AgeKeyPathTest(unittest.TestCase):
    def test_sops_default_paths(self):
        home = Path("/home/u")
        self.assertEqual(setup_cmd.default_age_key_path("win32", {"APPDATA": "C:/Users/u/AppData/Roaming"}, home),
                         Path("C:/Users/u/AppData/Roaming/sops/age/keys.txt"))
        self.assertEqual(setup_cmd.default_age_key_path("darwin", {}, home),
                         home / "Library" / "Application Support" / "sops" / "age" / "keys.txt")
        self.assertEqual(setup_cmd.default_age_key_path("darwin", {"XDG_CONFIG_HOME": "/x"}, home),
                         Path("/x/sops/age/keys.txt"))
        self.assertEqual(setup_cmd.default_age_key_path("linux", {}, home), home / ".config" / "sops" / "age" / "keys.txt")
        self.assertEqual(setup_cmd.default_age_key_path("linux", {"XDG_CONFIG_HOME": "/x"}, home),
                         Path("/x/sops/age/keys.txt"))

    def test_sops_version_parsing(self):
        self.assertEqual(setup_cmd.version_tuple("sops 3.13.3 (latest)"), (3, 13, 3))
        self.assertEqual(setup_cmd.version_tuple("sops 3.9"), (3, 9, 0))
        self.assertIsNone(setup_cmd.version_tuple("sops"))


class SetupTest(SetupCase):
    def setUp(self):
        super().setUp()
        # FakeAzure answers for sub/rg/vm; the environment wins over the config.
        self.env.update({"DEVBOX_SUBSCRIPTION_ID": "sub", "DEVBOX_RESOURCE_GROUP": "rg", "DEVBOX_VM_NAME": "vm"})
        self.ssh.script = {"status": [(b"{}", 0)], "run": [(b"devbox: job j1\ncargo 1.90.0\n", 0)]}

    def test_setup_writes_the_config_with_the_defaults(self):
        self.assertEqual(self.run_cli("setup", "--no-box"), 0)
        self.assertEqual(json.loads(self.config_file().read_text(encoding="utf-8")), config.DEFAULTS)
        self.assertIn("wrote %s" % self.config_file(), self.lines())
        self.assertEqual(self.ssh.calls, [])
        self.assertEqual(self.azure.requests, [])

    def test_setup_keeps_different_values_without_force(self):
        self.write_config({"vm_name": "mine", "tenant_id": "t"})
        self.assertEqual(self.run_cli("setup", "--no-box"), 0)
        values = json.loads(self.config_file().read_text(encoding="utf-8"))
        self.assertEqual(values["vm_name"], "mine")
        self.assertEqual(values["resource_group"], "h7-devbox")
        self.assertEqual(values["tenant_id"], "t")
        self.assertIn("keeps your own vm_name", self.lines())

    def test_setup_force_resets_to_the_defaults_and_keeps_other_keys(self):
        self.write_config({"vm_name": "mine", "tenant_id": "t"})
        self.assertEqual(self.run_cli("setup", "--no-box", "--force"), 0)
        values = json.loads(self.config_file().read_text(encoding="utf-8"))
        self.assertEqual(values["vm_name"], "h7-devbox")
        self.assertEqual(values["tenant_id"], "t")

    def test_setup_leaves_a_broken_config_alone_without_force(self):
        self.config_file().parent.mkdir(parents=True)
        self.config_file().write_text("{not json", encoding="utf-8")
        self.assertEqual(self.run_cli("setup", "--no-box"), 1)
        self.assertEqual(self.config_file().read_text(encoding="utf-8"), "{not json")
        self.assertEqual(self.run_cli("setup", "--no-box", "--force"), 0)
        self.assertEqual(json.loads(self.config_file().read_text(encoding="utf-8")), config.DEFAULTS)

    def test_setup_is_safe_to_rerun(self):
        self.assertEqual(self.run_cli("setup", "--no-box"), 0)
        before = self.config_file().read_bytes()
        self.err = io.StringIO()
        self.assertEqual(self.run_cli("setup", "--no-box"), 0)
        self.assertEqual(self.config_file().read_bytes(), before)
        self.assertNotIn("wrote", self.lines())

    def test_setup_stops_on_a_failed_check_before_touching_the_box(self):
        self.key.unlink()
        self.assertEqual(self.run_cli("setup"), 1)
        self.assertIn("run devbox setup again", self.lines())
        self.assertEqual(self.ssh.calls, [])
        self.assertEqual(self.azure.requests, [])

    def test_setup_starts_the_box_accepts_the_host_key_and_runs_a_test_job(self):
        (self.work / "a.txt").write_bytes(b"uncommitted\n" * 5000)
        self.assertEqual(self.run_cli("setup"), 0)
        self.assertEqual(len(self.azure.calls("/start")), 1)
        probe = self.ssh.calls[0]
        self.assertEqual(probe["remote"][:2], ["devbox-job", "status"])
        self.assertIn("StrictHostKeyChecking=accept-new", probe["argv"])
        self.assertEqual(probe["argv"][-2], "builder@h7-devbox")
        job = [c for c in self.ssh.calls if c["remote"][1] == "run"][0]
        sep = job["remote"].index("--")
        self.assertEqual(job["remote"][sep + 1:], ["cargo", "--version"])
        self.assertNotIn("--patch", job["remote"])
        self.assertIn(b"cargo 1.90.0", self.out.getvalue())
        self.assertIn("setup done", self.lines())

    def test_setup_reports_a_failed_test_job(self):
        self.ssh.script["run"] = [(b"devbox: job j1\nno cargo\n", 127)]
        self.assertEqual(self.run_cli("setup"), 127)
        self.assertIn("test job failed (exit 127)", self.lines())

    def test_setup_explains_a_refused_host_key(self):
        self.ssh.script["status"] = [(b"", 255, b"@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\n")]
        self.assertEqual(self.run_cli("setup"), 125)
        self.assertIn("ssh-keygen -R", self.lines())

    def test_run_never_accepts_new_host_keys(self):
        self.azure.power = "running"
        self.write_config(config.DEFAULTS)
        self.run_cli("run", "--", "true")
        self.assertTrue(self.ssh.calls)
        for call in self.ssh.calls:
            self.assertNotIn("StrictHostKeyChecking=accept-new", call["argv"])


class ShimTest(SetupCase):
    def test_windows_shim_goes_to_windowsapps_and_runs_this_checkout(self):
        self.assertEqual(self.run_cli("setup", "--no-box", "--install-shim"), 0)
        shim = self.home / "AppData" / "Local" / "Microsoft" / "WindowsApps" / "devbox.cmd"
        text = shim.read_bytes().decode("utf-8")
        self.assertTrue(text.startswith("@echo off\r\n"))
        self.assertIn('"%s" "%s" %%*' % (self.python, self.work / "infra" / "devboxes" / "cli"), text)
        self.assertIn("not on PATH", self.lines())

    def test_shim_dir_override_and_rerun(self):
        target = self.tmp / "bin"
        self.env["PATH"] = str(target)
        self.assertEqual(self.run_cli("setup", "--no-box", "--shim-dir", str(target)), 0)
        self.assertIn("open a new terminal", self.lines())
        self.err = io.StringIO()
        self.assertEqual(self.run_cli("setup", "--no-box", "--shim-dir", str(target)), 0)
        self.assertIn("devbox.cmd is installed", self.lines())

    def test_a_different_shim_is_kept_without_force(self):
        target = self.tmp / "bin"
        target.mkdir()
        (target / "devbox.cmd").write_text("@echo off\r\nother\r\n", encoding="utf-8")
        self.assertEqual(self.run_cli("setup", "--no-box", "--shim-dir", str(target)), 1)
        self.assertIn("points somewhere else", self.lines())
        self.assertEqual(self.run_cli("setup", "--no-box", "--shim-dir", str(target), "--force"), 0)
        self.assertIn(str(self.work / "infra" / "devboxes" / "cli"), (target / "devbox.cmd").read_text(encoding="utf-8"))

    def test_posix_shim_is_an_executable_script_in_local_bin(self):
        self.platform = "linux"
        self.python = "/usr/bin/python3"
        self.key.unlink()
        linux_key = self.home / ".config" / "sops" / "age" / "keys.txt"
        linux_key.parent.mkdir(parents=True)
        linux_key.write_text("x\n", encoding="utf-8")
        self.assertEqual(self.run_cli("setup", "--no-box", "--install-shim"), 0)
        shim = self.home / ".local" / "bin" / "devbox"
        text = shim.read_text(encoding="utf-8")
        self.assertTrue(text.startswith("#!/bin/sh\n"))
        self.assertIn('exec "/usr/bin/python3" "%s" "$@"' % (self.work / "infra" / "devboxes" / "cli"), text)
        if sys.platform != "win32":
            self.assertTrue(os.stat(str(shim)).st_mode & 0o100)
        self.assertIn("export PATH=", self.lines())
        self.assertIn(str(self.home / ".local" / "bin"), self.lines())


REPO = Path(__file__).resolve().parents[4]
CI_YML = (REPO / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")

SAMPLE_WORKFLOW = """name: x
on: push
jobs:
  one:
    runs-on: ubuntu-latest
    defaults:
      run:
        shell: bash
    steps:
      - run: echo "single"
      - name: block
        run: |
          set -e
            indented
          last

      - name: quoted
        run: 'echo hi'
  two:
    steps:
      - uses: actions/checkout@v4
      - run: make
other: true
"""


class CiDriftTest(unittest.TestCase):
    def test_the_repos_ci_yml_matches_devbox_ci(self):
        # A ci.yml step changed, added or removed: update JOBS or SKIPPED in
        # infra/devboxes/cli/ci.py, so `devbox ci` runs what CI runs.
        self.assertEqual(ci.check_drift(CI_YML), [])

    def test_run_steps_reads_lines_and_blocks_and_skips_mappings(self):
        self.assertEqual(ci.run_steps(SAMPLE_WORKFLOW), {
            "one": ['echo "single"', "set -e\n  indented\nlast", "echo hi"],
            "two": ["make"],
        })

    def test_a_changed_step_is_drift(self):
        text = CI_YML.replace("- run: cargo fmt --all -- --check", "- run: cargo fmt --all -- --check --verbose")
        problems = ci.check_drift(text)
        self.assertTrue(any("rust-lint: step 'fmt'" in p for p in problems), problems)
        self.assertTrue(any("cargo fmt --all -- --check --verbose" in p for p in problems), problems)

    def test_a_new_step_is_drift(self):
        old = "        run: python -m unittest discover -s devtools/plugins/tests -v\n"
        self.assertIn(old, CI_YML)
        text = CI_YML.replace(old, old + "      - run: python -m newcheck\n", 1)
        self.assertEqual(ci.check_drift(text), ["ci.yml python step 'python -m newcheck' is neither run nor skipped by devbox ci"])

    def test_a_new_job_is_drift(self):
        text = CI_YML.replace("\n  index:\n", "\n  extra:\n    steps:\n      - run: make extra\n\n  index:\n", 1)
        self.assertEqual(ci.check_drift(text), ["ci.yml job 'extra' is unknown to devbox ci (add it to JOBS, or to NOT_RUN_JOBS)"])

    def test_what_makes_ci_build_the_installers_is_there(self):
        # A path that was renamed would silently stop them from being built.
        step = next(s for s in ci.run_steps(CI_YML)["desktop"] if s.startswith('if [ "$WANT" != true ]'))
        paths = [line.strip(" \\'\")") for line in step.split("HEAD^1 --", 1)[1].split("if [", 1)[0].splitlines()]
        paths = [path for path in paths if path]
        # start.rs finds the server beside the app: only an installed app has one.
        for path in ("packaging", "scripts", "src-tauri/src", "src-tauri/capabilities", "src/connection"):
            self.assertIn(f"clients/desktop/{path}", paths)
        for path in paths:
            self.assertTrue(list(REPO.glob(path)), path)

    def test_every_replaced_command_says_why(self):
        for job in ci.JOBS:
            for step in job.steps:
                if step.run is not None:
                    self.assertTrue(step.why, "%s: %s" % (job.name, step.name))


class CiPlanTest(unittest.TestCase):
    def setUp(self):
        self._dir = tempfile.TemporaryDirectory()
        self.work = Path(self._dir.name) / "work"
        self.work.mkdir()
        git(self.work, "init", "-q", "-b", "main")
        self.commit("base.txt", "master")
        git(self.work, "update-ref", "refs/remotes/origin/master", "HEAD")
        self.commit("staging.txt", "staging")
        git(self.work, "update-ref", "refs/remotes/origin/staging", "HEAD")
        self.changes = ci.load_changes(REPO)

    def tearDown(self):
        self._dir.cleanup()

    def commit(self, name, text):
        (self.work / name).write_text(text)
        git(self.work, "add", name)
        git(self.work, "commit", "-q", "-m", name)
        return git(self.work, "rev-parse", "HEAD")

    def test_the_nearest_upstream_is_the_base(self):
        staging = git(self.work, "rev-parse", "origin/staging")
        self.commit("feature.txt", "x")
        self.assertEqual(ci.pick_base(self.work), ("origin/staging", staging))
        # A branch of v2 compares with v2, not staging.
        v2 = self.commit("v2.txt", "v2")
        git(self.work, "update-ref", "refs/remotes/origin/v2", "HEAD")
        self.commit("on-v2.txt", "x")
        self.assertEqual(ci.pick_base(self.work), ("origin/v2", v2))
        master = git(self.work, "rev-parse", "origin/master")
        self.assertEqual(ci.pick_base(self.work, "origin/master"), ("origin/master", master))

    def test_a_base_with_no_shared_history_is_an_error(self):
        with self.assertRaises(DevboxError):
            ci.pick_base(self.work, "no-such-ref")

    def test_changed_files_cover_commits_edits_and_untracked_files(self):
        base = git(self.work, "rev-parse", "HEAD")
        self.commit("committed.txt", "x")
        (self.work / "base.txt").write_text("edited")
        (self.work / ".gitignore").write_text("ignored.txt\n")
        (self.work / "ignored.txt").write_text("x")
        (self.work / "new.txt").write_text("x")
        self.assertEqual(ci.changed_files(self.work, base), [".gitignore", "base.txt", "committed.txt", "new.txt"])

    def names(self, files, **kw):
        return [job.name for job in ci.plan(self.changes, files, **kw)[0]]

    def test_the_plan_follows_changes_py(self):
        self.assertEqual(self.names(["README.md"]), ["deps", "test-rules", "client-parity"])
        self.assertEqual(self.names(["infra/devboxes/cli/ci.py"]), ["deps", "test-rules", "client-parity", "python"])
        self.assertEqual(self.names(["server/threads/src/lib.rs"]),
                         ["deps", "test-rules", "client-parity", "rust-lint", "rust-test"])
        self.assertEqual(self.names(["clients/tui/src/app.tsx"]),
                         ["deps", "test-rules", "client-parity", "rust-lint", "rust-test", "tui"])
        self.assertEqual(self.names(["clients/desktop/src/main.tsx"]), ["deps", "test-rules", "client-parity", "desktop"])
        self.assertEqual(self.names([".github/workflows/ci.yml"]),
                         [n for n in ci.JOB_NAMES])
        self.assertEqual(self.names([], run_all=True), ci.JOB_NAMES)
        self.assertEqual(self.names(["README.md"], only=["luau", "deps"]), ["deps", "luau"])


class CiScriptTest(unittest.TestCase):
    def job(self):
        return ci.Job("demo", None, "demo", [
            ci.Step("set", 'echo "GREETING=hello there" >> "$GITHUB_ENV"'),
            ci.Step("it's quoted", 'test "$GREETING" = "hello there"\necho "in $(basename "$PWD")"', cwd="sub",
                    env={"WHO": "$RUNNER_OS"}),
            ci.Step("fail", "echo boom; exit 3"),
            ci.Step("skipped after a failure", "echo never"),
            ci.Step("always", 'echo "always $WHO_ELSE"', always=True),
            ci.Step("not when", "echo nope", always=True, when="false"),
        ], setup='echo "WHO_ELSE=setup" >> "$GITHUB_ENV"', env={"JOBVAR": "1"})

    def test_the_script_holds_each_step_and_the_files(self):
        script = ci.job_script(self.job(), files=["a b.txt", "c.txt"], full=False, rust=True)
        self.assertTrue(script.startswith("# devbox ci job: demo\n"))
        self.assertIn("a b.txt\nc.txt\nDEVBOX_CI_FILES", script)
        self.assertIn('export RUST="true"', script)
        self.assertIn('export JOBVAR="1"', script)
        self.assertNotIn("ln -s \"$CARGO_TARGET_DIR\" target", script)
        self.assertIn("ln -s \"$CARGO_TARGET_DIR\" target", ci.job_script(ci.BY_NAME["desktop"]))
        for job in ci.JOBS:
            script = ci.job_script(job)
            for step in job.steps:
                self.assertIn(shlex.quote(step.name), script)

    @unittest.skipIf(sys.platform == "win32" or shutil.which("bash") is None, "needs a POSIX bash")
    def test_the_script_runs_steps_like_ci(self):
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "sub").mkdir()
            result = subprocess.run(["bash", "-c", ci.job_script(self.job())], cwd=tmp,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        out = result.stdout.decode()
        self.assertEqual(result.returncode, 3, out)
        self.assertIn("in sub", out)
        self.assertIn("%s 3/6 3 fail" % ci.FAIL_MARK, out)
        self.assertIn("%s 4/6 skip skipped after a failure" % ci.STEP_MARK, out)
        self.assertNotIn("never", out)
        self.assertIn("always setup", out)
        self.assertIn("%s 6/6 skip not when" % ci.STEP_MARK, out)
        self.assertNotIn("nope", out)


class CiSsh:
    """A fake ssh for `devbox ci`: each run's job name comes from its
    script, and `answers` maps it to (output, exit code)."""

    def __init__(self, answers):
        self.answers = answers
        self.runs = []

    def __call__(self, argv, stdin, out, err):
        remote_argv = shlex.split(argv[-1])
        if remote_argv[1] == "status":
            return 0
        command = remote_argv[remote_argv.index("--") + 1:]
        assert command[:2] == ["bash", "-c"], command
        name = command[2].splitlines()[0].split(": ", 1)[1]
        self.runs.append((name, command[2], remote_argv))
        output, code = self.answers.get(name, (b"", 0))
        out(b"devbox: job id-" + name.encode() + b"\n" + output)
        return code


class CiRunTest(RepoCase):
    def setUp(self):
        super().setUp()
        self.azure.power = "running"
        scripts = self.work / ".github" / "scripts"
        scripts.mkdir(parents=True)
        shutil.copy(str(REPO / ".github" / "scripts" / "changes.py"), str(scripts / "changes.py"))
        git(self.work, "add", ".")
        git(self.work, "commit", "-q", "-m", "changes.py")
        git(self.work, "push", "-q", "origin", "HEAD:master")
        git(self.work, "fetch", "-q", "origin")
        (self.work / "tools").mkdir()
        (self.work / "tools" / "x.py").write_text("print(1)\n")

    def test_plan_only_does_not_touch_the_box(self):
        self.ssh = CiSsh({})
        self.assertEqual(self.run_cli("ci", "--plan", cwd=self.work), 0)
        self.assertEqual(self.ssh.runs, [])
        err = self.err.getvalue()
        self.assertIn("jobs: deps, test-rules, client-parity, python", err)
        self.assertIn("1 changed file(s) since origin/master", err)
        self.assertIn("build: release archives", err)

    def test_jobs_run_in_parallel_and_a_failure_fails_the_run(self):
        step = ci.STEP_MARK.encode()
        self.ssh = CiSsh({
            "deps": (step + b" 1/1 run Dependency rules\nok\n", 0),
            "python": (step + b" 5/6 run tools\nFAIL: test_x (test_y.Z)\nnoise\n"
                       + ci.FAIL_MARK.encode() + b" 5/6 1 tools\n", 1),
        })
        code = self.run_cli("ci", cwd=self.work)
        self.assertEqual(code, 1)
        self.assertEqual(sorted(name for name, _, _ in self.ssh.runs), ["client-parity", "deps", "python", "test-rules"])
        script = [s for name, s, _ in self.ssh.runs if name == "python"][0]
        self.assertIn("tools/x.py\nDEVBOX_CI_FILES", script)
        self.assertIn("python -m unittest discover -s infra/devboxes/cli/tests -v", script)
        # The uncommitted file travels in the patch.
        remote_argv = self.ssh.runs[0][2]
        self.assertIn(b"tools/x.py", base64.b64decode(remote_argv[remote_argv.index("--patch") + 1]))
        err = self.err.getvalue()
        self.assertIn("python     5/6 tools", err)
        self.assertIn("python     FAILED step tools (exit 1)", err)
        self.assertIn("  FAIL: test_x (test_y.Z)", err)
        table = self.out.getvalue().decode()
        self.assertRegex(table, r"deps\s+pass")
        self.assertRegex(table, r"python\s+FAIL\s+\S+\s+\S+\s+tools \(exit 1\)")
        self.assertIn("1 of 4 job(s) failed", table)

    def test_every_job_passing_exits_zero(self):
        self.ssh = CiSsh({})
        self.assertEqual(self.run_cli("ci", "--job", "luau", cwd=self.work), 0)
        self.assertEqual([name for name, _, _ in self.ssh.runs], ["luau"])
        self.assertIn("every job passed (1)", self.out.getvalue().decode())

    def test_a_timeout_shows_in_the_table(self):
        self.ssh = CiSsh({"deps": (b"devbox: job timed out\n", ci.TIMEOUT_EXIT)})
        self.assertEqual(self.run_cli("ci", "--job", "deps", cwd=self.work), 1)
        self.assertRegex(self.out.getvalue().decode(), r"deps\s+TIMEOUT")

    def test_an_unknown_job_is_a_usage_error(self):
        self.ssh = CiSsh({})
        self.assertEqual(self.run_cli("ci", "--job", "nope", cwd=self.work), 2)
        self.assertIn("unknown job nope", self.err.getvalue())
        self.assertEqual(self.ssh.runs, [])


if __name__ == "__main__":
    unittest.main()
