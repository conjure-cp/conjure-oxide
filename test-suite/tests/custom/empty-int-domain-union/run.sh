#!/bin/sh
set -eu
for model in equal unequal; do
    for solver in minion sat z3; do
        for rewriter in baseline optimised; do
            conjure-oxide -q --solver="$solver" --rewriter="$rewriter" test-solve "$model.essence"
        done
    done
done
