#!/usr/bin/env bash
set -euo pipefail

# Check the linked binary even when a custom compiler wrapper or a cached build is used.
if LC_ALL=C grep -aFq -e "$HOME/" -e "$PWD/" -e "/Users/" -e "/home/" \
    -e "${CARGO_HOME:-$HOME/.cargo}/" -e "${RUSTUP_HOME:-$HOME/.rustup}/" "$1"; then
    echo "Refusing to package a binary containing local build paths. Check your Rust flags and rebuild." >&2
    exit 1
else
    # grep returns 1 for no matches. A read error must also stop packaging.
    test "$?" = 1
fi
