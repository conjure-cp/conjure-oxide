#!/bin/sh
set -eu

for rewriter in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        for model in alias-chain partial-image disjoint-image; do
            printf '%s / %s / %s\n' "$rewriter" "$expander" "$model"
            conjure-oxide -q --solver=minion --rewriter="$rewriter" --comprehension-expander="$expander" test-solve "$model.essence"
        done
    done
done
