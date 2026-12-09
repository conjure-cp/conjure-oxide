#!/bin/sh
set -eu
for rewriter in baseline optimised; do
    echo "$rewriter / empty-catch"
    status=0
    conjure-oxide -q --rewriter="$rewriter" solve --output-format=json --number-of-solutions=all empty-catch.essence empty-catch.param || status=$?
    echo "exit=$status"
    test "$status" -eq 2
done
