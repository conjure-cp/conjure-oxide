#!/bin/sh
set -eu
for rw in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json "$1"
    }
    solve parts.essence | jq -se 'length == 1 and (.[0] | map(.p | sort)) == [[[0],[1]]]' >/dev/null
    solve minimum.essence | jq -se '. == [[{x:1}]]' >/dev/null
    solve mixed.essence | jq -se 'length == 1 and (.[0] | sort_by(.y)) == [{x:1,y:0},{x:1,y:1}]' >/dev/null
    solve mapping.essence | jq -se 'length == 1 and (.[0] | sort_by(.f["1"])) ==
        [{f:{"0":1,"1":0}}, {f:{"0":1,"1":1}}]' >/dev/null
done
echo 'Only non-dominated assignments remain.'
