#!/bin/sh
set -eu

for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | map([(.s | sort), .z]) | sort == [
            [[], false], [[0], true], [[0,1], false], [[1], true]
        ])' >/dev/null
done
echo "Only singleton sets satisfy the predicate."
