#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.f) == [ (0,1) as $x | (0,1) as $y |
                {f:{"0":$x,"1":$y},counts:{"0":$x},a:($x==1),b:true,c:($x==1)} ])' >/dev/null
    done
done
echo "All assignments agree."
