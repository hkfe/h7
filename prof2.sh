#!/usr/bin/env bash
set -u
command -v cargo-nextest >/dev/null || cargo install cargo-nextest --locked -q
cargo nextest run -p h7-server --features h7-server/testkit --locked --no-run 2>&1 | tail -1
for i in 1 2; do
  cargo nextest run -p h7-server --features h7-server/testkit --locked --retries 0 --no-capture -E 'binary(=long_chat)' > /tmp/lc.log 2>&1
  echo "### long_chat $i rc=$?"; grep H7PROF /tmp/lc.log | grep -v "µs\|ns)" | head -40
done
pids=(); for k in $(seq 1 16); do (while :; do :; done) & pids+=($!); done
f=0
for i in $(seq 1 60); do
  cargo nextest run -p h7-server --features h7-server/testkit --locked --retries 0 --no-capture --test-threads 4 -E 'binary(=plugins_v2_sessions)' > /tmp/ss.log 2>&1
  rc=$?
  if [ $rc != 0 ]; then f=$((f+1)); echo "### sessions $i rc=$rc"; grep -E "H7PROF sessions|panicked|ended s" /tmp/ss.log | head -30; fi
done
for p in "${pids[@]}"; do kill $p; done
echo "### sessions failures $f/60"
