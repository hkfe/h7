"""The `devbox` command line. `main(argv, deps)` takes its outside world
(environment, Azure opener, ssh, sops, memory, clock) from `deps`, so tests
can replace it."""

import argparse
import os
import subprocess
import sys
import time
from pathlib import Path

if __package__ in (None, ""):
    # Run as a folder (`python tools/devbox`): run the package's own copy
    # of this module, so the relative imports below work.
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    from devbox.__main__ import main as _package_main

    sys.exit(_package_main())

from . import DEVBOX_ERROR, DevboxError, azure, ci, config, local, remote, ship  # noqa: E402
from . import setup as setup_cmd  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
UP_TIMEOUT = 300
POLL_INTERVAL = 5
# The VM is a Spot VM (infra/devbox/terraform, "Spot VM"). With no capacity
# for it, starting fails; devbox retries with backoff for this long.
CAPACITY_WAIT = 15 * 60
CAPACITY_DELAYS = (30, 60, 120)
# A start Azure accepted can still fail for capacity a little later; that
# shows in the instance view. Not read sooner than this after the start, so
# an older failure is not taken for this one.
START_GRACE = 30
# A job lost to an eviction is re-submitted at most this many times in a row.
REQUEUE_TRIES = 3
# How long to wait for an evicted VM to finish deallocating before starting it.
EVICT_STOP_WAIT = 300
STOPPED = ("deallocated", "stopped")


def run_sops(argv):
    result = subprocess.run(
        argv,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        creationflags=remote.NO_WINDOW,
    )
    return result.returncode, result.stdout


class Deps:
    def __init__(self, env=None, home=None, repo_root=None, cwd=None, opener=None, ssh=None, sops=None,
                 free_memory_gb=None, clock=None, sleep=None, out=None, err=None, local_run=None,
                 up_timeout=UP_TIMEOUT, poll_interval=POLL_INTERVAL, tool=None, platform=None,
                 python=None, python_version=None):
        self.env = os.environ if env is None else env
        self.home = Path.home() if home is None else home
        self.repo_root = REPO_ROOT if repo_root is None else repo_root
        self.cwd = Path.cwd() if cwd is None else cwd
        self.opener = opener
        self.ssh = ssh or remote.run_ssh
        self.sops = sops or run_sops
        self.free_memory_gb = free_memory_gb or local.free_memory_gb
        self.clock = clock or time.monotonic
        self.sleep = sleep or time.sleep
        self.out = out or sys.stdout.buffer
        self.err = err or sys.stderr
        self.local_run = local_run or local.run_local
        self.up_timeout = up_timeout
        self.poll_interval = poll_interval
        # For setup and doctor: local tools, the OS, and this Python.
        self.tool = tool or setup_cmd.run_tool
        self.platform = platform or sys.platform
        self.python = python or sys.executable
        self.python_version = python_version or tuple(sys.version_info[:3])


def say(deps, message):
    deps.err.write("devbox: %s\n" % message)
    deps.err.flush()


