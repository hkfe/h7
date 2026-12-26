"""Talking to `devbox-job` on the box over ssh (Tailscale), and streaming a
child process's output without a shell and without a console window.

ssh exits with 255 when the connection fails or drops, and says why on
its stderr. If that happens after the box printed `devbox: job <id>`, the
job keeps running there, so devbox reattaches with `devbox-job attach <id>`
(up to 3 times) and skips the output it already showed. `devbox-job`
writes everything to stdout, so ssh's stderr is kept apart: it never
counts as job output, and a command that itself exits 255 (with no ssh
complaint) is not mistaken for a dropped connection.

A job the box lost to a Spot eviction ends with exit code 75 and
`devbox: evicted` as its last line (infra/devbox/scheduler); `run_job_outcome`
reports that as "evicted", and a connection that stays lost as "lost", so
`devbox run` can start the box again and re-submit."""

import base64
import codecs
import shlex
import subprocess
import sys
import threading

from . import DevboxError

# On Windows, keep children (git, ssh, sops, builds) from opening a console.
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)

SSH_DROPPED = 255
EXIT_EVICTED = 75
EVICTED_LINE = b"devbox: evicted"
REATTACH_TRIES = 3
SSH_OPTIONS = ["-o", "BatchMode=yes", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4"]
PROBE_OPTIONS = ["-o", "ConnectTimeout=10"]
# Trust the box's host key the first time (devbox setup); a changed key
# still fails.
ACCEPT_NEW = ["-o", "StrictHostKeyChecking=accept-new"]
JOB_PREFIX = b"devbox: job "
HEADER_PREFIX = b"devbox: "

# The patch travels as one argument of the remote command. Windows caps a
# whole command line at 32767 characters and Linux caps one argument (the
# `bash -c` string on the box) at 128 KiB, so stay well under both.
MAX_REMOTE_COMMAND = 30000

# What ssh prints (lowercased) when the connection fails or drops.
SSH_LOST = (
    "closed by remote host", "connection closed", "connection reset", "broken pipe",
    "not responding", "timed out", "network is unreachable", "no route to host",
    "connection refused", "could not resolve hostname", "client_loop:", "packet_write_wait",
    "ssh: connect to host", "lost connection",
)
# What ssh prints when it reached the box but may not log in. Waiting will
# not fix these.
SSH_REFUSED = (
    "host key verification failed", "remote host identification has changed",
    "permission denied", "no matching host key", "too many authentication failures",
)


def _pump(source, sink):
    try:
        while True:
            chunk = source.read1(65536) if hasattr(source, "read1") else source.read(65536)
            if not chunk:
                break
            sink(chunk)
    finally:
        source.close()


def start_streaming(argv, out, stdin=None, env=None, new_group=False, err=None):
    """Start `argv` with its stdout going to `out(bytes)`, and its stderr to
    `err(bytes)`, or merged into `out` when `err` is None. Returns the Popen
    and a list of reader threads. `stdin` bytes are written in a thread."""
    kwargs = {}
    if new_group and sys.platform != "win32":
        kwargs["start_new_session"] = True
    proc = subprocess.Popen(
        argv,
        stdin=subprocess.PIPE if stdin is not None else subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT if err is None else subprocess.PIPE,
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
    readers = [threading.Thread(target=_pump, args=(proc.stdout, out), daemon=True)]
    if err is not None:
        readers.append(threading.Thread(target=_pump, args=(proc.stderr, err), daemon=True))
    for reader in readers:
        reader.start()
    return proc, readers


def join(readers):
    for reader in readers:
        reader.join()


def run_ssh(argv, stdin, out, err):
    """The real ssh runner: `out(bytes)` gets stdout live and `err(bytes)`
    gets ssh's stderr live."""
    try:
        proc, readers = start_streaming(argv, out, stdin=stdin, err=err)
    except FileNotFoundError:
        raise DevboxError("ssh is not installed (or not on PATH)")
    except OSError as error:
        raise DevboxError("cannot run ssh: %s" % error)
    code = proc.wait()
    join(readers)
    return code


def connection_lost(code, stderr):
    """True when ssh's exit code and stderr say the connection failed."""
    text = stderr.lower()
    return code == SSH_DROPPED and any(marker in text for marker in SSH_LOST)


def job_argv(shipment, command, backend=None, timeout=None):
    """The `devbox-job run` argv. Raises DevboxError when it would not fit
    on a command line, which only a big patch can cause."""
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
    size = len(shlex.join(remote_argv))
    if size > MAX_REMOTE_COMMAND:
        raise DevboxError(
            "the uncommitted changes are too big to send as a patch (%d KB of patch, %d characters "
            "of command; the limit is %d). Commit them (they then go in the git bundle) and run again."
            % ((len(shipment.patch) + 1023) // 1024, size, MAX_REMOTE_COMMAND)
        )
    return remote_argv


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


class Tail:
    """Keeps the last bytes of a stream, to read its last line."""

    def __init__(self, keep=1024):
        self.keep = keep
        self.data = b""

    def feed(self, chunk):
        self.data = (self.data + chunk)[-self.keep:]

    def last_line(self):
        return self.data.rstrip(b"\r\n").rsplit(b"\n", 1)[-1]


def evicted(code, tail):
    """True when `devbox-job` said the box lost the job (exit 75 and the
    eviction line last), not when the command itself exited 75."""
    return code == EXIT_EVICTED and tail.last_line().startswith(EVICTED_LINE)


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
    def __init__(self, host, deps, accept_new=False):
        self.target = host if "@" in host else "builder@" + host
        self.deps = deps
        self.accept_new = accept_new

    def write(self, chunk):
        self.deps.out.write(chunk)
        self.deps.out.flush()

    def _ssh(self, remote_argv, out, stdin=None, options=(), show_errors=True):
        """Runs `remote_argv` on the box. Returns ssh's exit code and its
        stderr text, which is also shown live unless `show_errors` is off."""
        argv = ["ssh", *SSH_OPTIONS, *options, self.target, shlex.join(remote_argv)]
        decoder = codecs.getincrementaldecoder("utf-8")("replace")
        seen = []

        def err(chunk):
            text = decoder.decode(chunk)
            seen.append(text)
            if show_errors and text:
                self.deps.err.write(text)
                self.deps.err.flush()

        code = self.deps.ssh(argv, stdin, out, err)
        return code, "".join(seen)

    def reachable(self):
        """True when the box answers `devbox-job status` over Tailscale.
        Raises DevboxError when ssh reaches the box but may not log in
        (host key or auth trouble), since waiting will not fix that."""
        options = PROBE_OPTIONS + (ACCEPT_NEW if self.accept_new else [])
        code, stderr = self._ssh(["devbox-job", "status", "--json"], lambda chunk: None,
                                 options=options, show_errors=False)
        if code == SSH_DROPPED and any(marker in stderr.lower() for marker in SSH_REFUSED):
            detail = " ".join(line.strip() for line in stderr.splitlines() if line.strip())
            raise DevboxError(
                "ssh to %s was refused: %s. Fix the host key (after a box rebuild: "
                "ssh-keygen -R <host>, then ssh %s once) or your ssh login, then retry."
                % (self.target, detail[:300], self.target)
            )
        return code == 0

    def status(self):
        return self._ssh(["devbox-job", "status"], self.write)[0]

    def attach(self, job_id, out=None):
        return self._attach(job_id, out)[0]

    def _attach(self, job_id, out=None):
        return self._ssh(["devbox-job", "attach", job_id], out or self.write)

    def run_job(self, shipment, command, backend=None, timeout=None):
        return self.run_job_outcome(shipment, command, backend, timeout)[0]

    def run_job_outcome(self, shipment, command, backend=None, timeout=None, still_up=None):
        """Runs the job, reattaching after a dropped connection. Returns
        (exit code, outcome, job id): outcome is "done", "evicted" (the box
        lost the job to a Spot eviction) or "lost" (the connection stayed
        lost). `still_up()`, when given, is asked before each reattach; once
        it says the VM is gone, reattaching stops."""
        remote_argv = job_argv(shipment, command, backend, timeout)
        tracker = Tracker()
        tail = Tail()

        def out(chunk):
            tracker.feed(chunk)
            tail.feed(chunk)
            self.write(chunk)

        def result(code, stderr):
            if evicted(code, tail):
                return code, "evicted", tracker.job_id
            if connection_lost(code, stderr):
                return code, "lost", tracker.job_id
            return code, "done", tracker.job_id

        code, stderr = self._ssh(remote_argv, out, stdin=shipment.bundle)
        if tracker.job_id is None or not connection_lost(code, stderr):
            return result(code, stderr)
        shown = tracker.body_bytes
        for attempt in range(1, REATTACH_TRIES + 1):
            if still_up is not None and not still_up():
                return result(code, stderr)
            self.deps.err.write("devbox: connection lost, reattaching to job %s (try %d of %d)\n"
                                % (tracker.job_id, attempt, REATTACH_TRIES))
            self.deps.err.flush()
            skipper = Skipper(shown, self.write)

            def replay(chunk):
                skipper(chunk)
                tail.feed(chunk)

            code, stderr = self._attach(tracker.job_id, replay)
            shown += skipper.forwarded
            if not connection_lost(code, stderr):
                return result(code, stderr)
        if still_up is None or still_up():
            self.deps.err.write("devbox: gave up reattaching; the job may still be running: "
                                "devbox logs %s\n" % tracker.job_id)
        return result(code, stderr)
