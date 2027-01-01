#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.x,.keep)) == [
                range(2) as $x | (false,true) as $keep |
                select($x == 1 or ($keep | not)) |
                {x:$x, keep:$keep, xs:(if $keep then [1] else [] end),
                 upper:true, lower:true, exact:true, distinct:true}
            ]' >/dev/null
    done
done
echo "All assignments agree."
