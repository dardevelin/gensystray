#!/bin/sh
# Runs a command in the verification container with the repository mounted read-only at /src.
# Cargo's registry and target directory live in named volumes, so rebuilds are incremental.
#   ./debug/rust/run.sh                     # build + verify SNI + verify XEmbed (Arch, amd64)
#   NATIVE=1 ./debug/rust/run.sh            # the same on the Debian native image
#   ./debug/rust/run.sh bash                # shell
set -eu
repo=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$repo/debug/rust/out"
if [ $# -eq 0 ]; then set -- /src/debug/rust/verify.sh; fi
if [ -n "${NATIVE:-}" ]; then
    image=gensystray-rust-linux-native platform= vol=native
else
    image=gensystray-rust-linux platform="--platform linux/amd64" vol=amd64
fi
# shellcheck disable=SC2086
exec docker run --rm $platform \
    -v "$repo:/src:ro" \
    -v "$repo/debug/rust/out:/out" \
    -v "gensystray-rust-cargo-$vol:/cargo" \
    -v "gensystray-rust-target-$vol:/target" \
    "$image" "$@"
