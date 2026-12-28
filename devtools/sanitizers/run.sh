#!/usr/bin/env bash
# Run crates' lib and integration tests under AddressSanitizer (+LeakSanitizer)
# or ThreadSanitizer. x86_64 Linux only (the nightly-deep workflow's
# ubuntu runner, or a Linux machine); see README.md.
#
#   devtools/sanitizers/run.sh <asan|tsan> <crate> [<crate>...]
#
# Env knobs:
#   SAN_LOG_DIR      where per-crate logs go (default target-<kind>/logs)
#   SAN_REPEAT       run each crate's tests this many times (default 1)
#   SAN_EXTRA_RUSTFLAGS  appended to RUSTFLAGS (e.g. "--cfg h7_loom")
#   SAN_TARGET_SUFFIX    appended to the target dir name (e.g. "-loom"), so
#                        builds with different cfgs keep separate caches
#   SAN_TEST_ARGS    passed after `--` to every test binary
#   SAN_SYMBOLIZER   llvm-symbolizer path (default: found in the nightly
#                    sysroot's llvm-tools, PATH or /usr)
#   SAN_TOOLCHAIN    the nightly toolchain (default nightly; the workflow
#                    pins a dated one, e.g. nightly-2026-12-01)
set -euo pipefail

usage() {
  echo "usage: $0 <asan|tsan> <crate> [<crate>...]" >&2
  exit 2
}

[ "$#" -ge 2 ] || usage
kind="$1"
shift

case "$kind" in
  asan) san=address ;;
  tsan) san=thread ;;
  *) usage ;;
esac

if [ "$(uname -s)" != Linux ] || [ "$(uname -m)" != x86_64 ]; then
  echo "run.sh: sanitizer runs need x86_64 Linux" >&2
  exit 2
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"
here="$root/devtools/sanitizers"
triple=x86_64-unknown-linux-gnu
tc="${SAN_TOOLCHAIN:-nightly}"

if ! rustup +"$tc" component list --installed 2>/dev/null | grep -q '^rust-src'; then
  echo "run.sh: $tc has no rust-src; run: rustup component add rust-src --toolchain $tc" >&2
  exit 2
fi

# Reports need a symbolizer for readable stacks, and suppressions match
# function names, so they only work on symbolized stacks.
if [ -z "${SAN_SYMBOLIZER:-}" ]; then
  sysroot="$(rustc +"$tc" --print sysroot)"
  for c in "$sysroot/lib/rustlib/$triple/bin/llvm-symbolizer" "$(command -v llvm-symbolizer || true)" \
    /usr/bin/llvm-symbolizer-* /usr/lib/llvm-*/bin/llvm-symbolizer; do
    if [ -n "$c" ] && [ -x "$c" ]; then
      SAN_SYMBOLIZER="$c"
      break
    fi
  done
fi
if [ -n "${SAN_SYMBOLIZER:-}" ]; then
  echo "run.sh: symbolizer $SAN_SYMBOLIZER"
  sym=" external_symbolizer_path=$SAN_SYMBOLIZER"
else
  echo "run.sh: warning: no llvm-symbolizer found (rustup component add llvm-tools --toolchain $tc);" \
    "stacks stay raw addresses and suppressions cannot match" >&2
  sym=""
fi

export CARGO_TARGET_DIR="$root/target-$kind${SAN_TARGET_SUFFIX:-}"
# --target keeps these flags off build scripts and proc macros (host code).
flags="-Zsanitizer=$san -Cforce-frame-pointers=yes${SAN_EXTRA_RUSTFLAGS:+ $SAN_EXTRA_RUSTFLAGS}"
export RUSTFLAGS="$flags"
export RUSTDOCFLAGS="$flags"
# Cargo runs each test binary from its package directory, so the
# suppression paths must be absolute.
if [ "$kind" = tsan ]; then
  export TSAN_OPTIONS="halt_on_error=1 second_deadlock_stack=1 print_suppressions=1 suppressions=$here/tsan.supp$sym"
else
  export ASAN_OPTIONS="detect_leaks=1 detect_stack_use_after_return=1$sym"
  export LSAN_OPTIONS="print_suppressions=1 suppressions=$here/lsan.supp$sym"
fi
# A sanitizer report in a test's child process need not fail the parent
# test, so the logs are scanned as well as the exit status.
report_re='WARNING: ThreadSanitizer|ERROR: AddressSanitizer|ERROR: LeakSanitizer'

log_dir="${SAN_LOG_DIR:-$CARGO_TARGET_DIR/logs}"
mkdir -p "$log_dir"
repeat="${SAN_REPEAT:-1}"

failed=()
printf '%-28s %-5s %-6s %-8s %s\n' crate kind runs reports result | tee "$log_dir/summary.txt"
for crate in "$@"; do
  status=pass
  reports=0
  for i in $(seq 1 "$repeat"); do
    log="$log_dir/$crate.$i.log"
    set +e
    # shellcheck disable=SC2086
    cargo +"$tc" test -Zbuild-std --target "$triple" --locked -p "$crate" --lib --tests \
      -- ${SAN_TEST_ARGS:-} >"$log" 2>&1
    rc=$?
    set -e
    n=$(grep -Ec "$report_re" "$log" || true)
    reports=$((reports + n))
    if [ "$rc" -ne 0 ] || [ "$n" -ne 0 ]; then
      status=FAIL
      echo "--- $crate run $i: exit $rc, $n report lines; tail of $log:" >&2
      tail -n 60 "$log" >&2
    fi
  done
  printf '%-28s %-5s %-6s %-8s %s\n' "$crate" "$kind" "$repeat" "$reports" "$status" | tee -a "$log_dir/summary.txt"
  [ "$status" = pass ] || failed+=("$crate")
done

if [ "${#failed[@]}" -ne 0 ]; then
  echo "run.sh: $kind failed for: ${failed[*]}" >&2
  exit 1
fi
echo "run.sh: $kind clean for all $# crates"
