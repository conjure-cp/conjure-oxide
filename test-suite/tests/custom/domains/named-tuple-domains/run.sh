#!/bin/sh
set -eu
for param in one two three; do
    for rewriter in baseline optimised; do
        echo "$param $rewriter"
        conjure-oxide -q --solver=z3 --rewriter="$rewriter" test-solve input.essence "$param.param"
    done
done
