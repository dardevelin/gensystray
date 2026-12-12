#!/bin/sh
# Builds the verification images (packages only; the source is mounted by run.sh).
#   ./debug/rust/build.sh           # Arch Linux, amd64 (emulated on Apple Silicon): functional tests
#   ./debug/rust/build.sh native    # Debian, host architecture: RSS measurements
set -eu
cd "$(dirname "$0")"
if [ "${1:-}" = native ]; then
    exec docker build -f Dockerfile.native -t gensystray-rust-linux-native .
fi
exec docker build --platform linux/amd64 -t gensystray-rust-linux .
