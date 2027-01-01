#!/bin/sh
set -eu
diagnostic=$(mktemp)
trap 'rm -f "$diagnostic"' EXIT
# Unsupported cases fail normally; any supported result must agree with Conjure.
for rewriter in baseline optimised; do
    for model in sum-false sum-true product-false product-true power-false power-true difference-false difference-true abs-false abs-true neg-false neg-true product-coefficient; do
        printf '%s / %s\n' "$rewriter" "$model"
        status=0
        conjure-oxide -q --solver=minion --rewriter="$rewriter" test-solve "$model.essence" 2>"$diagnostic" || status=$?
        if [ "$status" -eq 2 ] && grep -Eq '^(model invalid:|model feature not supported:|solver failed while collecting solutions:)' "$diagnostic"; then
            echo 'Solver rejected the expression' >&2
        else
            cat "$diagnostic" >&2
            test "$status" -eq 0
        fi
    done
    for model in sum-boundary product-boundary product-zero-last sum-cancellation; do
        printf '%s / %s\n' "$rewriter" "$model"
        conjure-oxide -q --solver=minion --rewriter="$rewriter" test-solve "$model.essence"
    done
done
