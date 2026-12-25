set -o pipefail
cp server/services/api/src/json.rs /tmp/json-real.rs
cp server/services/api/json-stub.rs.tmp server/services/api/src/json.rs
echo ===RED===
cargo test -p h7-services-api --test json 2>&1 | grep -vE "^\s+(Compiling|Downloaded|Downloading)|^warning|^\s+-->|^\s+\||^\s*=|^$" | tail -40; echo RED_RC=$?
cp /tmp/json-real.rs server/services/api/src/json.rs
echo ===GREEN===
cargo test -p h7-services-api --test json 2>&1 | grep -vE "^\s+(Compiling|Downloaded|Downloading)" | tail -40; echo GREEN_RC=$?
cargo test -p h7-services-api --all-features --test json 2>&1 | grep -E "^test |test result|error" | tail -20; echo GREENLUAU_RC=$?
cargo clippy -p h7-services-api --all-targets --all-features -- -D warnings 2>&1 | grep -vE "^\s+(Compiling|Checking)" | tail -40; echo CLIPPY_RC=$?
cargo fmt --all --check 2>&1 | head -40; echo FMT_RC=$?
cargo tree -i prost -e normal 2>&1 | head -5
git status --short
git diff Cargo.lock | head -60
