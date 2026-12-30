#!/bin/sh
set -eu

# Cargo runs rustc in each crate's own directory. Resolve the checkout from this script.
root=$(CDPATH='' cd -P "${0%/*}/.." && pwd)
cargo_home=${CARGO_HOME:-$HOME/.cargo}

# On macOS, /bin/sh clears Cargo's DYLD settings. rust-objcopy needs the toolchain's LLVM.
libdir=${1%/*}/../lib
if [ -f "$libdir/libLLVM.dylib" ]; then
    export DYLD_LIBRARY_PATH="$libdir${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}"
fi

# rustc uses the last matching prefix. Keep the specific mappings after the home directory.
exec "$@" \
    "--remap-path-prefix=$HOME=/build" \
    "--remap-path-prefix=${RUSTUP_HOME:-$HOME/.rustup}=/toolchain" \
    "--remap-path-prefix=$root=." \
    "--remap-path-prefix=${CARGO_TARGET_DIR:-$root/target}=/target" \
    "--remap-path-prefix=$cargo_home=/cargo" \
    "--remap-path-prefix=$cargo_home/registry/src=/deps" \
    "--remap-path-prefix=$cargo_home/git/checkouts=/git"
