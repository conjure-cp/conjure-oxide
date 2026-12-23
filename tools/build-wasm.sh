#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
output="${1:-$root/target/wasm-package}"
target_dir="$(cargo metadata --format-version 1 --no-deps --locked | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')"
if [[ -z "${EMSDK_PYTHON:-}" && -x /opt/homebrew/opt/python@3.14/bin/python3.14 ]]; then
    export EMSDK_PYTHON=/opt/homebrew/opt/python@3.14/bin/python3.14
fi
cargo rustc -p conjure-cp-cli --bin conjure-oxide --locked --release \
    --no-default-features --features wasm-target --target wasm32-unknown-emscripten \
    -- -C debuginfo=0 -C "linker=$root/tools/emscripten-linker.sh" \
    -C strip=debuginfo -C link-arg=-g0 \
    -C link-arg=-sDEFAULT_TO_CXX=1 \
    -C link-arg=-sMODULARIZE=1 -C link-arg=-sEXPORT_ES6=1 \
    -C link-arg=-sEXPORTED_RUNTIME_METHODS=FS,callMain \
    -C link-arg=-sALLOW_MEMORY_GROWTH=1 -C link-arg=-sSTACK_SIZE=8388608 \
    -C link-arg=-sENVIRONMENT=web,worker
mkdir -p "$output"
release_dir="$target_dir/wasm32-unknown-emscripten/release"
cp "$release_dir/conjure-oxide.js" "$output/conjure.mjs"

# Rust crate metadata survives debug stripping and is unused by the browser.
# Point the bundled rust-objcopy at the toolchain's LLVM library on Linux and macOS.
rust_lib="$(rustc --print sysroot)/lib"
objcopy="$rust_lib/rustlib/$(rustc --print host-tuple)/bin/rust-objcopy"
LD_LIBRARY_PATH="$rust_lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
DYLD_LIBRARY_PATH="$rust_lib${DYLD_LIBRARY_PATH:+:$DYLD_LIBRARY_PATH}" \
    "$objcopy" --remove-section=.rmeta --remove-section=.rmeta-link \
    "$release_dir/conjure_oxide.wasm" "$output/conjure_oxide.wasm"

cp tools/wasm/*.mjs tools/wasm/*.mts tools/wasm/*.html "$output/"
cp tools/wasm/package.json LICENSE "$output/"
printf 'Wasm package built in %s\n' "$output"
