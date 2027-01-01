#!/bin/sh
set -eu
for rw in baseline optimised; do
    conjure-oxide -q --solver=minion --rewriter="$rw" solve --keep-intermediate-solutions \
        --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | map(.x + 2*.y) | last == 3 and . == unique)' >/dev/null
    conjure-oxide -q --solver=minion --rewriter="$rw" solve --keep-intermediate-solutions \
        --output-format=essence input.essence |
        awk '/letting x be/ {x=$4}
             /letting y be/ {v=x+2*$4; if (n++ && v<=last) bad=1; last=v}
             END {exit (bad || last!=3)}'
done
echo 'Improving solutions in order.'
