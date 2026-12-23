"""Talking to `devbox-job` on the box over ssh (Tailscale), and streaming a
child process's output without a shell and without a console window.

ssh exits with 255 when the connection fails or drops. If that happens
after the box printed `devbox: job <id>`, the job keeps running there, so
devbox reattaches with `devbox-job attach <id>` (up to 3 times) and skips
the output it already showed."""

import base64
import shlex
import subprocess
import sys
import threading

# On Windows, keep children (git, ssh, sops, builds) from opening a console.
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)

SSH_DROPPED = 255
REATTACH_TRIES = 3
SSH_OPTIONS = ["-o", "BatchMode=yes", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4"]
PROBE_OPTIONS = ["-o", "ConnectTimeout=10"]
JOB_PREFIX = b"devbox: job "
HEADER_PREFIX = b"devbox: "


def _pump(source, sink):
    try:
        while True:
            chunk = source.read1(65536) if hasattr(source, "read1") else source.read(65536)
            if not chunk:
                break
            sink(chunk)
    finally:
        source.close()


def start_streaming(argv, out, stdin=None, env=None, new_group=False):
    """Start `argv` with stdout and stderr merged into `out(bytes)`. Returns
    the Popen and the reader thread. `stdin` bytes are written in a thread."""
    kwargs = {}
    if new_group and sys.platform != "win32":
        kwargs["start_new_session"] = True
    proc = subprocess.Popen(
        argv,
        stdin=subprocess.PIPE if stdin is not None else subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        env=env,
        creationflags=NO_WINDOW,
        **kwargs
    )
    if stdin is not None:
        def feed():
            try:
                proc.stdin.write(stdin)
            except OSError:
                pass
            finally:
                try:
                    proc.stdin.close()
                except OSError:
                    pass

        threading.Thread(target=feed, daemon=True).start()
    reader = threading.Thread(target=_pump, args=(proc.stdout, out), daemon=True)
    reader.start()
    return proc, reader


def run_ssh(argv, stdin, out):
    """The real ssh runner: `out(bytes)` gets stdout and stderr live."""
    try:
        proc, reader = start_streaming(argv, out, stdin=stdin)
    except FileNotFoundError:
        out(b"devbox: ssh is not installed\n")
        return SSH_DROPPED
    code = proc.wait()
    reader.join()
    return code


class Tracker:
    """Watches a `devbox-job run` stream: finds the job id in the leading
    `devbox: ` lines and counts the job's own output bytes after them."""

    def __init__(self):
        self.job_id = None
        self.body_bytes = 0
        self._in_header = True
        self._partial = b""

    def feed(self, chunk):
        if not self._in_header:
            self.body_bytes += len(chunk)
            return
        data = self._partial + chunk
        self._partial = b""
        while data:
            newline = data.find(b"\n")
            if newline < 0:
                if HEADER_PREFIX.startswith(data[: len(HEADER_PREFIX)]) and len(data) < 512:
                    self._partial = data
                    return
                break
            line = data[: newline + 1]
            if not line.startswith(HEADER_PREFIX):
                break
            if line.startswith(JOB_PREFIX) and self.job_id is None:
                self.job_id = line[len(JOB_PREFIX):].strip().decode("utf-8", "replace")
            data = data[newline + 1:]
        if data:
            self._in_header = False
            self.body_bytes += len(data)


class Skipper:
    """Passes a replayed log through, dropping the first `skip` bytes."""

    def __init__(self, skip, out):
        self.skip = skip
        self.out = out
        self.forwarded = 0

    def __call__(self, chunk):
        if self.skip:
            drop = min(self.skip, len(chunk))
            self.skip -= drop
            chunk = chunk[drop:]
        if chunk:
            self.forwarded += len(chunk)
            self.out(chunk)


class Remote:
    def __init__(self, host, deps):
        self.target = host if "@" in host else "builder@" + host
        self.deps = deps

    def write(self, chunk):
        self.deps.out.write(chunk)
        self.deps.out.flush()

    def _ssh(self, remote_argv, out, stdin=None, options=()):
        argv = ["ssh", *SSH_OPTIONS, *options, self.target, shlex.join(remote_argv)]
        return self.deps.ssh(argv, stdin, out)

    def reachable(self):
        """True when the box answers `devbox-job status` over Tailscale."""
        return self._ssh(["devbox-job", "status", "--json"], lambda chunk: None, options=PROBE_OPTIONS) == 0

    def status(self):
        return self._ssh(["devbox-job", "status"], self.write)

    def attach(self, job_id, out=None):
        return self._ssh(["devbox-job", "attach", job_id], out or self.write)

    def run_job(self, shipment, command, backend=None, timeout=None):
        remote_argv = ["devbox-job", "run", "--base", shipment.base]
        if shipment.bundle is not None:
            remote_argv.append("--bundle-stdin")
        if shipment.patch:
            remote_argv += ["--patch", base64.b64encode(shipment.patch).decode("ascii")]
        if backend:
            remote_argv += ["--backend", backend]
        if timeout:
            remote_argv += ["--timeout", str(timeout)]
        remote_argv += ["--", *command]
        tracker = Tracker()

        def out(chunk):
            tracker.feed(chunk)
            self.write(chunk)

        code = self._ssh(remote_argv, out, stdin=shipment.bundle)
        if code != SSH_DROPPED or tracker.job_id is None:
            return code
        shown = tracker.body_bytes
        for attempt in range(1, REATTACH_TRIES + 1):
            self.deps.err.write("devbox: connection lost, reattaching to job %s (try %d of %d)\n"
                                % (tracker.job_id, attempt, REATTACH_TRIES))
            self.deps.err.flush()
            skipper = Skipper(shown, self.write)
            code = self.attach(tracker.job_id, skipper)
            shown += skipper.forwarded
            if code != SSH_DROPPED:
                return code
        self.deps.err.write("devbox: gave up reattaching; the job may still be running: "
                            "devbox logs %s\n" % tracker.job_id)
        return code
