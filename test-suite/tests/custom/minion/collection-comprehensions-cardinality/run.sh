#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.x)) == [
                range(3) as $x | {x:$x,
                    f:([{"0":0},{"0":0,"1":1},{"0":0,"1":1,"2":0}][$x]),
                    mappings:($x+1), keys:($x+1), images:([$x+1,2]|min),
                    moved:(if $x == 2 then 4 else 2 end), rows:2, result:(2*$x+1)}
            ]' >/dev/null
    done
done
echo "All assignments agree."
