#!/bin/sh
set -eu

for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | map([
            (.p | map(sort) | sort), (.ps | map(sort) | sort), (.a | sort), .whole, .same
        ]) | sort == [
            [[[0],[1]], [[0],[1]], [0], false, false],
            [[[0,1]], [[0,1]], [0,1], true, true]
        ])' >/dev/null
done
echo "Both tests agree with the reconstructed partition."
