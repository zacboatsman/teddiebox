#!/usr/bin/env bash
# How much heap mbedtls needs on the box: tools/tls-heap, run as 32-bit ARM
# Linux against the local teddyCloud.
#
#   scripts/tls-heap.sh [boots]
#
# Needs `teddycloud-prepare`'s state directory (`just tls-heap` runs it
# first) and Docker. The tool runs under QEMU's user-mode emulator in a
# container that shares teddyCloud's network, so it reaches the box port at
# the address the state directory names.

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
boots="${1:-20}"
state="${TEDDIEBOX_TEDDYCLOUD_DIR:-$root/target/teddycloud}"
container="${TEDDIEBOX_TEDDYCLOUD_CONTAINER:-teddycloud}"
target=armv7-unknown-linux-musleabihf
work="$root/target/tls-heap"
# QEMU's user-mode emulators, built static for the Docker host's architecture;
# the tool runs in this image, with no system of its own to need.
qemu_image="tonistiigi/binfmt:qemu-v10.2.3@sha256:400a4873b838d1b89194d982c45e5fb3cda4593fbfd7e08a02e76b03b21166f0"

mkdir -p "$work/bin"

# mbedtls-rs-sys compiles the C with `clang`, found on PATH, and CMake takes
# the archiver from beside it. zig's clang and archiver build for Linux on
# any host; macOS's own archiver writes archives Rust cannot link for Linux.
for tool in clang ar ranlib; do
    printf '#!/bin/sh\nexec zig %s "$@"\n' "$tool" > "$work/bin/$tool"
    chmod +x "$work/bin/$tool"
done
# Only for the tool's build. zig's linker supplies the C library's start
# files, not Rust's.
cross_env=(env "PATH=$work/bin:$PATH"
    "CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_RUSTFLAGS=-C link-self-contained=no")

# The `OUT_DIR` of the mbedtls-rs-sys build that `cargo` in $1 makes.
mbedtls_out() {
    local dir="$1"
    shift
    (cd "$dir" && "$@" --message-format=json) | python3 -c '
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("reason") == "build-script-executed" and "mbedtls-rs-sys" in m["package_id"]:
        print(m["out_dir"])'
}

cross=(-Z "build-std=std,panic_abort" --target "$target" --release --target-dir "$work/build")
(cd "$root/tools/tls-heap" && "${cross_env[@]}" cargo clippy "${cross[@]}" -- -D warnings)
host_out="$(mbedtls_out "$root/tools/tls-heap" "${cross_env[@]}" cargo zigbuild "${cross[@]}")"
device_out="$(mbedtls_out "$root/firmware" cargo build --release)"
"$root/scripts/mbedtls-layout.py" "$device_out" "$host_out"

# The emulator passes the word after the program on as its argv[0].
docker run --rm --network "container:$container" --entrypoint /usr/bin/qemu-arm \
    -v "$work/build/$target/release:/work:ro" -v "$state:/state:ro" "$qemu_image" \
    /work/tls-heap tls-heap /state "$boots"
