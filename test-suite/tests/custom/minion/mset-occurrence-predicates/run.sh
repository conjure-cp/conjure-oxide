#!/bin/sh
set -eu

for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | map([(.m | sort), .lo, .hi]) | sort == [
            [[], true, true],
            [[0], false, true],
            [[0,0], true, false],
            [[0,1], false, true],
            [[1], false, true],
            [[1,1], true, false]
        ])' >/dev/null
done
echo "Occurrence bounds agree with the counts of present elements."