class Capacity:
    """Waits between starts while Azure has no capacity for the VM, with
    backoff, until CAPACITY_WAIT has passed."""

    def __init__(self, deps):
        self.deps = deps
        self.deadline = deps.clock() + CAPACITY_WAIT
        self.tries = 0

    def wait(self, code):
        delay = CAPACITY_DELAYS[min(self.tries, len(CAPACITY_DELAYS) - 1)]
        self.tries += 1
        left = self.deadline - self.deps.clock()
        if left < delay:
            raise DevboxError(
                "Azure has no capacity for the Spot VM in its region right now (%s), still after %d minutes "
                "of retrying. Try again later, push and let CI build, or use --fallback-local."
                % (code, CAPACITY_WAIT // 60)
            )
        say(self.deps, "Azure has no capacity for the Spot VM right now (%s); trying again in %d s "
                       "(giving up in %d min)" % (code, delay, max(left // 60, 1)))
        self.deps.sleep(delay)


def start_vm(client, deps, capacity):
    """Starts the VM, retrying while Azure has no capacity for it. Returns
    when Azure accepted the start."""
    while True:
        try:
            client.start()
            return
        except azure.AzureError as error:
            if not azure.no_capacity(error.code):
                raise
            capacity.wait(error.code)


def bring_up(cfg, deps, accept_new=False):
    """Start the VM if it is not running, then wait until it answers over
    Tailscale. Raises DevboxError after `deps.up_timeout` seconds, or when
    Azure has had no capacity for the VM for CAPACITY_WAIT seconds. With
    `accept_new`, ssh adds the box's host key to known_hosts if it has none
    for it yet (a changed key is still refused)."""
    box = remote.Remote(cfg.get("tailscale_host"), deps, accept_new=accept_new)
    client = azure.Azure(cfg, deps.opener, clock=deps.clock)
    state = client.power_state()
    started = None
    capacity = Capacity(deps)
    if state != "running":
        say(deps, "VM is %s; starting it" % state)
        start_vm(client, deps, capacity)
        started = deps.clock()
    deadline = deps.clock() + deps.up_timeout
    while True:
        if box.reachable():
            say(deps, "up")
            return box
        if started is not None and deps.clock() - started >= START_GRACE:
            power, failure = client.state()
            if failure and azure.no_capacity(failure[0]) and power in STOPPED:
                capacity.wait(failure[0])
                start_vm(client, deps, capacity)
                started = deps.clock()
                deadline = started + deps.up_timeout
                continue
        if deps.clock() >= deadline:
            raise DevboxError(
                "the VM did not answer over Tailscale within %d seconds (Azure power state: %s). "
                "Check `tailscale status` and that this device may reach the devbox."
                % (deps.up_timeout, client.power_state())
            )
        deps.sleep(deps.poll_interval)


def vm_up(client):
    """False only when Azure says the VM is stopped or on its way there.
    An Azure error counts as up, so it never triggers a re-submit."""
    try:
        return client.power_state() not in STOPPED + ("deallocating", "stopping")
    except DevboxError:
        return True


def wait_until_stopped(client, deps):
    """After an eviction notice, waits (up to EVICT_STOP_WAIT) until Azure
    has deallocated the VM, so the next start is not refused. If Azure
    cancelled the eviction, the VM stays up and the job goes to it again."""
    deadline = deps.clock() + EVICT_STOP_WAIT
    while deps.clock() < deadline:
        try:
            if client.power_state() in STOPPED:
                return
        except DevboxError:
            pass
        deps.sleep(deps.poll_interval)


def run_requeued(cfg, box, shipment, command, args, deps):
    """Runs the job. When the box loses it (a Spot eviction, or the VM
    stopped under it), starts the box again and re-submits, up to
    REQUEUE_TRIES times in a row."""
    client = azure.Azure(cfg, deps.opener, clock=deps.clock)
    tries = 0
    while True:
        code, outcome, job_id = box.run_job_outcome(
            shipment, command, backend=args.backend, timeout=args.timeout, still_up=lambda: vm_up(client))
        if outcome == "done" or (outcome == "lost" and vm_up(client)):
            return code
        job = "job %s" % job_id if job_id else "the job"
        if outcome == "evicted":
            why = "Azure is evicting the Spot VM, which stopped %s" % job
        else:
            why = "the VM stopped under %s (a Spot eviction or the uptime cap)" % job
        if tries == REQUEUE_TRIES:
            say(deps, "%s; it was re-submitted %d times already, giving up. Try again later, or push and "
                      "let CI build" % (why, REQUEUE_TRIES))
            return DEVBOX_ERROR
        tries += 1
        say(deps, "%s; re-queueing it: starting the box again and re-submitting (try %d of %d)"
                  % (why, tries, REQUEUE_TRIES))
        wait_until_stopped(client, deps)
        box = bring_up(cfg, deps)


def cmd_up(args, deps):
    bring_up(config.load(deps), deps)
    return 0


def cmd_status(args, deps):
    cfg = config.load(deps)
    state = azure.Azure(cfg, deps.opener, clock=deps.clock).power_state()
    say(deps, "VM %s is %s" % (cfg.get("vm_name"), state))
    if state != "running":
        return 0
    return remote.Remote(cfg.get("tailscale_host"), deps).status()


def cmd_down(args, deps):
    cfg = config.load(deps)
    azure.Azure(cfg, deps.opener, clock=deps.clock).deallocate()
    say(deps, "deallocating VM %s" % cfg.get("vm_name"))
    return 0


def cmd_logs(args, deps):
    cfg = config.load(deps)
    return remote.Remote(cfg.get("tailscale_host"), deps).attach(args.job_id)


def cmd_dashboard(args, deps):
    from . import dashboard
    return dashboard.serve(deps, args.port)


def cmd_run(args, deps):
    command = list(args.command)
    if command and command[0] == "--":
        command = command[1:]
    if not command:
        say(deps, "run needs a command: devbox run -- <command...>")
        return 2
    shipment = ship.prepare(deps.cwd)
    # Fail on a patch too big for the command line before waking the VM.
    remote.job_argv(shipment, command, backend=args.backend, timeout=args.timeout)
    try:
        cfg = config.load(deps)
        box = remote.Remote(cfg.get("tailscale_host"), deps)
        if not box.reachable():
            box = bring_up(cfg, deps)
    except DevboxError as error:
        if args.fallback_local:
            say(deps, "%s; running locally instead (one slot, %s jobs)" % (error, local.CARGO_JOBS))
            return deps.local_run(command, deps)
        say(deps, str(error))
        say(deps, "use --fallback-local for one small local slot, or push and let CI build")
        return DEVBOX_ERROR
    return run_requeued(cfg, box, shipment, command, args, deps)


def cmd_ci(args, deps):
    return ci.cmd_ci(args, deps, bring_up, config, remote)


def cmd_setup(args, deps):
    return setup_cmd.cmd_setup(args, deps, bring_up)


def cmd_doctor(args, deps):
    return setup_cmd.cmd_doctor(args, deps)


def parser():
    top = argparse.ArgumentParser(prog="devbox", description="Run builds and tests on the H7 devbox.")
    sub = top.add_subparsers(dest="verb", required=True)
    sub.add_parser("up", help="start the VM and wait for it on Tailscale").set_defaults(func=cmd_up)
    sub.add_parser("status", help="VM power state and the box's slots and queue").set_defaults(func=cmd_status)
    sub.add_parser("down", help="deallocate the VM").set_defaults(func=cmd_down)
    logs = sub.add_parser("logs", help="print a job's log and follow it")
    logs.add_argument("job_id")
    logs.set_defaults(func=cmd_logs)
    dash = sub.add_parser("dashboard", help="a live web page about the box, jobs and GitHub runs")
    dash.add_argument("--port", type=int, default=7878)
    dash.set_defaults(func=cmd_dashboard)
    run = sub.add_parser("run", help="run a command on the box: devbox run -- <command...>")
    run.add_argument("--fallback-local", action="store_true",
                     help="run in one small local slot if the devbox cannot be used")
    run.add_argument("--backend", choices=("cargo", "justrust"))
    run.add_argument("--timeout", type=int, help="kill the job after this many seconds")
    run.add_argument("command", nargs=argparse.REMAINDER)
    run.set_defaults(func=cmd_run)
    ci.add_parser(sub, cmd_ci)
    setup_cmd.add_parsers(sub, cmd_setup, cmd_doctor)
    return top


def main(argv=None, deps=None):
    deps = deps or Deps()
    try:
        args = parser().parse_args(argv)
    except SystemExit as exit_:
        return exit_.code if isinstance(exit_.code, int) else 2
    try:
        return args.func(args, deps)
    except DevboxError as error:
        say(deps, str(error))
        return DEVBOX_ERROR
    except KeyboardInterrupt:
        return 130


if __name__ == "__main__":
    sys.exit(main())
