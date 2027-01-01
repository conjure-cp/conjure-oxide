#!/bin/sh
set -eu
for model in *.essence; do
    for rw in baseline optimised; do
        for expander in native via-solver via-solver-ac; do
            conjure-oxide -q --solver=minion --channelling=yes --rewriter="$rw" --comprehension-expander="$expander" \
                solve -n all --output-format=json "$model" |
                jq -se 'length == 1 and (.[0] | sort_by(.x) == [{m:[],x:0,y:0},{m:[0],x:1,y:1},{m:[0,0],x:2,y:2}])' >/dev/null
        done
    done
done
echo "All assignments agree."
