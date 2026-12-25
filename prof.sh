#!/usr/bin/env bash
set -u
echo "nproc=$(nproc)"
command -v cargo-nextest >/dev/null || cargo install cargo-nextest --locked -q
cargo nextest run -p h7-server --features h7-server/testkit --locked --no-run 2>&1 | tail -2
run() { # label pre filter
  local label=$1 pre=$2 filter=$3
  start=$(date +%s%N)
  $pre cargo nextest run -p h7-server --features h7-server/testkit --locked --retries 0 --no-capture --no-fail-fast -E "$filter" > /tmp/prof.log 2>&1
  rc=$?
  echo "### $label rc=$rc ms=$(( ($(date +%s%N)-start)/1000000 ))"
  grep -E "H7PROF|panicked|took longer|FAIL" /tmp/prof.log | grep -vE "H7PROF (attach (transition|snapshot|state_lock|keep_queue|reload) [0-9.]+(µs|ns)|threads)" | sort | uniq -c | sort -rn | head -40
}
loadon() { pids=(); for k in $(seq 1 $(( $(nproc) / 2 ))); do (while :; do :; done) & pids+=($!); done; }
loadoff() { for p in "${pids[@]}"; do kill $p 2>/dev/null; done; }
LC='binary(=long_chat)'
for i in 1 2 3; do run "long_chat plain $i" "" "$LC"; done
loadon; for i in 1 2 3; do run "long_chat load $i" "" "$LC"; done; loadoff
for i in 1 2; do run "long_chat taskset1 $i" "taskset -c 0" "$LC"; done
SV='binary(=plugins_v2_services) & test(/a_v2_plugin_uses_sessions|a_repo_folder/)'
for i in 1 2 3; do run "services plain $i" "" "$SV"; done
loadon; for i in 1 2 3 4 5 6; do run "services load+taskset2 $i" "taskset -c 0,1" "$SV"; done; loadoff
for i in 1 2 3 4; do run "services taskset1 $i" "taskset -c 0" "$SV"; done
PW='binary(=plugins_v2_power) | binary(=plugins) | binary(=plugins_v2_sessions)'
loadon; for i in 1 2 3; do run "power+plugins+sessions load+taskset2 $i" "taskset -c 0,1" "$PW"; done; loadoff
