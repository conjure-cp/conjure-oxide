#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | map(.r |= sort | .q |= sort) | sort == ([[],[[0,1]],[[1,1]],[[0,1],[1,1]]] | map({r:.,q:.,z:length}) | sort))' >/dev/null
    done
done
echo "All assignments agree."
