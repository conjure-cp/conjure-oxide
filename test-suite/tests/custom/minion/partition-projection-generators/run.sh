#!/bin/sh
set -eu

for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | map([(.p | map(sort) | sort), .pair, .n]) | sort == [
            [[[0],[1]], false, 0],
            [[[0,1]], true, 1]
        ])' >/dev/null
done
echo "The generators visit the parts and their members."
