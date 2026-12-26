"""`devbox-job`: what clients run on the box over ssh, as `builder`.

    devbox-job run --base <sha or ref> [--bundle-stdin] [--patch <base64>]
                   [--backend cargo|justrust] [--timeout <secs>] -- <command...>
    devbox-job attach <job_id>
    devbox-job status [--json]
    devbox-job clean <slot>

`clean` empties a slot's target dir: at once when the slot is idle, else
when its job ends; the slot takes no new job until then. `status` shows
each slot's state: busy, idle, clean-pending or cleaning.

`run` prints `devbox: job <id>`, then `devbox: queued, position <n>`
lines while waiting, then the command's output live, and exits with the
command's code: 124 on timeout, 125 for devbox errors. A job the box lost
(a Spot eviction, see server.py) exits 75 with `devbox: evicted` as the
last line, which tells the client to start the box again and re-submit.
"""

import argparse
import contextlib
import json
import secrets
import socket
import sys
import time

from .config import BACKENDS, Paths
from .jobs import EVICTED_LINE, EXIT_DEVBOX, EXIT_EVICTED, valid_job_id


def parse(argv):
    parser = argparse.ArgumentParser(prog="devbox-job")
    sub = parser.add_subparsers(dest="cmd", required=True)
    run = sub.add_parser("run", help="run a command in a build slot")
    run.add_argument("--base", required=True, help="git sha or ref to build on")
    run.add_argument("--bundle-stdin", action="store_true", help="read a git bundle from stdin")
    run.add_argument("--patch", help="base64 of a patch to apply on top")
    run.add_argument("--backend", choices=BACKENDS)
    run.add_argument("--timeout", type=int, help="seconds before the job is killed")
    attach = sub.add_parser("attach", help="replay and follow a job's output")
    attach.add_argument("job_id")
    status = sub.add_parser("status", help="slots, queue, free memory, idle time")
    status.add_argument("--json", action="store_true")
    clean = sub.add_parser("clean", help="empty a slot's target dir once its job ends")
    clean.add_argument("slot", type=int)

    command = []
    if argv and argv[0] == "run":
        if "--" in argv:
            i = argv.index("--")
            argv, command = argv[:i], argv[i + 1:]
    args = parser.parse_args(argv)
    args.command = command
    if args.cmd == "run" and not command:
        run.error("give the command after --")
    return args


class DevboxError(Exception):
    pass


class Evicted(Exception):
    """The scheduler refused the job: Azure is evicting the VM."""


def _say(out, text):
    out.write(f"devbox: {text}\n".encode())
    out.flush()


def _connect(paths):
    family = getattr(socket, "AF_UNIX", None)
    if family is None:
        raise DevboxError("Unix sockets are not available on this system")
    sock = socket.socket(family, socket.SOCK_STREAM)
    try:
        sock.connect(str(paths.socket))
    except OSError as e:
        sock.close()
        raise DevboxError(f"cannot reach the scheduler at {paths.socket}: {e}") from None
    return sock


def _request(paths, request):
    """Sends one request; yields the reply's event lines."""
    sock = _connect(paths)
    with sock, sock.makefile("rwb") as f:
        f.write((json.dumps(request) + "\n").encode())
        f.flush()
        for line in f:
            yield json.loads(line)


