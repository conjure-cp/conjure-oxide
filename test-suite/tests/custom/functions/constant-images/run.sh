#!/bin/sh
set -eu
for rewriter in baseline optimised; do
    for model in scalar-total tuple-total bool-key nested-key covered covered-catch covered-guarded covered-sum covered-product filtered empty-catch; do
        printf '%s / %s\n' "$rewriter" "$model"
        conjure-oxide -q --rewriter="$rewriter" test-solve "$model.essence" "$model.param"
    done
done
