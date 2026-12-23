"""The `devbox` client CLI, tools/devbox/: config and credentials, the Azure
REST calls, shipping code as a git bundle plus a patch, streaming and
reattaching over ssh, and the local fallback.

No network, no Azure, no ssh, no sops: Azure is a stub `urllib` opener and
ssh and sops are fake runners. git is real, on temporary repositories."""

import base64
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
import unittest
import urllib.error
import urllib.parse
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

from devbox import DevboxError, azure, ci, config, dashboard, local, remote, ship  # noqa: E402
from devbox.__main__ import Deps, main  # noqa: E402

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

    def open(self, req, timeout=None):
        url = urllib.parse.urlsplit(req.full_url)
        body = req.data.decode() if req.data else ""
        self.requests.append((req.get_method(), url.netloc, url.path, body, dict(req.header_items())))
        if url.netloc == "login.microsoftonline.com":
            return Response(200, {"access_token": "tok", "expires_in": 3600})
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
        self.assertEqual(Path(argv[2]), self.tmp / "repo-root" / "infra" / "devbox" / "secrets" / "client.yaml")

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

    def collector(self, gh=None):
        cfg = config.load(self.deps())
        runs = [{"databaseId": 2, "event": "workflow_run"},
                {"databaseId": 1, "status": "completed", "conclusion": "success", "event": "push"}]
        return dashboard.Collector(cfg, self.deps(), gh=gh or (lambda argv, cwd: json.dumps(runs).encode()),
                                   wall=lambda: 1766521005)

    def test_parse_jobs_reads_status_lines_and_skips_garbage(self):
        jobs = dashboard.parse_jobs(self.JOBS.decode())
        self.assertEqual([j["id"] for j in jobs], ["20261223-201500-aaaa1111", "20261223-200000-bbbb2222"])
        self.assertEqual(jobs[0]["command"], "cargo test")
        self.assertEqual(jobs[0]["started"], 1798056900)  # 2026-12-23 20:15:00 UTC
        self.assertEqual(jobs[1]["exit_code"], 0)
        self.assertEqual(jobs[1]["updated"], 1766520100)

    def test_a_deallocated_box_is_not_reached_over_ssh(self):
        c = self.collector()
        c.poll(0)
        state = c.snapshot()
        self.assertEqual(state["vm"]["power"], "deallocated")
        self.assertIsNone(state["box"])
        self.assertEqual([r["databaseId"] for r in state["runs"]], [1])  # bot-started runs hidden
        self.assertEqual(self.ssh.calls, [])

    @staticmethod
    def stats(status, cpu="cpu  100 0 100 800 0 0 0 0 0 0", code=0):
        text = status if isinstance(status, str) else json.dumps(status)
        return ("%s\n@@devbox-stats %d\n%s\n0.52 0.48 0.40 3/1234 5678\n32\nMemTotal:       131072000 kB\n"
                % (text, code, cpu)).encode()

    def test_a_running_box_reports_status_cpu_and_jobs_in_two_ssh_calls(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(self.stats(self.STATUS), 0), (self.JOBS, 0)]}
        c = self.collector()
        c.poll(0)
        state = c.snapshot()
        self.assertEqual(state["box"]["free_mem_gb"], 100.0)
        self.assertEqual(len(state["jobs"]), 2)
        self.assertEqual(state["cpu"], {"percent": None, "load1": 0.52, "load5": 0.48, "load15": 0.40, "cores": 32})
        self.assertEqual(state["mem_total_gb"], 125.0)
        self.assertEqual(state["history"], [{"t": 1766521005, "cpu": None, "mem_used_gb": 25.0,
                                             "busy_slots": 1, "queue": 0, "disk_free_gb": 90.0}])
        self.assertEqual([call["remote"][:2] for call in self.ssh.calls], [["sh", "-c"], ["sh", "-c"]])
        self.assertIn("devbox-job status --json", self.ssh.calls[0]["remote"][2])
        self.assertIn("/proc/stat", self.ssh.calls[0]["remote"][2])
        # Polled again within BOX_EVERY: no new ssh calls.
        c.poll(1)
        self.assertEqual(len(self.ssh.calls), 2)

    def test_cpu_percent_comes_from_the_delta_between_two_polls(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(self.stats(self.STATUS, "cpu  100 0 100 800 0 0 0 0 0 0"), 0), (self.JOBS, 0),
                                  (self.stats(self.STATUS, "cpu  400 0 200 1100 100 0 0 0 0 0"), 0), (self.JOBS, 0)]}
        c = self.collector()
        c.poll(0)
        c.poll(dashboard.BOX_EVERY)
        state = c.snapshot()
        # 800 more ticks, 300 idle + 100 iowait of them: 50% busy.
        self.assertEqual(state["cpu"]["percent"], 50.0)
        self.assertEqual([p["cpu"] for p in state["history"]], [None, 50.0])

    def test_cpu_percent_maths(self):
        self.assertIsNone(dashboard.cpu_percent(None, (1000, 800)))
        self.assertEqual(dashboard.cpu_percent((1000, 800), (2000, 1550)), 25.0)
        self.assertEqual(dashboard.cpu_percent((1000, 800), (2000, 800)), 100.0)
        # The counters went back (the box rebooted between polls): no value.
        self.assertIsNone(dashboard.cpu_percent((5000, 4000), (1000, 900)))
        self.assertIsNone(dashboard.cpu_percent((1000, 800), (1000, 800)))
        self.assertIsNone(dashboard.cpu_percent((1000, 800), (None, None)))

    def test_parse_stats_reads_every_part(self):
        status, code, stats = dashboard.parse_stats(self.stats({"slots": []}, code=3).decode())
        self.assertEqual(json.loads(status), {"slots": []})
        self.assertEqual(code, 3)
        self.assertEqual(stats, {"cpu_total": 1000, "cpu_idle": 800, "load1": 0.52, "load5": 0.48,
                                 "load15": 0.40, "cores": 32, "mem_total_gb": 125.0})
        _, _, partial = dashboard.parse_stats("{}\n@@devbox-stats 0\ncpu  oops\n")
        self.assertIsNone(partial["cpu_total"])
        self.assertIsNone(partial["cores"])
        with self.assertRaises(ValueError):
            dashboard.parse_stats('{"slots": []}')

    def test_a_failed_status_still_reports_cpu(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(self.stats("", code=1), 0), (self.JOBS, 0)]}
        c = self.collector()
        c.poll(0)
        state = c.snapshot()
        self.assertIsNone(state["box"])
        self.assertIn("devbox-job status failed (exit 1)", state["box_error"])
        self.assertEqual(state["cpu"]["cores"], 32)
        self.assertIsNone(state["history"][0]["mem_used_gb"])

    def test_history_keeps_the_last_half_hour(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(self.stats(self.STATUS), 0)]}
        c = self.collector()
        for n in range(dashboard.HISTORY_POINTS + 15):
            c.poll(n * dashboard.BOX_EVERY)
        history = c.snapshot()["history"]
        self.assertEqual(len(history), dashboard.HISTORY_POINTS)
        self.assertEqual(dashboard.HISTORY_POINTS * dashboard.BOX_EVERY, 30 * 60)

    def test_a_stopped_box_forgets_the_last_cpu_reading(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(self.stats(self.STATUS), 0), (self.JOBS, 0)]}
        c = self.collector()
        c.poll(0)
        self.azure.power = "deallocated"
        c.poll(dashboard.SLOW_EVERY)
        self.assertIsNone(c.snapshot()["cpu"])
        self.assertIsNone(c._cpu_ticks)

    def test_errors_are_reported_not_raised(self):
        self.azure.power = "running"
        self.ssh.script = {"-c": [(b"", 255, b"connection refused\n"), (b"", 255)]}

        def broken_gh(argv, cwd):
            raise DevboxError("gh is not installed, so GitHub runs are hidden")

        c = self.collector(gh=broken_gh)
        c.poll(0)
        state = c.snapshot()
        self.assertIn("connection refused", state["box_error"])
        self.assertIn("ssh", state["jobs_error"])
        self.assertIn("gh is not installed", state["runs_error"])

    def test_log_rejects_bad_job_ids_and_tails_good_ones(self):
        c = self.collector()
        with self.assertRaises(DevboxError):
            c.log("../etc/passwd")
        self.ssh.script = {"-c": [(b"hello log", 0)]}
        self.assertEqual(c.log("j1"), "hello log")
        self.assertEqual(self.ssh.calls[-1]["remote"], ["tail", "-c", "24000", "/srv/devbox/jobs/j1/log"])


