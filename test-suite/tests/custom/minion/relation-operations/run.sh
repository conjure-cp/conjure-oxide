#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.r) == [
                {r:[],q:[],u:2,i:0,d:2,s:0},
                {r:[[0,1]],q:[[0,1]],u:2,i:1,d:1,s:1}
            ])' >/dev/null
    done
done
echo "All assignments agree."
