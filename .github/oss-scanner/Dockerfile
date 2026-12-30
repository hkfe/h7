# The build Anthropic's OSS Scanner (github.com/anthropics/oss-scanner) runs
# for H7. The build context is the repository; it ends up at /src.
#
# Everything the build and the tests need is fetched here: the scan that
# follows has no network. Tests use fake-claude (devtools/fake-claude);
# the real `claude` CLI is never installed or run by this file.
#
# To try it as the scanner does: tools/check h7 in the oss-scanner repo.

# The toolchain rust-toolchain.toml pins.
FROM rust:1.100.1-trixie

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential ca-certificates clang cmake curl git pkg-config procps python3 xz-utils \
    && rm -rf /var/lib/apt/lists/*

# Node.js, for npm: the TUI's Bun and TypeScript come from npm (CI uses 22).
ARG NODE_VERSION=22.24.0
RUN set -eu; \
    case "$(dpkg --print-architecture)" in amd64) arch=x64 ;; arm64) arch=arm64 ;; *) exit 1 ;; esac; \
    file="node-v${NODE_VERSION}-linux-${arch}.tar.xz"; \
    cd /tmp; \
    curl -fsSLO "https://nodejs.org/dist/v${NODE_VERSION}/${file}"; \
    curl -fsSLO "https://nodejs.org/dist/v${NODE_VERSION}/SHASUMS256.txt"; \
    grep " ${file}\$" SHASUMS256.txt | sha256sum -c -; \
    tar -xJf "${file}" -C /usr/local --strip-components=1 --no-same-owner; \
    rm -f "${file}" SHASUMS256.txt; \
    node --version; npm --version

# cargo-nextest, which CI runs the tests with (.config/nextest.toml).
# Best effort: plain `cargo test` works without it.
RUN set -eu; \
    case "$(dpkg --print-architecture)" in amd64) os=linux ;; arm64) os=linux-arm ;; *) os=none ;; esac; \
    (curl -fsSL "https://get.nexte.st/latest/${os}" | tar -xzf - -C /usr/local/cargo/bin && cargo nextest --version) \
      || echo "WARNING: cargo-nextest not installed"

COPY . /src
WORKDIR /src

ENV CARGO_TERM_COLOR=never \
    CARGO_INCREMENTAL=0 \
    RUSTFLAGS="-C force-frame-pointers=yes"

# The pinned toolchain with the components rust-toolchain.toml names, so
# rustup never needs the network later.
RUN rustup component add rustfmt clippy && cargo --version && cargo fmt --version

# Every crate for every target, then no network for cargo from here on.
RUN cargo fetch --locked
ENV CARGO_NET_OFFLINE=true

# The server, fake-claude and every test binary (debug, with debug info).
# The testkit build is the chaos-hook tests' (CONTRIBUTING.md, "Test tiers").
RUN cargo build --locked --workspace --all-targets \
    && cargo test --locked --workspace --no-run \
    && cargo test --locked -p h7-core -p h7-server --features h7-server/testkit --no-run

# The TUI's dependencies (Bun, TypeScript, OpenTUI), and its typecheck.
RUN cd clients/tui && npm ci --no-audit --no-fund && node_modules/.bin/tsc --noEmit -p .

# Warm clippy's cache so a patch can be checked offline. Not fatal.
RUN cargo clippy --locked --workspace --all-targets -- -D warnings || echo "WARNING: clippy reported problems"

# Run the tests once so the image is known to work, without failing the
# build on a test failure. Each run is bounded in time.
RUN timeout 1200 cargo test --locked --workspace || echo "WARNING: cargo test reported failures"
RUN cd clients/tui && (timeout 600 node_modules/.bin/bun test || echo "WARNING: bun test reported failures")
RUN timeout 300 python3 -m unittest discover -s .github/scripts/tests || echo "WARNING: Python tool tests reported failures"
