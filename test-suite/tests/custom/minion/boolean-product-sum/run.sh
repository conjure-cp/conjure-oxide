#!/bin/sh
set -eu
for rw in baseline optimised; do
    solve() {
        conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json "$1"
    }
    solve input.essence | jq -se '. == [[{x:false}]]' >/dev/null
    solve sequence.essence | jq -se '
        def sequences: [], (range(3) as $i | [$i], (range(3) as $j | [$i,$j]));
        length == 1 and (.[0] | sort_by(.s,.n)) == ([
            sequences as $s | (1,2) as $n |
            {s:$s, n:$n, b:([$s[] | select(. <= $n and . % 2 == 0)] | length <= 1)}
        ] | sort_by(.s,.n))' >/dev/null
done
echo "All assignments agree."
