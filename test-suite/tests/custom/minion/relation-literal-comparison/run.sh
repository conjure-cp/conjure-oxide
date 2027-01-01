#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.r) == [
                {r:[],different:true,contains:false},
                {r:[[0,1]],different:false,contains:false}
            ])' >/dev/null
    done
done
echo "All assignments agree."
