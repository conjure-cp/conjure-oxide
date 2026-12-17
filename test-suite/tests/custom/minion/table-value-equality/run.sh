#!/bin/sh
set -eu
for rw in baseline optimised; do
    conjure-oxide -q solve --solver=minion --rewriter="$rw" -n all --output-format=json input.essence |
        jq -se 'length == 1 and (.[0] | sort) == ([
            ("Red","Green","Blue") as $c | range(2) as $x | range(2) as $y |
            {c:$c, x:$x, y:$y, allowed:($c != "Green"), forbidden:($c != "Green"),
             sparse:($c != "Green"), equal:($x == $y), pair:($x != $y), different:($x != $y)}
        ] | sort)' >/dev/null
done
echo "All twelve assignments agree."
