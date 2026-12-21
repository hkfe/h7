#!/usr/bin/env python3
"""Smoke test of the shipped `h7 web`: the gateway under Bun, as released.

build.yml runs it after the build: `web-smoke.py dist/h7[.exe]` (any command
that acts as `h7` will do, e.g. `node run-gateway.mjs` to try it locally). It starts
`h7 web --port N` with an empty H7_HOME, reads the link it prints, and checks
that GET / serves the app (200), that a WebSocket upgrade with a wrong token
is refused (401), and that one with the real token is accepted (101). The
upgrade asks for ?start=0, so no h7-server is started. Then it kills the
gateway by its PID. Standard library only.
"""

import base64
import os
import re
import socket
import subprocess
import sys
import tempfile
import threading

TIMEOUT = 30


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def request(port, head):
    """Sends a raw HTTP request; returns the status code of the reply."""
    with socket.create_connection(("127.0.0.1", port), timeout=10) as s:
        s.sendall(head.encode())
        data = b""
        while b"\r\n" not in data:
            chunk = s.recv(4096)
            if not chunk:
                break
            data += chunk
    line = data.split(b"\r\n", 1)[0].decode(errors="replace")
    match = re.match(r"HTTP/1\.[01] (\d{3})", line)
    if not match:
        raise AssertionError(f"no HTTP status line in reply: {line!r}")
    return int(match.group(1))


def upgrade(port, token):
    key = base64.b64encode(os.urandom(16)).decode()
    host = f"127.0.0.1:{port}"
    return request(
        port,
        f"GET /ws?start=0 HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\n"
        "Upgrade: websocket\r\nConnection: Upgrade\r\n"
        f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
        f"Sec-WebSocket-Protocol: h7.v1, h7.token.{token}\r\n\r\n",
    )


def main():
    command = sys.argv[1:]
    if not command:
        print("usage: web-smoke.py <h7 command...>")
        return 2
    if os.path.isfile(command[0]):
        command[0] = os.path.abspath(command[0])
    port = free_port()
    home = tempfile.mkdtemp(prefix="h7-web-smoke-")
    env = dict(os.environ, H7_HOME=home)
    env.pop("H7_WEB", None)
    proc = subprocess.Popen(
        [*command, "web", "--port", str(port)],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        env=env,
        text=True,
    )
    lines = []
    found = threading.Event()
    url = {}

    def read():
        for line in proc.stdout:
            lines.append(line.rstrip())
            m = re.search(r"H7 web: (http://127\.0\.0\.1:(\d+)/#token=(\S+))", line)
            if m and not found.is_set():
                url.update(link=m.group(1), port=int(m.group(2)), token=m.group(3))
                found.set()

    threading.Thread(target=read, daemon=True).start()
    try:
        if not found.wait(TIMEOUT):
            raise AssertionError("h7 web printed no link")
        print(f"h7 web listens on port {url['port']} (pid {proc.pid})")
        if url["port"] != port:
            raise AssertionError(f"asked for port {port}, got {url['port']}")
        host = f"127.0.0.1:{port}"
        status = request(port, f"GET / HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
        if status != 200:
            raise AssertionError(f"GET / answered {status}, expected 200 (is web/app/ shipped?)")
        print("GET / -> 200")
        status = upgrade(port, "wrong" + url["token"])
        if status != 401:
            raise AssertionError(f"an upgrade with a wrong token answered {status}, expected 401")
        print("upgrade with a wrong token -> 401")
        status = upgrade(port, url["token"])
        if status != 101:
            raise AssertionError(f"an upgrade with the real token answered {status}, expected 101")
        print("upgrade with the real token -> 101")
    except AssertionError as error:
        print(f"::error::h7 web smoke test: {error}")
        print("h7 web said:\n  " + "\n  ".join(lines))
        return 1
    finally:
        proc.kill()
        try:
            proc.wait(10)
        except subprocess.TimeoutExpired:
            pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
