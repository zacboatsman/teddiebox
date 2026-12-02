#!/usr/bin/env bash
# Compares the budgets of two revisions' release images.
#
#   scripts/budget-diff.sh <base> <head>
#
# Both are built clean, one after the other, in the same temporary worktree:
# the image's layout depends on the directory it is built in by a few dozen
# bytes, and an incremental build can land a stack alignment step away from a
# clean one. Both are measured by this checkout's scripts/check-budget.sh.

set -euo pipefail

[ "$#" -eq 2 ] || { echo "usage: $0 <base> <head>" >&2; exit 2; }

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
base="$(git -C "$root" rev-parse --verify --quiet "$1^{commit}")" || { echo "budget-diff: no revision $1" >&2; exit 2; }
head="$(git -C "$root" rev-parse --verify --quiet "$2^{commit}")" || { echo "budget-diff: no revision $2" >&2; exit 2; }

work="$(mktemp -d)"
trap 'git -C "$root" worktree remove --force "$work" 2>/dev/null || rm -rf "$work"' EXIT
git -C "$root" worktree add --quiet --detach "$work" "$base"

# One revision's clean release build, measured as seven numbers: stack
# region, stack bound, statics, IRAM code, RTC fast, RTC slow, image. The
# bound comes from the revision's own resolutions; a revision from before
# the bound has none, shown as -.
budget() {
    git -C "$work" checkout --quiet --detach "$1"
    rm -rf "$work/firmware/target"
    local resolutions="$work/scripts/stack-depth.toml"
    [ -f "$resolutions" ] || resolutions=""
    (cd "$work" && just --quiet vendor >/dev/null && cd firmware && TEDDIEBOX_RELEASE=1 cargo build --release --quiet)
    TABLE="$work/partitions.csv" RESOLUTIONS="$resolutions" "$root/scripts/check-budget.sh" \
        "$work/firmware/target/xtensa-esp32s3-none-elf/release/teddiebox-firmware" |
        sed -n 's/^budget: //p' |
        sed -E 's/,([0-9]{3})/\1/g; s/no bound computed/bound -/' |
        grep -oE '(region|bound|statics|code|fast|slow|image) ([0-9]+|-)' |
        awk '{ printf "%s ", $2 }'
}

echo "budget-diff: building $(git -C "$root" log -1 --format='%h %s' "$base")" >&2
read -ra before <<< "$(budget "$base")"
echo "budget-diff: building $(git -C "$root" log -1 --format='%h %s' "$head")" >&2
read -ra after <<< "$(budget "$head")"

[ "${#before[@]}" -eq 7 ] && [ "${#after[@]}" -eq 7 ] ||
    { echo "budget-diff: a build reported no budget; see above" >&2; exit 1; }

names=("stack region" "stack bound" "statics" "IRAM code" "RTC fast" "RTC slow" "image")
printf '%-12s %10s %10s %8s\n' "" "${base:0:7}" "${head:0:7}" "change"
for i in "${!names[@]}"; do
    if [ "${before[$i]}" = - ] || [ "${after[$i]}" = - ]; then
        printf '%-12s %10s %10s\n' "${names[$i]}" "${before[$i]}" "${after[$i]}"
    else
        printf '%-12s %10d %10d %+8d\n' "${names[$i]}" "${before[$i]}" "${after[$i]}" $((after[i] - before[i]))
    fi
done
