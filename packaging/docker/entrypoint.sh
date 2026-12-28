#!/bin/sh
# The image's entry point (under tini): runs h7-server with the image's
# arguments (CMD: serve on the home's socket and on ws:0.0.0.0:7457), and on `docker stop`
# (SIGTERM) or Ctrl+C stops it the way h7 does, with `h7 stop`, so it
# drains what plugins have not written yet and records a clean shutdown.
# A signal it cannot pass on that way falls back to SIGTERM.
set -u
h7-server "$@" &
pid=$!
stop() {
    h7 stop >/dev/null 2>&1 || kill -TERM "$pid" 2>/dev/null
}
trap stop TERM INT
# wait returns early when a trapped signal arrives: wait again for the end.
wait "$pid"
status=$?
while kill -0 "$pid" 2>/dev/null; do
    wait "$pid"
    status=$?
done
exit "$status"
