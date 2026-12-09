#!/bin/sh
set -eu
stderr=$(mktemp)
trap 'rm -f "$stderr"' EXIT
for rewriter in baseline optimised; do
    for model in filtered empty-catch; do
        printf '%s / %s\n' "$rewriter" "$model"
        status=0
        conjure-oxide -q --rewriter="$rewriter" solve --output-format=json --number-of-solutions=all "$model.essence" "$model.param" 2>"$stderr" || status=$?
        grep -Fo 'model invalid: expected atomic expression' "$stderr" >&2
        printf 'exit=%s\n' "$status"
        test "$status" -eq 2
    done
done
