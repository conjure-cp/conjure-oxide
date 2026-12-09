#!/bin/sh
set -eu

for rewriter in baseline optimised; do
    for expander in native via-solver via-solver-ac; do
        printf '%s / %s\n' "$rewriter" "$expander"
        conjure-oxide -q --solver=minion --rewriter="$rewriter" --comprehension-expander="$expander" test-solve alias-chain.essence
    done
done

echo 'partial-image'
status=0
conjure-oxide -q --solver=minion solve --number-of-solutions=all partial-image.essence || status=$?
echo "exit=$status"
test "$status" -eq 2
