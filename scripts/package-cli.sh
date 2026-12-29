#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --release --bin hf-torrent
target="$(rustc -vV | sed -n 's/^host: //p')"
archive="dist/hf-torrent-$target.tar.gz"
mkdir -p dist
COPYFILE_DISABLE=1 tar -czf "$archive" \
    README.md samples/*.torrent resources/trackerslist \
    vendor/tracker-comms/{LICENSE-APACHE,README.md} \
    -C "${CARGO_TARGET_DIR:-target}/release" hf-torrent
printf '%s\n' "$archive"
