#!/bin/sh
set -eu
for rw in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --minion-valorder ascend --rewriter="$rw" \
            solve --number-of-solutions="${2:-all}" --output-format=json "$1"
    }
    solve parts.essence | jq -se 'length == 1 and (.[0] | map(.p | sort)) == [[[0],[1]]]' >/dev/null
    solve minimum.essence | jq -se '. == [[{x:1}]]' >/dev/null
    # Ascending search sees x=0 first. Both values of y tie at x=1.
    solve mixed.essence 1 | jq -se 'length == 1 and (.[0] | length == 1 and .[0].x == 1)' >/dev/null
    for limit in 2 3 all; do
        solve mixed.essence "$limit" | jq -se 'length == 1 and (.[0] | sort_by(.y)) == [{x:1,y:0},{x:1,y:1}]' >/dev/null
    done
    solve mapping.essence | jq -se 'length == 1 and (.[0] | sort_by(.f["1"])) ==
        [{f:{"0":1,"1":0}}, {f:{"0":1,"1":1}}]' >/dev/null
done
echo 'Only non-dominated assignments remain.'
