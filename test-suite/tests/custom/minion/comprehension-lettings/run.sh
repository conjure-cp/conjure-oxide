#!/bin/sh
set -eu
printed=$(mktemp -d)
trap 'rm -f "$printed/input.essence" && rmdir "$printed"' EXIT
conjure-oxide -q pretty input.essence > "$printed/input.essence"
test "$(grep -c ' | .*letting ' "$printed/input.essence")" -eq 8
grep -q 'letting keep be .*keep' "$printed/input.essence"
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        solve() {
            conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
                solve -n all --output-format=json "$1"
        }
        solve "$printed/input.essence" | jq -se 'length == 1 and (.[0] | sort_by(.x)) == [
            range(3) as $x | {x:$x,
                xs:[$x+1,$x+2], s:([0,1][:$x+1]), ms:([0,1,0][:$x+1]),
                seq:([2,3][:$x]), f:([{},{"1":2},{"1":2,"2":3}][$x]),
                r:([[1,2],[2,3]][:$x]), p:([[1],[2]][:$x]),
                cycles:(if $x == 2 then [[0,1],[2,3]] else [[0,1]] end),
                amount:(3+2*$x), count:([$x+1,2]|min),
                copies:(if $x == 2 then 2 else 1 end), first:($x == 1),
                mapped:($x == 2), member:($x == 2), onePart:($x == 1), swap:($x < 2)}
        ]' >/dev/null
        solve scope.essence | jq -se 'length == 1 and (.[0] | sort_by(.x)) == [{x:0,y:22},{x:1,y:27},{x:2,y:32}]' >/dev/null
        solve generators.essence | jq -se 'length == 1 and (.[0] | sort_by(.s)) == [
            range(2;4) as $a | range(2;4) as $b | {s:[$a,$b], y:($a+$b+2), z:16}
        ]' >/dev/null
    done
done
echo 'Local lettings agree.'
