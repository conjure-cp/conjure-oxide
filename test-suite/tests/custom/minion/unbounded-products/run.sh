#!/bin/sh
set -eu
for rw in baseline optimised; do
    conjure-oxide -q solve --solver=minion --rewriter="$rw" -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | sort_by(.x)) ==
            [range(-2;3) as $x | {x:$x, y:-2}]' >/dev/null
done
echo "All five assignments agree."
