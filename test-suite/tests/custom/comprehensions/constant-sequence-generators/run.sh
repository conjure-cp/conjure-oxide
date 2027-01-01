#!/bin/sh
set -eu
for rewriter in baseline optimised; do
    for model in nested-intervals positions empty duplicate-values; do
        printf '%s / %s\n' "$rewriter" "$model"
        conjure-oxide -q --rewriter="$rewriter" test-solve "$model.essence" "$model.param"
    done
done
