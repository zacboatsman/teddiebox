#!/usr/bin/env bash
# Fails a firmware build that the box could not run or could not receive.
#
# Stack: the stack region is whatever RAM the statics leave over. A new
# static shrinks it, and a deeper call chain or a larger local needs more of
# it, without any compiler complaint. Too little shows only on the box, as a
# stack-guard panic in the middle of a story, and a box that overflows at
# boot needs J100 shorted to recover. scripts/stack-depth.py bounds the
# deepest the stack can go, from the image, and the region must hold that.
# Where it finds no bound, such as at a new function pointer, it names what
# scripts/stack-depth.toml has to resolve.
#
# Image: an image larger than its OTA slot flashes nowhere and can never be
# downloaded. espflash sizes the app image the way it will be written and
# refuses one that does not fit, against partitions.csv.

set -euo pipefail

ELF="${1:-firmware/target/xtensa-esp32s3-none-elf/release/teddiebox-firmware}"
TABLE="${TABLE:-partitions.csv}"
# Empty for a revision from before the bound (scripts/budget-diff.sh).
RESOLUTIONS="${RESOLUTIONS-scripts/stack-depth.toml}"
# Written beside the image by scripts/rustc-remarks.sh.
REMARKS="$(dirname "$ELF")/remarks"
: "${TEDDIEBOX_ROM_ELF:?the dev shell names the chip ROM as an ELF}"
: "${TEDDIEBOX_OPUS_STACK:?the dev shell names what libopus was measured to use}"

failed=0

symbol() {
    local value
    value="$(xtensa-esp32s3-elf-nm "$ELF" | awk -v s="$1" '$3 == s { print $1 }')"
    [ -n "$value" ] || { echo "budget: no $1 in $ELF" >&2; exit 2; }
    echo $((16#$value))
}

region=$(($(symbol _stack_start_cpu0) - $(symbol _stack_end_cpu0)))
if [ -z "$RESOLUTIONS" ]; then
    echo "budget: stack region $region bytes, no bound computed"
elif depth="$(python3 "$(dirname "${BASH_SOURCE[0]}")/stack-depth.py" --remarks "$REMARKS" \
    "$ELF" "$TEDDIEBOX_ROM_ELF" "$RESOLUTIONS" "$TEDDIEBOX_OPUS_STACK")"; then
    bound="$(sed -n 's/^stack: at most \([0-9]*\) bytes.*/\1/p' <<< "$depth")"
    echo "budget: stack region $region bytes, bound $bound bytes"
    if [ "$bound" -gt "$region" ]; then
        echo "$depth" >&2
        echo "budget: the stack can outgrow its region by $((bound - region)) bytes." >&2
        echo "        Give RAM back, or make the deepest path above shallower." >&2
        failed=1
    fi
else
    echo "budget: stack region $region bytes, no bound; see above" >&2
    failed=1
fi

# Where the RAM the stack does not get goes. IRAM code counts too: the linker
# script reserves its size in DRAM (`.rwdata_dummy`).
sections="$(xtensa-esp32s3-elf-size -A "$ELF")"
sum() {
    awk -v pattern="$1" '$1 ~ pattern { total += $2 } END { print total + 0 }' <<< "$sections"
}
echo "budget: statics $(sum '^[.](data|data[.]wifi|bss|noinit)$') bytes," \
    "IRAM code $(sum '^[.](vectors|rwtext|rwtext[.]wifi)$') bytes," \
    "RTC fast $(sum '^[.]rtc_fast[.]') bytes, RTC slow $(sum '^[.]rtc_slow[.]') bytes"

image="$(mktemp)"
trap 'rm -f "$image"' EXIT
# --flash-size as in scripts/flash.sh: espflash's offline default of 4 MB
# refuses this table.
if ! out="$(espflash save-image --chip esp32s3 --flash-size 8mb \
    --partition-table "$TABLE" "$ELF" "$image" 2>&1)"; then
    echo "$out" >&2
    echo "budget: espflash refused the image; see above" >&2
    exit 1
fi
echo "budget: image $(grep -o '[0-9,]*/[0-9,]* bytes, [0-9.]*%' <<< "$out") of its slot"

exit "$failed"
