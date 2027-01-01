#!/bin/sh
set -eu
for model in *.essence; do
    for rw in baseline optimised; do
        for expander in native via-solver via-solver-ac; do
            conjure-oxide -q --solver=minion --channelling=yes --rewriter="$rw" --comprehension-expander="$expander" \
                solve -n all --output-format=json "$model" |
                jq -se 'length == 1 and (.[0] | map(.p |= sort) | sort_by(.x) == [
                    {p:[[0],[1]],x:false,y:true},
                    {p:[[0,1]],x:true,y:false}
                ])' >/dev/null
        done
    done
done
echo "All assignments agree."
