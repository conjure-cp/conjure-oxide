#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.x,.n)) == [
                range(2) as $x | range(3) as $n |
                {x:$x, n:$n, counts:([{},{"0":1},{"0":1,"1":0}][$n]),
                 exact:($n == 0 or $x == 0),
                 lower:($n == 0 or $x == 0), upper:($n < 2 or $x == 0),
                 equal:($n == 0), enough:($n < 2), within:($n == 0)}
            ]' >/dev/null
    done
done
echo "All assignments agree."
