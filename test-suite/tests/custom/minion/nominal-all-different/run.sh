#!/bin/sh
set -eu
for rw in baseline optimised; do
    conjure-oxide -q solve --solver=minion --rewriter="$rw" -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | sort) == ([
            ("Red","Blue") as $x | ("Red","Blue") as $y |
            ("U_1","U_2") as $u | ("U_1","U_2") as $v |
            {x:$x, y:$y, other:$y, u:$u, v:$v, colours:($x != $y), points:($u != $v)}
        ] | sort)' >/dev/null
done
echo "All assignments agree."