def _read_status(path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        raise
    except (OSError, ValueError):
        return {}  # mid-write; read again next round


def follow(paths, job_id, out, sleep=time.sleep, poll=0.2):
    """Prints the job's log from the start until the job ends; returns
    its exit code."""
    if not valid_job_id(job_id):
        raise DevboxError(f"bad job id {job_id!r}")
    job_dir = paths.job_dir(job_id)
    status_path = job_dir / "status.json"
    log = job_dir / "log"
    if not status_path.exists():
        raise DevboxError(f"no job {job_id}")
    offset = 0
    while True:
        status = _read_status(status_path)
        try:
            with open(log, "rb") as f:
                f.seek(offset)
                chunk = f.read()
        except FileNotFoundError:
            chunk = b""
        if chunk:
            out.write(chunk)
            out.flush()
            offset += len(chunk)
        if status.get("state") == "done":
            code = status.get("exit_code")
            if status.get("evicted") and code == EXIT_EVICTED:
                out.write(f"{EVICTED_LINE}\n".encode())
                out.flush()
            return code if isinstance(code, int) else EXIT_DEVBOX
        sleep(poll)


def cmd_run(args, paths, stdin, out, poll):
    request = {
        "op": "run",
        "base": args.base,
        "argv": args.command,
        "backend": args.backend,
        "timeout": args.timeout,
        "patch": args.patch,
    }
    bundle = None
    if args.bundle_stdin:
        paths.incoming.mkdir(parents=True, exist_ok=True)
        bundle = paths.incoming / f"{secrets.token_hex(8)}.bundle"
        bundle.write_bytes(stdin.read())
        request["bundle_path"] = str(bundle)
    job_id = None
    try:
        with contextlib.closing(_request(paths, request)) as stream:
            job_id = _read_run_events(stream, out)
    finally:
        if bundle is not None and bundle.exists() and job_id is None:
            bundle.unlink()
    if job_id is None:
        raise DevboxError("the scheduler hung up before taking the job")
    return follow(paths, job_id, out, poll=poll)


def _read_run_events(stream, out):
    """Prints the job id and queue positions; returns the job id once
    the job has started."""
    job_id = None
    for event in stream:
        kind = event.get("event")
        if kind == "job":
            job_id = event["id"]
            _say(out, f"job {job_id}")
        elif kind == "queued":
            _say(out, f"queued, position {event['position']}")
        elif kind in ("started", "done"):
            break
        elif kind == "evicted":
            raise Evicted(event.get("message", "Azure is evicting the VM"))
        elif kind == "error":
            raise DevboxError(event.get("message", "the scheduler refused the job"))
    return job_id


def cmd_status(args, paths, out):
    with contextlib.closing(_request(paths, {"op": "status"})) as stream:
        status = next(stream, None)
    if status is None or status.get("event") == "error":
        raise DevboxError("the scheduler gave no status")
    if args.json:
        out.write((json.dumps(status) + "\n").encode())
        out.flush()
        return 0
    slots = status["slots"]
    busy = [s for s in slots if s["job"]]
    cleaning = [s for s in slots if s.get("state") == "cleaning"]
    head = f"slots: {len(busy)}/{len(slots)} busy"
    if cleaning:
        head += f", {len(cleaning)} cleaning"
    lines = [head]
    for s in slots:
        if s.get("state") == "cleaning":
            size = s.get("freeing_bytes")
            gb = f", {size / 2**30:.1f} GB" if isinstance(size, int) else ""
            lines.append(f"  slot {s['slot']}: cleaning ({s.get('clean_reason')}{gb})")
        elif s.get("state") == "clean-pending":
            lines.append(f"  slot {s['slot']}: {s['job']} (clean pending: {s.get('clean_reason')})")
        elif s["job"]:
            lines.append(f"  slot {s['slot']}: {s['job']}")
    lines.append(f"queue: {len(status['queue'])} waiting")
    lines += [f"  {i + 1}. {job}" for i, job in enumerate(status["queue"])]
    lines.append(f"free memory: {status['free_mem_gb']} GB (floor {status['mem_floor_gb']} GB)")
    disk = f"free disk: {status['free_disk_gb']} GB"
    if status.get("disk_floor_gb") is not None:
        disk += f" (cleanup under {status['disk_floor_gb']} GB, up to {status.get('disk_target_gb')} GB)"
    lines.append(disk)
    last = status.get("last_cleanup")
    if last:
        lines.append(f"last cleanup: {last['reason']}, freed {last['freed_gb']} GB: {', '.join(last['removed'])}")
    idle = status["idle_seconds"]
    lines.append("idle: no, busy" if idle is None else f"idle: {idle} s")
    evicting = status.get("evicting")
    if evicting:
        lines.append(
            f"evicting: Azure is taking this Spot VM back (not before {evicting.get('not_before')}); "
            "no new jobs start"
        )
    out.write(("\n".join(lines) + "\n").encode())
    out.flush()
    return 0


def cmd_clean(args, paths, out):
    with contextlib.closing(_request(paths, {"op": "clean", "slot": args.slot})) as stream:
        reply = next(stream, None)
    if reply is None:
        raise DevboxError("the scheduler gave no answer")
    if reply.get("event") == "error":
        raise DevboxError(reply.get("message", "the scheduler refused"))
    state = reply.get("state")
    what = {
        "clean-pending": "its target dir goes when its job ends; it takes no new job before that",
        "cleaning": "its target dir is being moved aside",
    }.get(state, "done")
    _say(out, f"slot {args.slot}: {state}: {what}")
    return 0


def main(argv=None, stdin=None, stdout=None, env=None, poll=0.2):
    argv = sys.argv[1:] if argv is None else list(argv)
    stdin = sys.stdin.buffer if stdin is None else stdin
    out = sys.stdout.buffer if stdout is None else stdout
    try:
        args = parse(argv)
    except SystemExit as e:
        # argparse exits 2 on usage errors; devbox errors are 125, so a
        # client never mistakes one for the command's own exit code.
        return 0 if e.code in (0, None) else EXIT_DEVBOX
    paths = Paths.from_env(env)
    try:
        if args.cmd == "run":
            return cmd_run(args, paths, stdin, out, poll)
        if args.cmd == "attach":
            return follow(paths, args.job_id, out, poll=poll)
        if args.cmd == "clean":
            return cmd_clean(args, paths, out)
        return cmd_status(args, paths, out)
    except Evicted as e:
        out.write(f"{EVICTED_LINE}: {e}\n".encode())
        out.flush()
        return EXIT_EVICTED
    except DevboxError as e:
        _say(out, f"error: {e}")
        return EXIT_DEVBOX
    except (OSError, ValueError) as e:
        _say(out, f"error: {e}")
        return EXIT_DEVBOX


if __name__ == "__main__":
    sys.exit(main())
