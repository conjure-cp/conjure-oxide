#!/bin/sh
set -eu
# Hand outputs avoid the reference solver discrepancy in the unfixed-x controls.
for rewriter in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        for model in covered-min covered-max; do
            for choice in x1 x2; do
                printf '%s / %s / %s / %s\n' "$rewriter" "$expander" "$model" "$choice"
                conjure-oxide -q --rewriter="$rewriter" --comprehension-expander="$expander" solve --output-format=json --number-of-solutions=all "$model.essence" "$model-$choice.param"
            done
        done
    done
done
