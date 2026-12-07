#!/usr/bin/env bash
# Builds the UI, then the binary with the UI embedded.
set -euo pipefail
cd "$(dirname "$0")/../.."

if [ -f ui/package.json ]; then
  npm --prefix ui ci
  npm --prefix ui run build
fi
cargo build --release --locked -p bembel
