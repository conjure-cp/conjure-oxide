#!/bin/sh
set -eu
for rw in baseline optimised; do
    for model in input.essence alias.essence; do
        conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json "$model" |
            jq -se 'length == 1 and (.[0] | sort_by(.x) == [{x:0,z:-1},{x:1,z:-1},{x:2,z:2}])' >/dev/null
    done
done
echo "All assignments agree."
