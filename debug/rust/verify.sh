#!/bin/bash
# Inside the container: build the Linux backends, then run both smoke tests.
set -euo pipefail
cd /src
cargo build --release -p gensystray-platform -p gensystray-xembed --example linux_tray_demo 2>&1 | tail -3
cargo build --release -p gensystray-xembed 2>&1 | tail -1
ls -l /target/release/gensystray-xembed /target/release/examples/linux_tray_demo
echo; echo "===== SNI ====="
/src/debug/rust/verify_sni.sh
echo; echo "===== XEmbed ====="
/src/debug/rust/verify_xembed.sh
