#!/usr/bin/env bash
# Build the SpaceFinder Windows installer (Linux/WSL).
# Requires: rustup (x86_64-pc-windows-msvc), clang/lld, cargo-xwin, makensis.
set -euo pipefail
cd "$(dirname "$0")"

# rustup
if [ -f "${HOME}/.cargo/env" ]; then source "${HOME}/.cargo/env"; fi
# clang/lld extracted from .deb packages without root (see README)
export PATH="${HOME}/local/llvm18/usr/lib/llvm-18/bin:${HOME}/local/llvm18/usr/bin:${PATH}"
export LD_LIBRARY_PATH="${HOME}/local/llvm18/usr/lib/x86_64-linux-gnu:${HOME}/local/llvm18/usr/lib/llvm-18/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
# makensis without root
export NSISDIR="${HOME}/local/nsis/usr/share/nsis"
MAKENSIS="${HOME}/local/nsis/usr/bin/makensis"

echo "==> Building spacefinder.exe"
cargo xwin build --release --target x86_64-pc-windows-msvc
mkdir -p dist
cp target/x86_64-pc-windows-msvc/release/spacefinder.exe dist/

echo "==> Building the installer"
"$MAKENSIS" setup.nsi

echo "==> Done:"
ls -lh dist/*.exe
