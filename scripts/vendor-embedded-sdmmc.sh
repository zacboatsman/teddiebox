#!/usr/bin/env bash
#
# Materialises `firmware/vendor/embedded-sdmmc`: the published crate with
# `scripts/embedded-sdmmc-free-space.patch` applied.
#
# The box makes room on its card before a download, as stock firmware does,
# and needs the card's free space for that. embedded-sdmmc 0.10.0 keeps
# FAT32's free-cluster count but offers no way to read it; the patch adds
# `VolumeManager::free_space`, with a test.
#
# Fetched and patched rather than committed, for the reasons
# `scripts/vendor-mbedtls-rs-sys.sh` gives: the tarball is pinned by the
# SHA-256 crates.io records (the `checksum` in firmware/Cargo.lock), and the
# change itself is the reviewable diff beside this script.
#
# Removing this: drop the `embedded-sdmmc` line from `[patch.crates-io]` in
# firmware/Cargo.toml, this script and its patch from the `vendor` recipe and
# from scripts/, and the free-space test from the `test` recipe.

set -euo pipefail

VERSION="0.10.0"
# The `checksum` firmware/Cargo.lock and crates.io's index record for this tarball.
CKSUM="3fc3ac32bcb461732f1cbc1f199ae3c09f150b18ac6f48a560bef91e0d73ca30"

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
patch_file="$root/scripts/embedded-sdmmc-free-space.patch"
dest="$root/firmware/vendor/embedded-sdmmc"
stamp="$dest/.teddiebox-vendor-stamp"
want="$VERSION $CKSUM $(sha256sum "$patch_file" | cut -d' ' -f1) standalone quiet"

# Idempotent: every build runs this, and only the first one after the patch
# changes does any work.
if [ -f "$stamp" ] && [ "$(cat "$stamp")" = "$want" ]; then
    exit 0
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

echo "vendoring embedded-sdmmc $VERSION"
# Retried: a transient error from crates.io otherwise fails a whole CI gate,
# and the checksum below still rejects anything but the expected file.
curl -fsSL --retry 3 --retry-all-errors -o "$work/crate.tar.gz" \
    "https://static.crates.io/crates/embedded-sdmmc/embedded-sdmmc-$VERSION.crate"

got="$(sha256sum "$work/crate.tar.gz" | cut -d' ' -f1)"
if [ "$got" != "$CKSUM" ]; then
    echo "embedded-sdmmc-$VERSION.crate is not the tarball this script was written against" >&2
    echo "  expected $CKSUM" >&2
    echo "  got      $got" >&2
    exit 1
fi

tar -xzf "$work/crate.tar.gz" -C "$work"
# --forward, and fail on any error: a half-applied patch would leave the box
# with no free-space reading, and so never making room.
patch --quiet --forward -p1 -d "$work/embedded-sdmmc-$VERSION" < "$patch_file"

# Its own workspace root, so `just test` can run its test from where it sits:
# otherwise cargo finds firmware/ or the repository root above it and refuses
# a package that is not their member. As a path dependency of the firmware it
# is unaffected — cargo ignores a dependency's `[workspace]` table.
printf '\n[workspace]\n' >> "$work/embedded-sdmmc-$VERSION/Cargo.toml"

# A path dependency is built as local code, so its lints are not capped as a
# registry crate's are.
printf '\n[lints.rust]\nwarnings = "allow"\n' >> "$work/embedded-sdmmc-$VERSION/Cargo.toml"

rm -rf "$dest"
mkdir -p "$(dirname "$dest")"
mv "$work/embedded-sdmmc-$VERSION" "$dest"
echo "$want" > "$stamp"
