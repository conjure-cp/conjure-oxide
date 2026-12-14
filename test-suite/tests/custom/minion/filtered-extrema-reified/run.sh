#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.x)) == [
                range(2) as $x | {x:$x, low:($x == 1), same:($x == 1), value:(1-$x)}
            ]' >/dev/null
    done
done
echo "All assignments agree."
