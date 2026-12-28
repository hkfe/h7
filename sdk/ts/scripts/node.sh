#!/usr/bin/env bash
# Puts a pinned Node (and its npm) first on PATH. Linux x86_64 only.
# Opt-in: check.sh and gen.sh source it only when H7_PINNED_NODE=1, and
# otherwise use the Node on PATH. The `sdk` job in .github/workflows/ci.yml
# reads NODE_VERSION from this file for actions/setup-node, so CI runs the
# same Node. An exported H7_NODE_DIR that already holds this Node is reused
# (no second download).
set -euo pipefail
NODE_VERSION=v26.15.1
NODE_SHA256=382e7f8a496c242fcfa2063d23d7904cb5b0629a6cb059e26548f047511e41ae
H7_NODE_DIR="${H7_NODE_DIR:-$(mktemp -d)}"
tarball="node-$NODE_VERSION-linux-x64.tar.xz"
if [ ! -x "$H7_NODE_DIR/node-$NODE_VERSION-linux-x64/bin/node" ]; then
  curl -fsSL -o "$H7_NODE_DIR/$tarball" "https://nodejs.org/dist/$NODE_VERSION/$tarball"
  echo "$NODE_SHA256  $H7_NODE_DIR/$tarball" | sha256sum -c -
  tar -xJf "$H7_NODE_DIR/$tarball" -C "$H7_NODE_DIR"
fi
export H7_NODE_DIR
export PATH="$H7_NODE_DIR/node-$NODE_VERSION-linux-x64/bin:$PATH"
