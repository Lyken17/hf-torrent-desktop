#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --release --bin hf-torrent
target="$(rustc -vV | sed -n 's/^host: //p')"
archive="dist/hf-torrent-$target.tar.gz"
mkdir -p dist
binary_dir="${CARGO_TARGET_DIR:-target}/release"
scripts/check-build-paths.sh "$binary_dir/hf-torrent"

# Normalize ownership in every tar header, including directories.
case "$(tar --version)" in
    bsdtar*) owner=(--uid 0 --gid 0) ;;
    *)       owner=(--owner=0 --group=0) ;;
esac
COPYFILE_DISABLE=1 tar --format=ustar --numeric-owner "${owner[@]}" -czf "$archive" \
    README.md samples/*.torrent resources/hf-torrent.svg resources/trackerslist \
    vendor/tracker-comms/{LICENSE-APACHE,README.md} \
    -C "$binary_dir" hf-torrent
printf '%s\n' "$archive"
