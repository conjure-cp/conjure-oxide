#!/bin/sh
set -eu
for rw in baseline optimised; do
    for model in input.essence alias.essence; do
        expected='[{"x":2,"p":[[0,1],[2]],"q":[[0,1],[2]],"z":2}]'
        if [ "$model" = input.essence ]; then
            expected='[{"x":0,"z":-1},{"x":1,"z":-1},{"x":2,"z":2}]'
        fi
        conjure-oxide -q --solver=minion --rewriter="$rw" solve -n all --output-format=json "$model" |
            jq -se --argjson expected "$expected" 'length == 1 and (.[0] | sort_by(.x) == $expected)' >/dev/null
    done
done
echo "All assignments agree."
