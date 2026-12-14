#!/bin/sh
set -eu
conjure-oxide -q pretty input.essence > printed.essence
trap 'rm -f printed.essence' EXIT
test "$(grep -c ' | .*letting ' printed.essence)" -eq 8
grep -q 'letting keep be .*keep' printed.essence
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        solve() {
            conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
                solve -n all --output-format=json "$1"
        }
        solve printed.essence | jq -se 'length == 1 and (.[0] | sort_by(.x)) == [
            range(3) as $x | {x:$x, amount:(3+2*$x), count:([$x+1,2]|min),
                copies:(if $x == 2 then 2 else 1 end), first:($x == 1),
                mapped:($x == 2), member:($x == 2), onePart:($x == 1), swap:($x < 2)}
        ]' >/dev/null
        solve scope.essence | jq -se 'length == 1 and (.[0] | sort_by(.x)) == [{x:0,y:22},{x:1,y:27},{x:2,y:32}]' >/dev/null
    done
done
echo 'Local lettings agree.'