REPO = Path(__file__).resolve().parent.parent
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
        # tools/devbox/ci.py, so `devbox ci` runs what CI runs.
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
        old = "      - run: python -m unittest discover -s tools -v\n"
        self.assertIn(old, CI_YML)
        text = CI_YML.replace(old, old + "      - run: python -m newcheck\n", 1)
        self.assertEqual(ci.check_drift(text), ["ci.yml python step 'python -m newcheck' is neither run nor skipped by devbox ci"])

    def test_a_new_job_is_drift(self):
        text = CI_YML.replace("\n  luau:\n", "\n  lint:\n    steps:\n      - run: make lint\n\n  luau:\n", 1)
        self.assertEqual(ci.check_drift(text), ["ci.yml job 'lint' is unknown to devbox ci (add it to JOBS, or to NOT_RUN_JOBS)"])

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
        self.assertEqual(self.names(["README.md"]), ["deps"])
        self.assertEqual(self.names(["tools/devbox/ci.py"]), ["deps", "python"])
        self.assertEqual(self.names(["server/h7-core/src/lib.rs"]),
                         ["deps", "rust-lint", "rust-test", "e2e", "qa", "snap"])
        self.assertEqual(self.names(["clients/tui/src/app.tsx"]), ["deps", "tui", "e2e", "snap"])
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
        self.assertIn("ln -s \"$CARGO_TARGET_DIR\" target", ci.job_script(ci.BY_NAME["e2e"]))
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
        self.assertIn("jobs: deps, python", err)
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
        self.assertEqual(sorted(name for name, _, _ in self.ssh.runs), ["deps", "python"])
        script = [s for name, s, _ in self.ssh.runs if name == "python"][0]
        self.assertIn("tools/x.py\nDEVBOX_CI_FILES", script)
        self.assertIn("python -m unittest discover -s tools -v", script)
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
        self.assertIn("1 of 2 job(s) failed", table)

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
