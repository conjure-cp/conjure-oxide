#!/bin/sh
set -eu
dir=$(mktemp -d)
trap 'rm -f "$dir/printed.essence" && rmdir "$dir"' EXIT
conjure-oxide -q pretty input.essence > "$dir/printed.essence"
for rw in baseline optimised; do
    for model in input.essence "$dir/printed.essence"; do
        conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json "$model" |
            jq -se 'length == 1 and (.[0] | . == [{x:0,f:{"1":2}}])' >/dev/null
    done
done
echo "All assignments agree."
