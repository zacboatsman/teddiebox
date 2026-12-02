#!/usr/bin/env bash
# firmware/'s rustc wrapper: each unit compiled for the device writes the
# frame layout remarks its rustflags ask for into a directory of its own,
# beside its output and emptied first, so the remarks always describe the
# code that was built. A unit cargo does not recompile keeps its directory.
# scripts/stack-depth.py reads them to tell which of a function's frame
# slots hold its own spilled registers.

set -euo pipefail

rustc="$1"
shift

target="" name="" metadata="" out=""
args=("$@")
for ((i = 0; i < ${#args[@]}; i++)); do
    next="${args[i + 1]:-}"
    case "${args[i]}" in
    --target) target="$next" ;;
    --crate-name) name="$next" ;;
    --out-dir) out="$next" ;;
    -C) [[ "$next" == metadata=* ]] && metadata="${next#metadata=}" ;;
    esac
done

if [ "$target" != xtensa-esp32s3-none-elf ] || [ -z "$name" ] || [ -z "$out" ]; then
    exec "$rustc" "$@"
fi

remarks="$out/../remarks/$name-$metadata"
rm -rf "$remarks"
mkdir -p "$remarks"
exec "$rustc" "$@" -Z remark-dir="$remarks"
