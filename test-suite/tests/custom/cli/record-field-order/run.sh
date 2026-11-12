#!/bin/sh
set -eu
for model in alias direct nested; do
    for rewriter in baseline optimised; do
        echo "$model $rewriter"
        conjure-oxide -q --rewriter="$rewriter" test-solve "$model.essence" input.param
    done
done
