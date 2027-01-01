#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.x,.i) == [(false,true) as $x | range(3) as $i |
                {x:$x,i:$i,f:{"1":$x},z:($i==1 and $x),v:([3,1,0][$i])}])' >/dev/null
    done
done
echo "All assignments agree."
