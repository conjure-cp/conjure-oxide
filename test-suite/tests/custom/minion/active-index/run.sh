#!/bin/sh
set -eu
for rw in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        conjure-oxide -q --solver=minion --rewriter="$rw" --comprehension-expander="$expander" \
            solve -n all --output-format=json input.essence |
            jq -se 'length == 1 and (.[0] | length == 8 and (map([.m,.i]) | unique | length) == 8 and
                all(.[]; .z == (.m[.i-1] | has("b"))))' >/dev/null
    done
done
echo "All assignments agree."
