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
    # Run as a folder (`python infra/devboxes/cli`, or tools/devbox's
    # forwarder): run the package's own copy of this module, so the relative
    # imports below work.
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    from cli.__main__ import main as _package_main

    sys.exit(_package_main())

from . import DEVBOX_ERROR, DevboxError, azure, ci, config, hold, local, remote, ship  # noqa: E402
from . import setup as setup_cmd  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[3]
UP_TIMEOUT = 300
POLL_INTERVAL = 5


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
                 python=None, python_version=None, wall=None):
        self.env = os.environ if env is None else env
        self.home = Path.home() if home is None else home
        self.repo_root = REPO_ROOT if repo_root is None else repo_root
        self.cwd = Path.cwd() if cwd is None else cwd
        self.opener = opener
        self.ssh = ssh or remote.run_ssh
        self.sops = sops or run_sops
        self.free_memory_gb = free_memory_gb or local.free_memory_gb
        self.clock = clock or time.monotonic
        # Wall-clock time, for the hold's end (a VM tag the box reads).
        self.wall = wall or time.time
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


def bring_up(cfg, deps, accept_new=False):
    """Start the VM if it is not running, then wait until it answers over
    Tailscale. Raises DevboxError after `deps.up_timeout` seconds. With
    `accept_new`, ssh adds the box's host key to known_hosts if it has none
    for it yet (a changed key is still refused)."""
    box = remote.Remote(cfg.get("tailscale_host"), deps, accept_new=accept_new)
    client = azure.Azure(cfg, deps.opener, clock=deps.clock)
    state = client.power_state()
    if state != "running":
        say(deps, "VM is %s; starting it" % state)
        client.start()
    deadline = deps.clock() + deps.up_timeout
    while True:
        if box.reachable():
            say(deps, "up")
            return box
        if deps.clock() >= deadline:
            raise DevboxError(
                "the VM did not answer over Tailscale within %d seconds (Azure power state: %s). "
                "Check `tailscale status` and that this device may reach the devbox."
                % (deps.up_timeout, client.power_state())
            )
        deps.sleep(deps.poll_interval)


HOLD_FORBIDDEN = (
    "; the start/stop service principal may not use the VM's tags yet. An admin applies the "
    "devbox Terraform (approve the devbox-deploy run, infra/devboxes/ADMIN.md \"The hold\")"
)


def _hold_error(error):
    message = str(error)
    if "(HTTP 403)" in message:
        message += HOLD_FORBIDDEN
    return DevboxError(message)


def read_hold(client, deps):
    """The hold's state now, as hold.read gives it, and the raw tag value."""
    try:
        value = client.tags().get(hold.TAG)
    except DevboxError as error:
        raise _hold_error(error)
    return hold.read(value, deps.wall()), value


def set_hold(client, deps, seconds):
    value = hold.tag_value(seconds, deps.wall())
    try:
        client.set_tag(hold.TAG, value)
    except DevboxError as error:
        raise _hold_error(error)
    say(deps, "hold: " + hold.describe(hold.read(value, deps.wall()), deps.wall()))
    say(deps, "the VM costs about 2 EUR an hour while up: `devbox down` when you are done")


def cmd_up(args, deps):
    cfg = config.load(deps)
    client = azure.Azure(cfg, deps.opener, clock=deps.clock)
    if args.hold is not None:
        # Before starting, so the box sees the hold from its first check.
        set_hold(client, deps, hold.parse_duration(args.hold))
    else:
        try:
            state, _ = read_hold(client, deps)
        except DevboxError:
            state = ("none", None)
        if hold.active(state):
            say(deps, "hold: %s; `devbox release` clears it" % hold.describe(state, deps.wall()))
    bring_up(cfg, deps)
    return 0


def cmd_hold(args, deps):
    seconds = hold.parse_duration(args.duration)
    cfg = config.load(deps)
    client = azure.Azure(cfg, deps.opener, clock=deps.clock)
    set_hold(client, deps, seconds)
    power = client.power_state()
    if power != "running":
        say(deps, "VM %s is %s; `devbox up` starts it, and the hold applies while it runs"
            % (cfg.get("vm_name"), power))
    return 0


def release_hold(client, deps):
    """Removes the hold tag. True if there was one."""
    _, value = read_hold(client, deps)
    if value is None:
        return False
    try:
        client.delete_tag(hold.TAG, value)
    except DevboxError as error:
        raise _hold_error(error)
    return True


def cmd_release(args, deps):
    client = azure.Azure(config.load(deps), deps.opener, clock=deps.clock)
    if release_hold(client, deps):
        say(deps, "released the hold: the box stops after 5 minutes idle, counted from the box's next check")
    else:
        say(deps, "there is no hold to release")
    return 0


def cmd_status(args, deps):
    cfg = config.load(deps)
    client = azure.Azure(cfg, deps.opener, clock=deps.clock)
    state = client.power_state()
    say(deps, "VM %s is %s" % (cfg.get("vm_name"), state))
    try:
        held, _ = read_hold(client, deps)
        say(deps, "hold: " + hold.describe(held, deps.wall()))
    except DevboxError as error:
        say(deps, "hold: cannot read it: %s" % error)
    if state != "running":
        return 0
    return remote.Remote(cfg.get("tailscale_host"), deps).status()


def cmd_down(args, deps):
    cfg = config.load(deps)
    client = azure.Azure(cfg, deps.opener, clock=deps.clock)
    client.deallocate()
    say(deps, "deallocating VM %s" % cfg.get("vm_name"))
    # A hold left behind would keep the box up the next time it starts.
    try:
        if release_hold(client, deps):
            say(deps, "cleared the hold")
    except DevboxError as error:
        if HOLD_FORBIDDEN in str(error):
            # Before the tag permission is applied, devbox cannot have set a hold.
            return 0
        say(deps, "could not clear the hold (%s); run `devbox release` before the box starts again" % error)
        return DEVBOX_ERROR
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
    return box.run_job(shipment, command, backend=args.backend, timeout=args.timeout)


def cmd_ci(args, deps):
    return ci.cmd_ci(args, deps, bring_up, config, remote)


def cmd_setup(args, deps):
    return setup_cmd.cmd_setup(args, deps, bring_up)


def cmd_doctor(args, deps):
    return setup_cmd.cmd_doctor(args, deps)


def parser():
    top = argparse.ArgumentParser(prog="devbox", description="Run builds and tests on the H7 devbox.")
    sub = top.add_subparsers(dest="verb", required=True)
    up = sub.add_parser("up", help="start the VM and wait for it on Tailscale")
    up.add_argument("--hold", metavar="DURATION",
                    help="keep the box up past its idle stop: 30m, 2h, 1h30m, 3d, or forever "
                         "(until `devbox release` or `devbox down`)")
    up.set_defaults(func=cmd_up)
    hold_cmd = sub.add_parser("hold", help="keep the box up past its idle stop for DURATION, or forever")
    hold_cmd.add_argument("duration", help="30m, 2h, 1h30m, 3d, or forever; replaces any hold set before")
    hold_cmd.set_defaults(func=cmd_hold)
    sub.add_parser("release", help="clear the hold: the box stops after 5 minutes idle again").set_defaults(
        func=cmd_release)
    sub.add_parser("status", help="VM power state, the hold, and the box's slots and queue").set_defaults(
        func=cmd_status)
    sub.add_parser("down", help="deallocate the VM now and clear the hold").set_defaults(func=cmd_down)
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
