#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.x)) == [
                range(3) as $x | {x:$x,
                    s:([0,1][:$x+1]), ms:([0,1,0][:$x+1]), seq:([0,1][:$x]),
                    f:([{},{"0":1},{"0":1,"1":2}][$x]),
                    r:([[0,0],[1,1]][:$x]), p:([[0],[1]][:$x]),
                    cycles:(if $x == 2 then [[0,1],[2,3]] else [[0,1]] end),
                    n:([$x+1,2]|min), copies:(if $x == 2 then 2 else 1 end),
                    result:(2*$x+1), singleton:($x == 1), mapped:($x == 2),
                    member:($x > 0), onePart:($x == 1), swap:($x < 2)}
            ]' >/dev/null
    done
done
echo "All assignments agree."
