#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort == ([{},{"1":0},{"1":1}] | [ .[] as $f | {f:$f,x:0,z:-1},{f:$f,x:1,z:($f|length)} ] | sort))' >/dev/null
    done
done
echo "All assignments agree."
