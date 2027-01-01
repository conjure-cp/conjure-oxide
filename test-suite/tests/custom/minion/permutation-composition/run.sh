#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | sort_by(.p) == [
                {p:[],fixed:false,identity:true,n:2},
                {p:[[0,1]],fixed:false,identity:true,n:4}
            ])' >/dev/null
    done
done
echo "All assignments agree."
